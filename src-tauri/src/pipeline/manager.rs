//! Active runs across engagements. One run per engagement; runs keep going when the user
//! switches engagement (ENG-04). Runs beyond the global limit are refused for now; the queue
//! with a visible position (RUN-08) comes with pause and resume.

use super::orchestrator::{self, Ctx, ToolSet};
use super::provider_config;
use super::store::RunDb;
use super::{Events, Profile, ProfileName, RunState, RunView};
use crate::error::{AppError, AppResult, ErrorCode};
use crate::scope::{roots, Matcher};
use crate::settings::Settings;
use crate::tools::{self, ToolState};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

struct Handle {
    ctx: Arc<Ctx>,
    cancel: watch::Sender<bool>,
}

#[derive(Default)]
pub struct RunManager {
    runs: Mutex<HashMap<String, Handle>>,
}

pub struct StartRequest {
    pub engagement_id: String,
    pub folder: PathBuf,
    pub settings: Settings,
    pub profile: ProfileName,
    /// Tool binaries to use instead of the verified bundled ones (tests only).
    pub tools: Option<ToolSet>,
}

fn blocked(msg: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::RunBlocked, msg)
}

impl RunManager {
    pub fn new() -> Arc<RunManager> {
        Arc::new(RunManager::default())
    }

    fn runs(&self) -> std::sync::MutexGuard<'_, HashMap<String, Handle>> {
        self.runs.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn is_active(&self, engagement_id: &str) -> bool {
        self.runs().contains_key(engagement_id)
    }

    pub fn active_count(&self) -> usize {
        self.runs().len()
    }

    pub fn view(&self, engagement_id: &str) -> Option<RunView> {
        self.runs().get(engagement_id).map(|h| h.ctx.view())
    }

    /// Engagement ids with a run going, and that run's state (for the switcher).
    pub fn states(&self) -> Vec<(String, RunState)> {
        self.runs().iter().map(|(id, h)| (id.clone(), h.ctx.view().state)).collect()
    }

    /// Checks scope (check 1, SCOPE-08) and the tools (ONB-02), then starts the run.
    pub async fn start(self: &Arc<Self>, req: StartRequest, events: Arc<dyn Events>) -> AppResult<RunView> {
        if self.is_active(&req.engagement_id) {
            return Err(blocked("A run is already active in this engagement. Stop it before starting another."));
        }
        let limit = req.settings.performance.runs_at_once as usize;
        if self.active_count() >= limit {
            return Err(blocked(format!(
                "{limit} run{} already active in other engagements, the limit in Settings → Performance. Stop one or raise the limit.",
                if limit == 1 { " is" } else { "s are" }
            )));
        }
        let db = RunDb::open(&req.folder)?;
        let rules = db.rules()?;
        let roots = roots::check_runnable(&rules).map_err(|b| blocked(b.message))?;

        let tools = match req.tools {
            Some(t) => t,
            None => {
                let mut set = ToolSet { paths: HashMap::new(), versions: HashMap::new() };
                for s in tools::check_all().await {
                    if s.state != ToolState::Ok {
                        return Err(blocked(format!(
                            "The tool check failed: {} Open Settings → Tools for details.",
                            s.problem.unwrap_or_else(|| format!("{} is not ready.", s.tool.name()))
                        )));
                    }
                    set.paths.insert(s.tool, PathBuf::from(&s.path));
                    set.versions.insert(s.tool, s.detected_version.unwrap_or_default());
                }
                set
            }
        };

        let profile = Profile::build(req.profile, &req.settings);
        let json = serde_json::to_string(&profile).map_err(|e| AppError::new(ErrorCode::Invalid, e.to_string()))?;
        let run_id = db.create_run(&json, RunState::Running)?;
        let keys = tokio::task::spawn_blocking(provider_config::saved_keys).await.unwrap_or_default();
        let (cancel, cancel_rx) = watch::channel(false);
        let ctx = Arc::new(Ctx::new(
            req.engagement_id.clone(),
            req.folder,
            run_id,
            profile,
            tools,
            Matcher::new(&rules),
            roots,
            keys,
            db,
            events,
            cancel_rx,
        ));
        {
            let mut runs = self.runs();
            if runs.contains_key(&req.engagement_id) {
                return Err(blocked("A run is already active in this engagement."));
            }
            runs.insert(req.engagement_id.clone(), Handle { ctx: ctx.clone(), cancel });
        }
        let view = ctx.view();
        let me = self.clone();
        let id = req.engagement_id;
        tokio::spawn(async move {
            orchestrator::run(ctx).await;
            me.runs().remove(&id);
        });
        Ok(view)
    }

    /// RUN-05: ends the run. Tool processes are killed at once; every parsed result is kept.
    pub fn stop(&self, engagement_id: &str) -> AppResult<RunView> {
        let runs = self.runs();
        let h = runs.get(engagement_id).ok_or_else(|| AppError::new(ErrorCode::NotFound, "No run is active in this engagement."))?;
        h.ctx.update(|v| v.state = RunState::Stopping);
        let _ = h.cancel.send(true);
        Ok(h.ctx.view())
    }

    /// Stops every run and waits up to `limit` for them to end (app exit).
    pub async fn stop_all(&self, limit: std::time::Duration) {
        let ids: Vec<String> = self.runs().keys().cloned().collect();
        for id in &ids {
            let _ = self.stop(id);
        }
        let deadline = tokio::time::Instant::now() + limit;
        while self.active_count() > 0 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }
}
