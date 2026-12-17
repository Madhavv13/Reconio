//! Results commands (PRD §9.4, RES). The webview names a view, a sort column and a page; the
//! core builds the SQL.

use super::{AppState, Result};
use crate::pipeline::store::RunDb;
use crate::results::filter::{self, FilterError};
use crate::error::{AppError, ErrorCode};
use crate::results::{self, HostDetail, ResultCounts, ResultsPage, ResultsQuery, View};
use tauri::State;

/// RES-01, RES-03: one page of Subdomains, Resolved or Live hosts, sorted in SQL.
#[tauri::command]
pub fn results_query(state: State<'_, AppState>, query: ResultsQuery) -> Result<ResultsPage> {
    let (_, folder) = state.active_folder()?;
    results::query(&RunDb::open(&folder)?.conn, &query)
}

/// RES-04: checks a filter for a view without running it. None when it is valid; otherwise
/// where the problem is and what was expected, for the filter bar.
#[tauri::command]
pub fn filter_parse(view: View, query: String) -> Option<FilterError> {
    filter::check(view, &query)
}

/// Row counts of the three views, for the sidebar.
#[tauri::command]
pub fn results_counts(state: State<'_, AppState>) -> Result<ResultCounts> {
    let (_, folder) = state.active_folder()?;
    results::counts(&RunDb::open(&folder)?.conn)
}

/// RES-06: everything known about one host, for the inspector.
#[tauri::command]
pub fn results_host(state: State<'_, AppState>, subdomain_id: i64) -> Result<HostDetail> {
    let (_, folder) = state.active_folder()?;
    results::host(&RunDb::open(&folder)?.conn, subdomain_id)
}

/// RES-08: opens a probed URL in the system browser. The webview names the row; the URL is read
/// from the database and must be http or https, so no other scheme reaches the OS opener.
#[tauri::command]
pub fn results_open_url(state: State<'_, AppState>, http_id: i64) -> Result<()> {
    let (_, folder) = state.active_folder()?;
    let url = results::service_url(&RunDb::open(&folder)?.conn, http_id)?;
    tauri_plugin_opener::open_url(&url, None::<&str>)
        .map_err(|e| AppError::new(ErrorCode::Io, format!("Could not open the browser: {e}")))
}
