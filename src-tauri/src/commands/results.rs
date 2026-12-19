//! Results commands (PRD §9.4, RES). The webview names a view, a sort column and a page; the
//! core builds the SQL.

use super::{AppState, Result};
use crate::pipeline::store::RunDb;
use crate::results::copy::{CopyResult, CopyWhat, Selection};
use crate::results::filter::{self, FilterError};
use crate::error::{AppError, ErrorCode};
use crate::results::layout::ViewLayout;
use crate::results::saved::SavedFilter;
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

/// RES-08: the text of the chosen rows, built from the same filter and rows as `results_query`.
/// "Select all" means every row the filter keeps, loaded or not. `as_of` is the snapshot the
/// table shows, so rows a run added since are left out (RES-10).
#[tauri::command]
pub fn results_copy(state: State<'_, AppState>, view: View, filter: String, what: CopyWhat, selection: Selection, as_of: Option<i64>) -> Result<CopyResult> {
    let (_, folder) = state.active_folder()?;
    results::copy::copy(&RunDb::open(&folder)?.conn, view, &filter, what, &selection, as_of)
}

/// RES-05: the view's saved filters in this engagement.
#[tauri::command]
pub fn saved_filter_list(state: State<'_, AppState>, view: View) -> Result<Vec<SavedFilter>> {
    let (_, folder) = state.active_folder()?;
    results::saved::list(&RunDb::open(&folder)?.conn, view)
}

/// RES-05: saves a filter under a name. It must be valid for the view.
#[tauri::command]
pub fn saved_filter_save(state: State<'_, AppState>, view: View, name: String, query: String) -> Result<SavedFilter> {
    let (_, folder) = state.active_folder()?;
    results::saved::save(&RunDb::open(&folder)?.conn, view, &name, &query)
}

#[tauri::command]
pub fn saved_filter_delete(state: State<'_, AppState>, id: i64) -> Result<()> {
    let (_, folder) = state.active_folder()?;
    results::saved::delete(&RunDb::open(&folder)?.conn, id)
}

/// RES-02: the column layout of a view (the default when none is saved).
#[tauri::command]
pub fn ui_layout_get(state: State<'_, AppState>, view: View) -> Result<ViewLayout> {
    results::layout::get(&state.store(), view)
}

/// RES-02: saves a view's column layout. Returns it as stored.
#[tauri::command]
pub fn ui_layout_set(state: State<'_, AppState>, view: View, layout: ViewLayout) -> Result<ViewLayout> {
    results::layout::set(&state.store(), view, layout)
}
