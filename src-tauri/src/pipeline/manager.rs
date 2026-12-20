//! Runs across engagements. One run per engagement; runs keep going when the user switches
//! engagement (ENG-04). A run beyond the global limit waits in a queue with a visible position
//! (RUN-08). Pause, Resume, crash recovery (RUN-06, RUN-07) and Retry/Skip (RUN-09) live here.

use super::orchestrator::{self, Ctx, ToolSet};
use crate::engagements::Store;
use super::provider_config;
use super::resume::{self, Plan};
use super::store::RunDb;
use super::{Events, Profile, ProfileName, RunState, RunView, Stage};
use crate::error::{AppError, AppResult, ErrorCode};
use crate::program::ProgramRules;
use crate::scope::{Matcher, roots};
use crate::settings::Settings;
use crate::tools::{self, ToolState};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{Notify, watch};

struct Handle {
    ctx: Arc<Ctx>,
    cancel: watch::Sender<bool>,
}

pub struct RunManager {
    runs: Mutex<HashMap<String, Handle>>,
    /// Engagements with a start under way: a run is "active" from the moment its start is accepted,
    /// not only once it is in `runs`, so two starts at once cannot both go through (RUN-01).
    reserved: Mutex<HashSet<String>>,
    queue: Mutex<VecDeque<String>>,
    turn: Notify,
    limit: AtomicUsize,
    /// Engagements already checked for an interrupted run in this app session.
    recovered: Mutex<std::collections::HashSet<String>>,
}

impl Default for RunManager {
    fn default() -> Self {
        RunManager {
            runs: Mutex::new(HashMap::new()),
            reserved: Mutex::new(HashSet::new()),
            queue: Mutex::new(VecDeque::new()),
            turn: Notify::new(),
            limit: AtomicUsize::new(2),
            recovered: Mutex::new(Default::default()),
        }
    }
}

/// Proof that the Terms of Service and Acceptable Use Policy were accepted (PRD 15.3). The only way
/// to get one is `check`, and every way to launch a tool process needs one (`start`, `resume`, and
/// `retry_chunk` and `decide`, which can reopen a finished run): a command that forgets the check
/// does not compile, so the gate cannot be left out of a new path.
#[derive(Debug, Clone, Copy)]
pub struct TermsAccepted(());

impl TermsAccepted {
    pub fn check(store: &Store) -> AppResult<TermsAccepted> {
        crate::terms::require(store)?;
        Ok(TermsAccepted(()))
    }
}

/// An engagement's slot while its run is being started. Dropping it frees the slot, on success
/// (the run is in `runs` by then) and on every error alike.
struct Slot {
    manager: Arc<RunManager>,
    engagement_id: String,
}

impl Drop for Slot {
    fn drop(&mut self) {
        lock(&self.manager.reserved).remove(&self.engagement_id);
    }
}

/// What to run: a new run with a profile, or the rest of an existing one.
pub enum RunSpec {
    New(ProfileName),
    Resume(i64),
}

pub struct StartRequest {
    pub engagement_id: String,
    pub folder: PathBuf,
    pub settings: Settings,
    pub profile: ProfileName,
    /// Tool binaries to use instead of the verified bundled ones (tests only).
    pub tools: Option<ToolSet>,
    pub terms: TermsAccepted,
}

fn blocked(msg: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::RunBlocked, msg)
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// A run that was created and could not be started ends as stopped, with the reason.
fn give_up(folder: &Path, run_id: i64, why: &str) {
    if let Err(e) = RunDb::open(folder).and_then(|d| d.set_run_state(run_id, RunState::Stopped, Some(why))) {
        // The next launch finds the run "queued" and recovers it as interrupted (RUN-07).
        eprintln!("Run {run_id} could not be marked stopped after it failed to start: {}", e.message);
    }
}

/// RUN-07: marks a run that was going when Reconio last exited as interrupted. Its time is when
/// its log was last written. Call it only for an engagement with no run in memory.
pub fn recover(folder: &Path) -> AppResult<Option<i64>> {
    let db = RunDb::open(folder)?;
    let r = db.recover(|run| {
        std::fs::metadata(super::log::path(folder, run))
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or_else(crate::db::now)
    })?;
    if r.is_some() {
        provider_config::clean(folder);
    }
    Ok(r)
}

