//! Export commands (PRD §9.4, EXP). The webview names a view, its filter, a preset and a format.
//! Rust builds the SQL, opens the save dialog, chooses nothing the webview sends as a path, and
//! writes off the UI thread (EXP-05).

use super::{AppState, Result};
use crate::error::{AppError, ErrorCode};
use crate::export::{self, Context, Preview, Spec, Text};
use crate::pipeline::store::RunDb;
use serde::Serialize;
use std::path::PathBuf;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_dialog::DialogExt;
use ts_rs::TS;

/// What `export_write` did.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(tag = "outcome", rename_all = "snake_case")]
#[ts(export, rename = "ExportSaved")]
pub enum Saved {
    Saved { path: String, records: u32 },
    /// The user closed the save dialog.
    Cancelled,
}

/// The open engagement's folder and name.
struct Job {
    folder: PathBuf,
    ctx: Context,
}

fn job(state: &State<'_, AppState>) -> Result<Job> {
    let (id, folder) = state.active_folder()?;
    let engagement = state.store().get(&id)?.name;
    Ok(Job { folder, ctx: Context { engagement, exported_at: crate::db::now() } })
}

/// Runs blocking work (database reads, file writes, the save dialog) off the UI thread.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| AppError::new(ErrorCode::Io, format!("The export stopped unexpectedly: {e}")))?
}

/// EXP-03: the first 50 lines of an export and how many lines it has.
#[tauri::command]
pub async fn export_preview(state: State<'_, AppState>, spec: Spec) -> Result<Preview> {
    let job = job(&state)?;
    blocking(move || export::preview(&RunDb::open(&job.folder)?.conn, &spec, &job.ctx)).await
}

/// EXP-06: an export as text for the clipboard. Refused above 50,000 lines.
#[tauri::command]
pub async fn export_clipboard(state: State<'_, AppState>, spec: Spec) -> Result<Text> {
    let job = job(&state)?;
    blocking(move || {
        let db = RunDb::open(&job.folder)?;
        export::ensure_rows(&db.conn, &spec)?;
        export::clipboard(&db.conn, &spec, &job.ctx)
    })
    .await
}

/// EXP-01, EXP-05: asks where to save, then writes the export to a temporary file and renames it
/// into place. The path comes from the save dialog and never from the webview.
#[tauri::command]
pub async fn export_write(app: AppHandle, state: State<'_, AppState>, spec: Spec) -> Result<Saved> {
    let job = job(&state)?;
    blocking(move || {
        let db = RunDb::open(&job.folder)?;
        // Check before asking for a file: an export that can't be written shouldn't open a dialog.
        export::ensure_rows(&db.conn, &spec)?;
        let mut dialog = app
            .dialog()
            .file()
            .set_file_name(export::default_name(&job.ctx.engagement, &spec))
            .add_filter(spec.format.label(), &[spec.format.ext()]);
        if let Some(window) = app.get_webview_window("main") {
            dialog = dialog.set_parent(&window);
        }
        let Some(chosen) = dialog.blocking_save_file() else { return Ok(Saved::Cancelled) };
        let path = chosen.into_path().map_err(|e| AppError::new(ErrorCode::Io, format!("That location can't be used: {e}")))?;
        let records = export::write_atomic(&path, |out| export::write(&db.conn, &spec, &job.ctx, out))?;
        Ok(Saved::Saved { path: path.display().to_string(), records })
    })
    .await
}
