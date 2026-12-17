//! Program commands (ENG-09, ENG-10): the program profile, caps and headers of the open engagement.

use super::{no_engagement, AppState, Result};
use crate::db;
use crate::error::{AppError, ErrorCode};
use crate::program::{self, ProgramIssue, ProgramProfile, ProgramSaved, ProgramView};
use tauri::State;

/// The open engagement's program profile, with the age of its scope-copied date.
#[tauri::command]
pub fn program_get(state: State<'_, AppState>) -> Result<ProgramView> {
    let active = state.active();
    let edb = active.as_ref().ok_or_else(no_engagement)?;
    Ok(program::view(edb.program()?, db::now()))
}

/// Checks a profile without saving it, so New engagement can show every problem before it
/// creates anything. Needs no open engagement.
#[tauri::command]
pub fn program_check(input: ProgramProfile) -> Vec<ProgramIssue> {
    program::checked(&input).err().unwrap_or_default()
}

/// Saves the program profile. Problems come back as `issues`, one per field, and nothing is saved.
#[tauri::command]
pub fn program_set(state: State<'_, AppState>, input: ProgramProfile) -> Result<ProgramSaved> {
    let mut active = state.active();
    let edb = active.as_mut().ok_or_else(no_engagement)?;
    edb.set_program(&input)
}

/// Opens the program page in the system browser. The webview names no address: the URL is read
/// from the engagement and must be http or https, so no other scheme reaches the OS opener.
#[tauri::command]
pub fn program_open_url(state: State<'_, AppState>) -> Result<()> {
    let url = {
        let active = state.active();
        let edb = active.as_ref().ok_or_else(no_engagement)?;
        program::page_url(&edb.program()?)?
    };
    tauri_plugin_opener::open_url(&url, None::<&str>)
        .map_err(|e| AppError::new(ErrorCode::Io, format!("Could not open the browser: {e}")))
}