async fn verified_tools() -> AppResult<ToolSet> {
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
    Ok(set)
}

impl RunManager {
    pub fn new() -> Arc<RunManager> {
        Arc::new(RunManager::default())
    }

    fn runs(&self) -> std::sync::MutexGuard<'_, HashMap<String, Handle>> {
        lock(&self.runs)
    }

    /// RUN-08: runs at once across engagements (Settings → Performance).
    pub fn set_limit(&self, n: u32) {
        self.limit.store(n.max(1) as usize, Ordering::Relaxed);
        self.turn.notify_waiters();
    }

    /// RUN-07, once per engagement per app session, before any run starts there: a run that was
    /// going when Reconio last exited becomes interrupted.
    ///
    /// The engagement counts as checked only after the recovery succeeded: if it failed, the next
    /// start tries again instead of leaving the run marked as going for the whole session. The
    /// lock is held while it runs, so a second start cannot recover a run the first one just made.
    pub fn recover_once(&self, engagement_id: &str, folder: &Path) -> AppResult<Option<i64>> {
        let mut done = lock(&self.recovered);
        if done.contains(engagement_id) {
            return Ok(None);
        }
        if self.is_active(engagement_id) {
            done.insert(engagement_id.to_string());
            return Ok(None);
        }
        let r = recover(folder)?;
        done.insert(engagement_id.to_string());
        Ok(r)
    }

    /// A run is going in this engagement, or one is being started there.
    pub fn is_active(&self, engagement_id: &str) -> bool {
        self.runs().contains_key(engagement_id) || lock(&self.reserved).contains(engagement_id)
    }

    /// Takes the engagement's slot, or says a run is already active. Everything after it, up to the
    /// run being in `runs`, happens with the slot held.
    fn reserve(self: &Arc<Self>, engagement_id: &str) -> AppResult<Slot> {
        let mut reserved = lock(&self.reserved);
        if reserved.contains(engagement_id) || self.runs().contains_key(engagement_id) {
            return Err(blocked("A run is already active in this engagement. Stop it before starting another."));
        }
        reserved.insert(engagement_id.to_string());
        Ok(Slot { manager: self.clone(), engagement_id: engagement_id.to_string() })
    }

    pub fn active_count(&self) -> usize {
        self.runs().len()
    }

    /// SET-01: a run in any engagement that is, or is about to be, making requests to the passive sources.
    /// A paused or finished run holds no tool process, so it does not count.
    pub fn uses_providers(&self) -> bool {
        self.states().iter().any(|(_, s)| state_uses_providers(*s)) || !lock(&self.reserved).is_empty()
    }

    fn running_count(&self) -> usize {
        self.runs().values().filter(|h| h.ctx.view().state != RunState::Queued).count()
    }

    pub fn view(&self, engagement_id: &str) -> Option<RunView> {
        self.runs().get(engagement_id).map(|h| h.ctx.view())
    }

    /// Engagement ids with a run in memory, and that run's state (for the switcher).
    pub fn states(&self) -> Vec<(String, RunState)> {
        self.runs().iter().map(|(id, h)| (id.clone(), h.ctx.view().state)).collect()
    }

    /// Starts a new run (check 1 and the tool check first, SCOPE-08, ONB-02).
    pub async fn start(self: &Arc<Self>, req: StartRequest, events: Arc<dyn Events>) -> AppResult<RunView> {
        let profile = req.profile;
        self.launch(req.engagement_id, req.folder, req.settings, req.tools, RunSpec::New(profile), events, req.terms).await
    }

    /// Resumes a paused or interrupted run, or a finished one after Retry (RUN-06, RUN-07, RUN-09).
    #[allow(clippy::too_many_arguments)]
    pub async fn resume(
        self: &Arc<Self>,
        engagement_id: String,
        folder: PathBuf,
        settings: Settings,
        tools: Option<ToolSet>,
        run: i64,
        events: Arc<dyn Events>,
        terms: TermsAccepted,
    ) -> AppResult<RunView> {
        self.launch(engagement_id, folder, settings, tools, RunSpec::Resume(run), events, terms).await
    }

    /// The one place every run starts from (a new run, Resume, Retry on a finished run, a third-party
    /// choice that reopens one). The terms token is required here, and the engagement's slot is
    /// taken before anything else is read or written.
    #[allow(clippy::too_many_arguments)]
    async fn launch(
        self: &Arc<Self>,
        engagement_id: String,
        folder: PathBuf,
        settings: Settings,
        tools: Option<ToolSet>,
        spec: RunSpec,
        events: Arc<dyn Events>,
        _terms: TermsAccepted,
    ) -> AppResult<RunView> {
        let slot = self.reserve(&engagement_id)?;
        // SET-04: a run cannot start with an empty resolver list. Saved settings are validated, so this
        // only guards a caller that built its own settings.
        if settings.resolvers.is_empty() {
            return Err(blocked("The resolver list is empty. Add at least one resolver in Settings → Resolvers."));
        }
        self.recover_once(&engagement_id, &folder)?;
        self.limit.store(settings.performance.runs_at_once.max(1) as usize, Ordering::Relaxed);
        let db = RunDb::open(&folder)?;
        let rules = db.rules()?;
        let roots = roots::check_runnable(&rules).map_err(|b| blocked(b.message))?;
        // The run writes its log and its key file into `logs/` and `tmp/` of the engagement folder.
        // A link there would send them somewhere else (and `tmp/` holds API keys), so no run starts.
        for sub in ["logs", "tmp"] {
            super::private::refuse_link(&folder.join(sub)).map_err(|e| blocked(e.to_string()))?;
        }

        let (run_id, profile, plan, loaded) = match spec {
            RunSpec::New(name) => {
                if let Some(last) = db.last_run_id()?
                    && let Some(st @ (RunState::Paused | RunState::Interrupted | RunState::Queued)) = db.run_state(last)?
                {
                    return Err(blocked(format!("Run {last} is {}. Resume it or stop it before starting a new run.", st.as_str())));
                }
                // ENG-10: the program's caps and headers are read now and saved with the run, so
                // Resume sends the same values. A header that needs {handle} blocks the run.
                let program = ProgramRules::resolve(&crate::program::load(&db.conn)?).map_err(blocked)?;
                let tools = match tools {
                    Some(t) => t,
                    None => verified_tools().await?,
                };
                let mut profile = Profile::build(name, &settings);
                profile.program = program;
                let json = serde_json::to_string(&profile).map_err(|e| AppError::new(ErrorCode::Invalid, e.to_string()))?;
                let run_id = db.create_run(&json, RunState::Queued)?;
                let plan = Plan::fresh(&roots);
                // The run exists in the database from here. If it cannot be started after all, it is
                // marked stopped with the reason: it must not stay "queued" and block the next start.
                let started = self.spawn(engagement_id, folder.clone(), db, run_id, profile, tools, rules, roots, plan, None, events).await;
                if let Err(e) = &started {
                    give_up(&folder, run_id, &e.message);
                }
                drop(slot);
                return started;
            }
            RunSpec::Resume(run) => {
                let state = db.run_state(run)?.ok_or_else(|| AppError::new(ErrorCode::NotFound, "That run no longer exists."))?;
                if !matches!(state, RunState::Paused | RunState::Interrupted | RunState::Completed) {
                    return Err(blocked(format!("Run {run} is {} and cannot be resumed.", state.as_str())));
                }
                // A saved profile that is damaged refuses the resume: it is never swapped for a default one.
                let profile = Profile::from_saved(&db.profile_json(run)?)?;
                // The user's Resume of a paused or interrupted run retries failed chunks too; a
                // finished run is reopened only for chunks or hosts marked for work (Retry, Probe).
                let include_failed = matches!(state, RunState::Paused | RunState::Interrupted);
                let (plan, loaded) = resume::build(&db, run, &roots, profile.probe.enabled, include_failed, &Matcher::new(&rules))?;
                (run, profile, plan, loaded)
            }
        };
        let tools = match tools {
            Some(t) => t,
            None => verified_tools().await?,
        };
        let started = db.run_view("", run_id, Vec::new())?.and_then(|v| v.started_at);
        let started = self.spawn(engagement_id, folder, db, run_id, profile, tools, rules, roots, plan, Some((loaded, started)), events).await;
        drop(slot);
        started
    }

    #[allow(clippy::too_many_arguments)]
    async fn spawn(
        self: &Arc<Self>,
        engagement_id: String,
        folder: PathBuf,
        db: RunDb,
        run_id: i64,
        profile: Profile,
        tools: ToolSet,
        rules: Vec<crate::scope::Rule>,
        roots: Vec<String>,
        plan: Plan,
        loaded: Option<(resume::Loaded, Option<i64>)>,
        events: Arc<dyn Events>,
    ) -> AppResult<RunView> {
        let keys = tokio::task::spawn_blocking(provider_config::saved_keys).await.unwrap_or_default();
        let (cancel, cancel_rx) = watch::channel(false);
        let ctx = Arc::new(Ctx::new(engagement_id.clone(), folder, run_id, profile, tools, Matcher::new(&rules), roots, keys, db, events, cancel_rx));
        if let Some((l, started)) = loaded {
            ctx.load(l, started);
        }
        // SCOPE-11: the third-party policy decides which hosts may be probed. A run that cannot read
        // it does not start: without it a host behind a third party would be probed unasked.
        let policy = RunDb::open(&ctx.folder).and_then(|d| d.tp_config()).map_err(|e| {
            blocked(format!("The third-party policy could not be read ({}), so the run was not started. Nothing was sent to the target.", e.message))
        })?;
        ctx.set_third_party(policy);
        // RUN-08: beyond the limit the run waits in the queue, with its position on screen. The
        // count and the insert are one step under the lock, so runs that start at once cannot all
        // see a free place.
        let queued = {
            let mut runs = self.runs();
            if runs.contains_key(&engagement_id) {
                return Err(blocked("A run is already active in this engagement."));
            }
            let going = runs.values().filter(|h| h.ctx.view().state != RunState::Queued).count();
            runs.insert(engagement_id.clone(), Handle { ctx: ctx.clone(), cancel });
            going >= self.limit.load(Ordering::Relaxed)
        };
        if queued {
            let pos = {
                let mut q = lock(&self.queue);
                q.push_back(engagement_id.clone());
                q.len() as u32
            };
            ctx.update(|v| {
                v.state = RunState::Queued;
                v.queue_position = Some(pos);
            });
            ctx.save_state(RunState::Queued);
            ctx.say("reconio", super::Level::Info, format!("Run {run_id} is queued at position {pos}. It starts when a run in another engagement ends."));
        }
        let view = ctx.view();
        let me = self.clone();
        let id = engagement_id;
        tokio::spawn(async move {
            if queued && !me.wait_turn(&id, &ctx).await {
                // Stopped (or paused, when Reconio quits) while queued: nothing ran.
                let end = if ctx.pause_requested() { RunState::Paused } else { RunState::Stopped };
                ctx.update(|v| {
                    v.state = end;
                    v.queue_position = None;
                });
                ctx.save_state(end);
                ctx.publish();
            } else {
                if queued {
                    ctx.mark_started();
                }
                orchestrator::run(ctx, plan).await;
            }
            me.runs().remove(&id);
            me.turn.notify_waiters();
        });
        Ok(view)
    }

    /// Waits until this run is first in the queue and a slot is free. False if it was stopped.
    async fn wait_turn(&self, id: &str, ctx: &Arc<Ctx>) -> bool {
        loop {
            let notified = self.turn.notified();
            if ctx.cancelled() {
                lock(&self.queue).retain(|x| x != id);
                self.turn.notify_waiters();
                return false;
            }
            let pos = lock(&self.queue).iter().position(|x| x == id).map(|p| p as u32 + 1);
            let free = self.running_count() < self.limit.load(Ordering::Relaxed);
            if pos == Some(1) && free {
                lock(&self.queue).pop_front();
                self.turn.notify_waiters();
                return true;
            }
            if ctx.view().queue_position != pos {
                ctx.update(|v| v.queue_position = pos);
                ctx.publish();
            }
            tokio::select! {
                _ = notified => {}
                _ = tokio::time::sleep(std::time::Duration::from_millis(500)) => {}
            }
        }
    }

    fn handle_ctx(&self, engagement_id: &str) -> Option<(Arc<Ctx>, watch::Sender<bool>)> {
        self.runs().get(engagement_id).map(|h| (h.ctx.clone(), h.cancel.clone()))
    }

    /// RUN-05: ends the run. Tool processes are killed at once; every parsed result is kept.
    /// A paused or interrupted run ends as Stopped too ("Discard the rest").
    pub fn stop(&self, engagement_id: &str, folder: &Path) -> AppResult<Option<RunView>> {
        if let Some((ctx, cancel)) = self.handle_ctx(engagement_id) {
            // A Stop after a Pause is a Stop: the run ends as Stopped, not Paused (RUN-05, RUN-06).
            ctx.request_stop();
            ctx.update(|v| v.state = RunState::Stopping);
            ctx.publish();
            let _ = cancel.send(true);
            self.turn.notify_waiters();
            return Ok(Some(ctx.view()));
        }
        let db = RunDb::open(folder)?;
        let run = db.last_run_id()?.ok_or_else(|| AppError::new(ErrorCode::NotFound, "No run is active in this engagement."))?;
        match db.run_state(run)? {
            Some(RunState::Paused | RunState::Interrupted) => {
                db.set_run_state(run, RunState::Stopped, None)?;
                let log = super::log::RunLog::open(folder, run);
                log.push("reconio", super::Level::Warn, format!("Run {run} stopped. The unfinished chunks are not run; every result found so far is kept."));
                log.take();
                Ok(db.run_view(engagement_id, run, roots::root_domains(&db.rules()?))?)
            }
            _ => Err(AppError::new(ErrorCode::NotFound, "No run is active in this engagement.")),
        }
    }

    /// RUN-06: ends the tool processes after their output is flushed; unfinished chunks wait.
    pub fn pause(&self, engagement_id: &str) -> AppResult<RunView> {
        let (ctx, cancel) = self.handle_ctx(engagement_id).ok_or_else(|| AppError::new(ErrorCode::NotFound, "No run is active in this engagement."))?;
        if ctx.view().state != RunState::Running {
            return Err(AppError::new(ErrorCode::Invalid, "Only a running run can be paused."));
        }
        if !ctx.request_pause() {
            return Err(AppError::new(ErrorCode::Invalid, "The run is being stopped and cannot be paused."));
        }
        ctx.update(|v| v.state = RunState::Pausing);
        ctx.publish();
        let _ = cancel.send(true);
        Ok(ctx.view())
    }

    /// RUN-09: runs a failed chunk again. In a run that is going it runs at once; in a finished
    /// run it resumes the run with that chunk; in a paused or interrupted run it waits for Resume.
    #[allow(clippy::too_many_arguments)]
    pub async fn retry_chunk(
        self: &Arc<Self>,
        engagement_id: String,
        folder: PathBuf,
        settings: Settings,
        tools: Option<ToolSet>,
        stage: Stage,
        seq: u32,
        events: Arc<dyn Events>,
        terms: TermsAccepted,
    ) -> AppResult<Option<RunView>> {
        if let Some((ctx, _)) = self.handle_ctx(&engagement_id) {
            ctx.retry_chunk(stage, seq)?;
            ctx.publish();
            return Ok(Some(ctx.view()));
        }
        let db = RunDb::open(&folder)?;
        let run = db.last_run_id()?.ok_or_else(|| AppError::new(ErrorCode::NotFound, "No run to retry."))?;
        if !db.set_chunk_state_by_seq(run, stage, seq, "failed", "pending")? {
            return Err(AppError::new(ErrorCode::Invalid, "Only a failed chunk can be retried."));
        }
        match db.run_state(run)? {
            Some(RunState::Completed) => {
                drop(db);
                Ok(Some(self.resume(engagement_id, folder, settings, tools, run, events, terms).await?))
            }
            _ => Ok(db.run_view(&engagement_id, run, roots::root_domains(&db.rules()?))?),
        }
    }

    /// SCOPE-11: applies Probe and Skip choices. Hosts chosen for Probe are probed as part of
    /// the same run: at once if it is going, by reopening it if it has finished, and on Resume
    /// if it is paused or interrupted.
    #[allow(clippy::too_many_arguments)]
    pub async fn decide(
        self: &Arc<Self>,
        engagement_id: String,
        folder: PathBuf,
        settings: Settings,
        tools: Option<ToolSet>,
        hosts: Vec<super::thirdparty::HostChoice>,
        providers: Vec<super::thirdparty::ProviderChoice>,
        remember: bool,
        events: Arc<dyn Events>,
        terms: TermsAccepted,
    ) -> AppResult<Vec<String>> {
        let db = RunDb::open(&folder)?;
        let run = match self.view(&engagement_id) {
            Some(v) => v.run_id,
            None => db.last_run_id()?.ok_or_else(|| AppError::new(ErrorCode::NotFound, "No run to decide for."))?,
        };
        let probe = db.decide(run, &hosts, &providers, remember)?;
        if let Some((ctx, _)) = self.handle_ctx(&engagement_id) {
            if remember && let Ok(cfg) = db.tp_config() {
                ctx.set_third_party(cfg);
            }
            ctx.say(
                "reconio",
                super::Level::Info,
                format!("Third-party decisions applied: {} host{} to probe", probe.len(), if probe.len() == 1 { "" } else { "s" }),
            );
            ctx.release(probe.clone());
            ctx.publish();
        } else if !probe.is_empty() && db.run_state(run)? == Some(RunState::Completed) {
            drop(db);
            self.resume(engagement_id, folder, settings, tools, run, events, terms).await?;
        }
        Ok(probe)
    }

    /// RUN-09: leaves a failed chunk out.
    pub fn skip_chunk(&self, engagement_id: &str, folder: &Path, stage: Stage, seq: u32) -> AppResult<Option<RunView>> {
        if let Some((ctx, _)) = self.handle_ctx(engagement_id) {
            ctx.skip_chunk(stage, seq)?;
            ctx.publish();
            return Ok(Some(ctx.view()));
        }
        let db = RunDb::open(folder)?;
        let run = db.last_run_id()?.ok_or_else(|| AppError::new(ErrorCode::NotFound, "No run found."))?;
        if !db.set_chunk_state_by_seq(run, stage, seq, "failed", "skipped")? {
            return Err(AppError::new(ErrorCode::Invalid, "Only a failed chunk can be skipped."));
        }
        db.run_view(engagement_id, run, roots::root_domains(&db.rules()?))
    }

    /// Quitting Reconio pauses every run, so the next launch can resume it, and waits up to
    /// `limit` for the tools to end.
    pub async fn pause_all(&self, limit: std::time::Duration) {
        let all: Vec<(Arc<Ctx>, watch::Sender<bool>)> = self.runs().values().map(|h| (h.ctx.clone(), h.cancel.clone())).collect();
        for (ctx, cancel) in all {
            // A run the user is already stopping stays a stop: quitting does not bring it back.
            if ctx.request_pause() {
                ctx.update(|v| v.state = RunState::Pausing);
            }
            let _ = cancel.send(true);
        }
        self.turn.notify_waiters();
        let deadline = tokio::time::Instant::now() + limit;
        while self.active_count() > 0 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }
}

