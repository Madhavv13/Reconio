//! Results commands (PRD §9.4, RES). The webview names a view, a sort column and a page; the
//! core builds the SQL.

use super::{AppState, Result};
use crate::pipeline::store::RunDb;
use crate::results::{self, ResultCounts, ResultsPage, ResultsQuery};
use tauri::State;

/// RES-01, RES-03: one page of Subdomains, Resolved or Live hosts, sorted in SQL.
#[tauri::command]
pub fn results_query(state: State<'_, AppState>, query: ResultsQuery) -> Result<ResultsPage> {
    let (_, folder) = state.active_folder()?;
    results::query(&RunDb::open(&folder)?.conn, &query)
}

/// Row counts of the three views, for the sidebar.
#[tauri::command]
pub fn results_counts(state: State<'_, AppState>) -> Result<ResultCounts> {
    let (_, folder) = state.active_folder()?;
    results::counts(&RunDb::open(&folder)?.conn)
}
