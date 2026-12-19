//! Update commands (UPD-01, UPD-03). Groundwork only: nothing is set up in this build, so these
//! report `not_configured` and the check is refused before it connects (see `update.rs`).
//!
//! The webview names an action. Rust reads the saved privacy switch, builds the endpoint and key from
//! constants, and runs the updater plugin. The plugin's own JavaScript commands are not granted to
//! the webview (capabilities/default.json), so it cannot reach the network by that route.

use super::{AppState, Result};
use crate::error::{AppError, ErrorCode};
use crate::privacy::{self, Toggle};
use crate::update::{self, BUILD, Last, UpdateStatus};
use std::sync::Mutex;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_updater::{Update, UpdaterExt};

/// What the last check found, and the update itself, ready to install.
#[derive(Default)]
pub struct UpdaterState {
    pending: Mutex<Option<Update>>,
    last: Mutex<Option<Last>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn failed(what: &str, e: impl std::fmt::Display) -> AppError {
    AppError::new(ErrorCode::Io, format!("{what}: {e}"))
}

fn current(state: &AppState, up: &UpdaterState) -> Result<UpdateStatus> {
    let p = state.store().settings()?.privacy;
    let last = lock(&up.last).clone();
    Ok(update::status(&p, &BUILD, last.as_ref(), state.runs.active_count() > 0))
}

/// The only place that connects to the update endpoint. `update::check` calls it after the switch
/// and the endpoint have been checked.
async fn fetch(app: AppHandle, endpoint: String, pubkey: String) -> Result<Option<Update>> {
    let url: tauri::Url = endpoint.parse().map_err(|e| failed("The update endpoint is not a valid URL", e))?;
    let updater = app
        .updater_builder()
        .pubkey(pubkey)
        .endpoints(vec![url])
        .map_err(|e| failed("The update endpoint is not allowed", e))?
        .build()
        .map_err(|e| failed("Reconio could not prepare the update check", e))?;
    updater.check().await.map_err(|e| failed("The update check failed", e))
}

/// Checks now, if the switch is on and an update service exists. Otherwise returns the refusal.
async fn check_now(app: &AppHandle, state: &AppState, up: &UpdaterState) -> Result<UpdateStatus> {
    let p = state.store().settings()?.privacy;
    let found = update::check(&p, &BUILD, |endpoint, key| fetch(app.clone(), endpoint, key)).await?;
    match found {
        Some(u) => {
            *lock(&up.last) = Some(Last::Available { version: u.version.clone(), notes: u.body.clone() });
            *lock(&up.pending) = Some(u);
        }
        None => {
            *lock(&up.last) = Some(Last::UpToDate);
            *lock(&up.pending) = None;
        }
    }
    current(state, up)
}

#[tauri::command]
pub fn update_status(state: State<'_, AppState>, up: State<'_, UpdaterState>) -> Result<UpdateStatus> {
    current(&state, &up)
}

/// UPD-01: a manual check. Refused when "Check for updates" is off and when no update service exists.
#[tauri::command]
pub async fn update_check(app: AppHandle, state: State<'_, AppState>, up: State<'_, UpdaterState>) -> Result<UpdateStatus> {
    check_now(&app, &state, &up).await
}

/// UPD-01, UPD-03: downloads the update that was found, verifies its signature and installs it, never
/// while a run is active. The guard runs before the download and again just before the install,
/// because a run can start while the download is going.
#[tauri::command]
pub async fn update_install(state: State<'_, AppState>, up: State<'_, UpdaterState>) -> Result<()> {
    let p = state.store().settings()?.privacy;
    privacy::allow(&p, Toggle::Updates)?;
    if !BUILD.configured() {
        return Err(AppError::new(ErrorCode::NotConfigured, "Updates are not set up in this build, so there is nothing to install."));
    }
    update::apply_guard(&state.runs)?;
    let pending = lock(&up.pending).take();
    let Some(u) = pending else {
        return Err(AppError::new(ErrorCode::NotFound, "No update has been found yet. Check for updates first."));
    };
    let bytes = u.download(|_, _| {}, || {}).await.map_err(|e| failed("The update could not be downloaded or its signature did not verify", e))?;
    if let Err(e) = update::apply_guard(&state.runs) {
        // Keep it, so the user can install once the run has ended.
        *lock(&up.pending) = Some(u);
        return Err(e);
    }
    u.install(bytes).map_err(|e| failed("The update could not be installed. The current version is unchanged", e))
}

/// UPD-01: checks on launch and every 24 hours, unless the switch is off. With nothing set up, or
/// with the switch off, each pass is refused before it connects, so this does nothing.
pub fn spawn_auto_check(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        loop {
            {
                let state = app.state::<AppState>();
                let up = app.state::<UpdaterState>();
                let _ = check_now(&app, &state, &up).await;
            }
            tokio::time::sleep(std::time::Duration::from_secs(24 * 60 * 60)).await;
        }
    });
}
