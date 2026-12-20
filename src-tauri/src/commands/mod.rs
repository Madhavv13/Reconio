//! Typed IPC commands (PRD §9.4). The webview never passes raw arguments to a tool;
//! it names an action and the core builds the arguments itself (§9.2).

pub mod engagement;
pub mod export;
pub mod program;
pub mod results;
pub mod run;
pub mod scope;
pub mod settings;
pub mod system;
pub mod thirdparty;
pub mod tools;
pub mod update;

use crate::engagements::{EngagementDb, Store};
use crate::error::{AppError, AppResult, ErrorCode};
use crate::pipeline::store::RunDb;
use crate::pipeline::{EVT_RUN_LOG, EVT_RUN_STATE, Events, LogLine, RunLogEvent, RunView};
use rusqlite::Connection;
use std::sync::{Arc, Mutex, MutexGuard};
use tauri::{AppHandle, Emitter, Manager, State};

/// App-wide state. Lock order is always `store`, then `active`. Cloning it is cheap and gives
/// another handle on the same state, which is how a command hands it to a blocking thread.
#[derive(Clone)]
pub struct AppState {
    pub store: Arc<Mutex<Store>>,
    /// The open engagement's database: one writer per database (§9.2).
    pub active: Arc<Mutex<Option<EngagementDb>>>,
    /// Active runs in every engagement. Each run has its own database connection.
    pub runs: Arc<crate::pipeline::RunManager>,
    /// The export preview being built, so a newer one can stop it.
    pub preview: Arc<export::PreviewSlot>,
}

impl AppState {
    pub fn new(store: Store, active: Option<EngagementDb>, runs: Arc<crate::pipeline::RunManager>) -> AppState {
        AppState { store: Arc::new(Mutex::new(store)), active: Arc::new(Mutex::new(active)), runs, preview: Arc::default() }
    }

    pub fn store(&self) -> MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(|p| p.into_inner())
    }
    pub fn active(&self) -> MutexGuard<'_, Option<EngagementDb>> {
        self.active.lock().unwrap_or_else(|p| p.into_inner())
    }
    /// Like `active_folder`, for a command that changes data: refused while the engagement is
    /// open read-only after a failed integrity check (NFR-R3).
    pub fn writable_folder(&self) -> AppResult<(String, std::path::PathBuf)> {
        let found = self.active_folder()?;
        if self.active().as_ref().is_some_and(|e| e.integrity().is_some()) {
            return Err(read_only());
        }
        Ok(found)
    }
    /// The open engagement's id and folder.
    pub fn active_folder(&self) -> AppResult<(String, std::path::PathBuf)> {
        let store = self.store();
        let active = self.active();
        let e = active.as_ref().ok_or_else(no_engagement)?;
        Ok((e.id.clone(), store.folder(&e.id)))
    }
}

pub fn no_engagement() -> AppError {
    AppError::new(ErrorCode::NoEngagement, "Open or create an engagement first.")
}

pub fn read_only() -> AppError {
    AppError::new(
        ErrorCode::ReadOnly,
        "This engagement is open read-only because its database failed an integrity check. Results can be viewed, but nothing can be changed. See the notice at the top of the window.",
    )
}

/// ENG-02: the window title is `<engagement> — Reconio`.
pub fn set_title(app: &AppHandle, engagement: Option<&str>) {
    if let Some(w) = app.get_webview_window("main") {
        let title = match engagement {
            Some(n) => format!("{n} — Reconio"),
            None => "Reconio".to_string(),
        };
        let _ = w.set_title(&title);
    }
}

/// Shows a file or folder in the OS file manager. Only Rust-derived paths come here: the webview
/// has no opener permission and names an engagement by id, never a path (§9.2).
pub fn reveal(path: &std::path::Path) -> Result<()> {
    tauri_plugin_opener::reveal_item_in_dir(path).map_err(|e| AppError::new(ErrorCode::Io, format!("Could not open the file manager: {e}")))
}

pub type Result<T> = AppResult<T>;

// ---------- off the main thread ----------
//
// In Tauri v2 a plain `fn` command runs on the main thread, and a sort over 50,000 rows, a copy of
// 100,000 lines, an integrity check or a folder walk there freezes the window. Every command that
// touches a database or the disk is `async` and does its work through these helpers, which run on
// the blocking pool and never keep a lock while they wait for the database.

/// Runs blocking work (database reads, file writes, a dialog) off the UI thread.
pub async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(work).await.map_err(|e| AppError::new(ErrorCode::Io, format!("The work stopped unexpectedly: {e}")))?
}

/// Runs `f` on the blocking pool with the open engagement's database, on a connection of its own
/// (WAL lets it read while a run writes). The engagement is looked up once, and no lock is held
/// while `f` runs. A read-only engagement (NFR-R3) opens read-only, so a write fails there.
pub async fn with_db<T: Send + 'static>(state: &State<'_, AppState>, f: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static) -> Result<T> {
    let st = state.inner().clone();
    blocking(move || {
        let (_, folder) = st.active_folder()?;
        f(&mut RunDb::open(&folder)?.conn)
    })
    .await
}

/// Like `with_db`, for a command that changes data: refused while the engagement is read-only.
pub async fn with_writable_db<T: Send + 'static>(state: &State<'_, AppState>, f: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static) -> Result<T> {
    let st = state.inner().clone();
    blocking(move || {
        let (_, folder) = st.writable_folder()?;
        f(&mut RunDb::open(&folder)?.conn)
    })
    .await
}

/// Runs `f` on the blocking pool with the app database (settings, the engagement list). The store
/// lock is held only for `f`, which must be short: copy what a long job needs and let go.
pub async fn with_store<T: Send + 'static>(state: &State<'_, AppState>, f: impl FnOnce(&Store) -> Result<T> + Send + 'static) -> Result<T> {
    let st = state.inner().clone();
    blocking(move || f(&st.store())).await
}

/// Sends run events to the window (NFR-P4: batched by the orchestrator).
pub(crate) struct WindowEvents(pub AppHandle);

impl Events for WindowEvents {
    fn state(&self, view: &RunView) {
        let _ = self.0.emit(EVT_RUN_STATE, view);
    }
    fn log(&self, engagement_id: &str, run_id: i64, lines: &[LogLine]) {
        let _ = self.0.emit(EVT_RUN_LOG, RunLogEvent { engagement_id: engagement_id.to_string(), run_id, lines: lines.to_vec() });
    }
}
