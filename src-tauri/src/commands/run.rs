//! Run commands (PRD §9.4, RUN). The webview names a profile; the core builds every argument.

use super::{AppState, Result};
use crate::error::{AppError, ErrorCode};
use crate::pipeline::log::{self, LogLine};
use crate::pipeline::manager::{StartRequest, TermsAccepted};
use crate::pipeline::profile::ProfileView;
use crate::pipeline::store::RunDb;
use crate::pipeline::{EVT_RUN_LOG, EVT_RUN_STATE, Events, Profile, ProfileName, RunLogEvent, RunSummary, RunView, Stage};
use crate::scope::roots;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};

/// Sends run events to the window (NFR-P4: batched by the orchestrator).
struct WindowEvents(AppHandle);

impl Events for WindowEvents {
    fn state(&self, view: &RunView) {
        let _ = self.0.emit(EVT_RUN_STATE, view);
    }
    fn log(&self, engagement_id: &str, run_id: i64, lines: &[LogLine]) {
        let _ = self.0.emit(EVT_RUN_LOG, RunLogEvent { engagement_id: engagement_id.to_string(), run_id, lines: lines.to_vec() });
    }
}

/// The three built-in profiles with the current settings (RUN-02).
#[tauri::command]
pub fn run_profiles(state: State<'_, AppState>) -> Result<Vec<ProfileView>> {
    let s = state.store().settings()?;
    Ok(ProfileName::ALL.iter().map(|n| Profile::build(*n, &s).view()).collect())
}

#[tauri::command]
pub async fn run_start(app: AppHandle, state: State<'_, AppState>, profile: ProfileName) -> Result<RunView> {
    // PRD 15.3: nothing runs until the Terms of Service and Acceptable Use Policy are accepted. The
    // manager will not start a run without the token this gives.
    let terms = TermsAccepted::check(&state.store())?;
    let (engagement_id, folder) = state.writable_folder()?;
    let settings = state.store().settings()?;
    let req = StartRequest { engagement_id, folder, settings, profile, tools: None, terms };
    state.runs.start(req, Arc::new(WindowEvents(app))).await
}

/// RUN-05: Stop. For a paused or interrupted run this is "Discard the rest".
#[tauri::command]
pub fn run_stop(state: State<'_, AppState>) -> Result<Option<RunView>> {
    let (id, folder) = state.writable_folder()?;
    state.runs.stop(&id, &folder)
}

/// RUN-06: Pause.
#[tauri::command]
pub fn run_pause(state: State<'_, AppState>) -> Result<RunView> {
    let (id, _) = state.active_folder()?;
    state.runs.pause(&id)
}

/// RUN-06, RUN-07: Resume a paused or interrupted run. Only unfinished chunks run.
#[tauri::command]
pub async fn run_resume(app: AppHandle, state: State<'_, AppState>, run_id: i64) -> Result<RunView> {
    let terms = TermsAccepted::check(&state.store())?;
    let (id, folder) = state.writable_folder()?;
    let settings = state.store().settings()?;
    state.runs.resume(id, folder, settings, None, run_id, Arc::new(WindowEvents(app)), terms).await
}

/// RUN-09: Retry a failed chunk.
#[tauri::command]
pub async fn run_chunk_retry(app: AppHandle, state: State<'_, AppState>, stage: Stage, seq: u32) -> Result<Option<RunView>> {
    // Retry on a finished run reopens it, so it needs the same acceptance as a start.
    let terms = TermsAccepted::check(&state.store())?;
    let (id, folder) = state.writable_folder()?;
    let settings = state.store().settings()?;
    state.runs.retry_chunk(id, folder, settings, None, stage, seq, Arc::new(WindowEvents(app)), terms).await
}

/// RUN-09: Skip a failed chunk.
#[tauri::command]
pub fn run_chunk_skip(state: State<'_, AppState>, stage: Stage, seq: u32) -> Result<Option<RunView>> {
    let (id, folder) = state.writable_folder()?;
    state.runs.skip_chunk(&id, &folder, stage, seq)
}

/// The run going in the open engagement, or else its last run. None before the first run.
/// The first call for an engagement also marks a run left over from a crash as interrupted.
#[tauri::command]
pub fn run_current(state: State<'_, AppState>) -> Result<Option<RunView>> {
    let (id, folder) = state.active_folder()?;
    if let Some(v) = state.runs.view(&id) {
        return Ok(Some(v));
    }
    // A read-only engagement is not changed, so a run left over from a crash is shown as it is.
    if !crate::db::is_read_only(&folder) {
        state.runs.recover_once(&id, &folder)?;
    }
    let db = RunDb::open(&folder)?;
    let Some(run) = db.last_run_id()? else { return Ok(None) };
    let roots = roots::root_domains(&db.rules()?);
    db.run_view(&id, run, roots)
}

#[tauri::command]
pub fn run_history(state: State<'_, AppState>) -> Result<Vec<RunSummary>> {
    let (_, folder) = state.active_folder()?;
    RunDb::open(&folder)?.history()
}

/// The end of a run's log, for a Pipeline screen opened while the run is going (RUN-10).
#[tauri::command]
pub fn run_log_tail(state: State<'_, AppState>, run_id: i64) -> Result<Vec<LogLine>> {
    let (_, folder) = state.active_folder()?;
    Ok(log::tail(&folder, run_id, 2000))
}

/// Opens the full log file in the OS's default app.
#[tauri::command]
pub fn run_open_log(state: State<'_, AppState>, run_id: i64) -> Result<()> {
    let (_, folder) = state.active_folder()?;
    let path = log::path(&folder, run_id);
    if !path.is_file() {
        return Err(AppError::new(ErrorCode::NotFound, "This run has no log file."));
    }
    tauri_plugin_opener::open_path(&path, None::<&str>).map_err(|e| AppError::new(ErrorCode::Io, format!("Could not open the log file: {e}")))
}

#[derive(serde::Serialize, ts_rs::TS)]
#[ts(export)]
pub struct RunDetailsView {
    pub details: crate::pipeline::details::RunDetails,
    /// Reconio's own version, recorded beside the tools' (RUN-11).
    pub app_version: String,
    pub engagement: String,
}

/// RUN-11: tool versions, exact arguments, chunks and the saved profile of one run.
#[tauri::command]
pub fn run_details(app: AppHandle, state: State<'_, AppState>, run_id: i64) -> Result<RunDetailsView> {
    let (id, folder) = state.active_folder()?;
    let engagement = state.store().get(&id)?.name;
    let details = RunDb::open(&folder)?.details(run_id)?.ok_or_else(|| AppError::new(ErrorCode::NotFound, "That run no longer exists."))?;
    Ok(RunDetailsView { details, app_version: app.package_info().version.to_string(), engagement })
}

/// SCOPE-05: one page of what the scope checks dropped in a run.
#[tauri::command]
pub fn run_drops(
    state: State<'_, AppState>,
    run_id: i64,
    filter: crate::pipeline::details::DropFilter,
    offset: u32,
    limit: u32,
) -> Result<crate::pipeline::details::DropPage> {
    let (_, folder) = state.active_folder()?;
    RunDb::open(&folder)?.drop_page(run_id, filter, offset, limit.min(1000))
}
