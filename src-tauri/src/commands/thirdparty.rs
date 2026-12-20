//! Third-party host commands (SCOPE-11, PRD §9.4) and the engagement's third-party policy.

use super::{AppState, Result};
use crate::limits;
use crate::pipeline::store::RunDb;
use crate::pipeline::thirdparty::{HostChoice, ProviderChoice, ThirdPartyView, TpPolicy};
use crate::pipeline::{EVT_RUN_LOG, EVT_RUN_STATE, Events, LogLine, RunLogEvent, RunView};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};

struct WindowEvents(AppHandle);

impl Events for WindowEvents {
    fn state(&self, view: &RunView) {
        let _ = self.0.emit(EVT_RUN_STATE, view);
    }
    fn log(&self, engagement_id: &str, run_id: i64, lines: &[LogLine]) {
        let _ = self.0.emit(EVT_RUN_LOG, RunLogEvent { engagement_id: engagement_id.to_string(), run_id, lines: lines.to_vec() });
    }
}

/// The review list of the run going on, or else of the last run.
#[tauri::command]
pub fn third_party_list(state: State<'_, AppState>) -> Result<ThirdPartyView> {
    let (id, folder) = state.active_folder()?;
    let db = RunDb::open(&folder)?;
    let run = match state.runs.view(&id) {
        Some(v) => Some(v.run_id),
        None => db.last_run_id()?,
    };
    db.third_party_view(run)
}

/// Probe or Skip, per host or per provider, optionally remembered for the engagement.
/// Returns the hosts that will be probed.
#[tauri::command]
pub async fn third_party_decide(
    app: AppHandle,
    state: State<'_, AppState>,
    hosts: Vec<HostChoice>,
    providers: Vec<ProviderChoice>,
    remember: bool,
) -> Result<Vec<String>> {
    limits::count("The host list", hosts.len(), limits::DECISIONS_MAX)?;
    limits::count("The provider list", providers.len(), limits::DECISIONS_MAX)?;
    for h in &hosts {
        limits::text_chars("A host", &h.host, limits::HOST_MAX)?;
    }
    for p in &providers {
        limits::text_chars("A provider", &p.provider, limits::HOST_MAX)?;
    }
    // A Probe choice on a finished run reopens it, so it needs the same acceptance as a start.
    let terms = crate::pipeline::manager::TermsAccepted::check(&state.store())?;
    let (id, folder) = state.writable_folder()?;
    let settings = state.store().settings()?;
    state.runs.decide(id, folder, settings, None, hosts, providers, remember, Arc::new(WindowEvents(app)), terms).await
}

#[tauri::command]
pub fn third_party_forget(state: State<'_, AppState>, id: i64) -> Result<()> {
    let (_, folder) = state.writable_folder()?;
    RunDb::open(&folder)?.forget(id)
}

#[tauri::command]
pub fn third_party_policy_get(state: State<'_, AppState>) -> Result<TpPolicy> {
    let (_, folder) = state.active_folder()?;
    RunDb::open(&folder)?.tp_policy()
}

/// Applies from the next run; a run going on keeps the policy it started with.
#[tauri::command]
pub fn third_party_policy_set(state: State<'_, AppState>, policy: TpPolicy) -> Result<TpPolicy> {
    let (_, folder) = state.writable_folder()?;
    let db = RunDb::open(&folder)?;
    db.set_tp_policy(policy)?;
    db.tp_policy()
}