/// Whether a run in this state is making requests, or will be shortly (Test key waits for it to end).
fn state_uses_providers(s: RunState) -> bool {
    matches!(s, RunState::Queued | RunState::Running | RunState::Pausing | RunState::Stopping)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_recovery_is_tried_again_not_remembered_as_done() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("not-a-folder");
        std::fs::write(&file, b"x").unwrap();
        let broken = file.join("engagement");
        let m = RunManager::new();
        assert!(m.recover_once("e1", &broken).is_err());
        assert!(m.recover_once("e1", &broken).is_err(), "the engagement was not marked as checked after a failure");
        let good = dir.path().join("ok");
        std::fs::create_dir(&good).unwrap();
        assert_eq!(m.recover_once("e2", &good).unwrap(), None);
        assert_eq!(m.recover_once("e2", &broken).unwrap(), None, "once it worked, it is not run again this session");
    }

    #[test]
    fn only_a_run_that_makes_requests_blocks_a_key_test() {
        for s in [RunState::Queued, RunState::Running, RunState::Pausing, RunState::Stopping] {
            assert!(state_uses_providers(s), "{s:?}");
        }
        for s in [RunState::Paused, RunState::Completed, RunState::Stopped, RunState::Failed, RunState::Interrupted] {
            assert!(!state_uses_providers(s), "{s:?}");
        }
        assert!(!RunManager::new().uses_providers());
    }
}
