//! Run commands (PRD §9.4, RUN). The webview names a profile; the core builds every argument.

use super::{AppState, Result};
use crate::error::{AppError, ErrorCode};
use crate::pipeline::log::{self, LogLine};
use crate::pipeline::manager::StartRequest;
use crate::pipeline::profile::ProfileView;
use crate::pipeline::store::RunDb;
use crate::pipeline::{Events, Profile, ProfileName, RunLogEvent, RunSummary, RunView, EVT_RUN_LOG, EVT_RUN_STATE};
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
    let (engagement_id, folder) = state.active_folder()?;
    let settings = state.store().settings()?;
    let req = StartRequest { engagement_id, folder, settings, profile, tools: None };
    state.runs.start(req, Arc::new(WindowEvents(app))).await
}

#[tauri::command]
pub fn run_stop(state: State<'_, AppState>) -> Result<RunView> {
    let (id, _) = state.active_folder()?;
    state.runs.stop(&id)
}

/// The run going in the open engagement, or else its last run. None before the first run.
#[tauri::command]
pub fn run_current(state: State<'_, AppState>) -> Result<Option<RunView>> {
    let (id, folder) = state.active_folder()?;
    if let Some(v) = state.runs.view(&id) {
        return Ok(Some(v));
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
    tauri_plugin_opener::open_path(&path, None::<&str>)
        .map_err(|e| AppError::new(ErrorCode::Io, format!("Could not open the log file: {e}")))
}
