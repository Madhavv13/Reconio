//! Export commands (PRD §9.4, EXP). The webview names a view, its filter, a preset and a format.
//! Rust builds the SQL, opens the save dialog, chooses nothing the webview sends as a path, and
//! writes off the UI thread (EXP-05).

use super::{AppState, Result, blocking};
use crate::error::{AppError, ErrorCode};
use crate::export::{self, Context, Preview, Spec, Text};
use crate::pipeline::store::RunDb;
use rusqlite::InterruptHandle;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use tauri::{AppHandle, Manager, State};
use tauri_plugin_dialog::DialogExt;
use ts_rs::TS;

/// What `export_write` did.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(tag = "outcome", rename_all = "snake_case")]
#[ts(export, rename = "ExportSaved")]
pub enum Saved {
    Saved {
        path: String,
        records: u32,
    },
    /// The user closed the save dialog.
    Cancelled,
}

/// The preview being built. Every option change asks for a new one; a newer request stops the
/// older one's query, and the older one answers `None` (it was superseded), so overlapping
/// previews never pile up on large exports (EXP-03).
#[derive(Default)]
pub struct PreviewSlot {
    latest: AtomicU64,
    running: Mutex<Option<InterruptHandle>>,
}

impl PreviewSlot {
    /// A number for a new request. Higher than every request before it.
    fn next(&self) -> u64 {
        self.latest.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn is_current(&self, ticket: u64) -> bool {
        self.latest.load(Ordering::SeqCst) == ticket
    }

    /// Records the connection a request is about to query on, and interrupts the one before it.
    /// A request that is already out of date interrupts itself.
    fn begin(&self, ticket: u64, handle: InterruptHandle) {
        let mut running = self.running.lock().unwrap_or_else(|p| p.into_inner());
        if !self.is_current(ticket) {
            handle.interrupt();
            return;
        }
        if let Some(older) = running.replace(handle) {
            older.interrupt();
        }
    }
}

/// The open engagement's folder and name.
struct Job {
    folder: PathBuf,
    ctx: Context,
}

fn job(state: &AppState) -> Result<Job> {
    let (id, folder) = state.active_folder()?;
    let engagement = state.store().get(&id)?.name;
    Ok(Job { folder, ctx: Context { engagement, exported_at: crate::db::now() } })
}

/// EXP-03: the first 50 lines of an export and how many lines it has. None when a newer preview
/// was asked for while this one was being built.
#[tauri::command]
pub async fn export_preview(state: State<'_, AppState>, spec: Spec) -> Result<Option<Preview>> {
    let st = state.inner().clone();
    blocking(move || {
        let job = job(&st)?;
        let ticket = st.preview.next();
        let db = RunDb::open(&job.folder)?;
        st.preview.begin(ticket, db.conn.get_interrupt_handle());
        let result = export::preview(&db.conn, &spec, &job.ctx);
        // An interrupted query is an error of its own making: it means "superseded", not a failure.
        match result {
            Ok(p) if st.preview.is_current(ticket) => Ok(Some(p)),
            Err(e) if st.preview.is_current(ticket) => Err(e),
            _ => Ok(None),
        }
    })
    .await
}

/// EXP-06: an export as text for the clipboard. Refused above 50,000 lines. The spec carries the
/// snapshot the preview showed, so the text holds the rows the user saw.
#[tauri::command]
pub async fn export_clipboard(state: State<'_, AppState>, spec: Spec) -> Result<Text> {
    let st = state.inner().clone();
    blocking(move || {
        let job = job(&st)?;
        let db = RunDb::open(&job.folder)?;
        let spec = spec.pinned(&db.conn)?;
        export::ensure_rows(&db.conn, &spec)?;
        export::clipboard(&db.conn, &spec, &job.ctx)
    })
    .await
}

/// EXP-01, EXP-05: asks where to save, then writes the export to a temporary file and renames it
/// into place. The path comes from the save dialog and never from the webview. The snapshot is
/// fixed before the dialog opens, so the file holds the rows that were counted.
#[tauri::command]
pub async fn export_write(app: AppHandle, state: State<'_, AppState>, spec: Spec) -> Result<Saved> {
    let st = state.inner().clone();
    blocking(move || {
        let job = job(&st)?;
        let db = RunDb::open(&job.folder)?;
        let spec = spec.pinned(&db.conn)?;
        // Check before asking for a file: an export that can't be written shouldn't open a dialog.
        export::ensure_rows(&db.conn, &spec)?;
        let mut dialog =
            app.dialog().file().set_file_name(export::default_name(&job.ctx.engagement, &spec)).add_filter(spec.format.label(), &[spec.format.ext()]);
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

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::{Connection, ErrorCode as Sqlite};
    use std::sync::mpsc;
    use std::time::Duration;

    /// EXP-03: choices change faster than a large export can be counted. A newer preview request
    /// stops the older request's query instead of letting it run to the end.
    #[test]
    fn a_newer_preview_stops_the_older_one_s_query() {
        let slot = PreviewSlot::default();
        let old = Connection::open_in_memory().unwrap();
        let first = slot.next();
        slot.begin(first, old.get_interrupt_handle());
        let (started, wait) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            started.send(()).unwrap();
            // Far longer than the test would ever wait: only an interrupt ends it.
            old.query_row("WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 4000000000) SELECT count(*) FROM c", [], |r| {
                r.get::<_, i64>(0)
            })
        });
        wait.recv().unwrap();
        std::thread::sleep(Duration::from_millis(150));
        let second = slot.next();
        assert!(!slot.is_current(first) && slot.is_current(second));
        let new = Connection::open_in_memory().unwrap();
        slot.begin(second, new.get_interrupt_handle());
        let end = worker.join().unwrap().unwrap_err();
        assert_eq!(end.sqlite_error_code(), Some(Sqlite::OperationInterrupted), "{end}");
    }

    /// A request that is already out of date when it gets its connection stops itself.
    #[test]
    fn an_out_of_date_request_stops_itself() {
        let slot = PreviewSlot::default();
        let first = slot.next();
        let _second = slot.next();
        let late = Connection::open_in_memory().unwrap();
        slot.begin(first, late.get_interrupt_handle());
        // The handle was used at once, and the slot does not keep it: the current request's own
        // connection is not touched.
        assert!(slot.running.lock().unwrap().is_none());
    }
}
