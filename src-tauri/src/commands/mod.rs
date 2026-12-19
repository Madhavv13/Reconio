//! Typed IPC commands (PRD §9.4). The webview never passes raw arguments to a tool;
//! it names an action and the core builds the arguments itself (§9.2).

pub mod engagement;
pub mod program;
pub mod export;
pub mod results;
pub mod run;
pub mod thirdparty;
pub mod scope;
pub mod settings;
pub mod tools;

use crate::engagements::{EngagementDb, Store};
use crate::error::{AppError, AppResult, ErrorCode};
use std::sync::{Mutex, MutexGuard};
use tauri::{AppHandle, Manager};

/// App-wide state. Lock order is always `store`, then `active`.
pub struct AppState {
    pub store: Mutex<Store>,
    /// The open engagement's database: one writer per database (§9.2).
    pub active: Mutex<Option<EngagementDb>>,
    /// Active runs in every engagement. Each run has its own database connection.
    pub runs: std::sync::Arc<crate::pipeline::RunManager>,
}

impl AppState {
    pub fn store(&self) -> MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(|p| p.into_inner())
    }
    pub fn active(&self) -> MutexGuard<'_, Option<EngagementDb>> {
        self.active.lock().unwrap_or_else(|p| p.into_inner())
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

pub type Result<T> = AppResult<T>;
