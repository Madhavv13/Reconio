//! Results commands (PRD §9.4, RES). The webview names a view, a sort column and a page; the
//! core builds the SQL. Every command that reads the database runs on the blocking pool, so a
//! sort over 50,000 rows or a copy of 100,000 lines never freezes the window.

use super::{AppState, Result, with_db, with_store, with_writable_db};
use crate::error::{AppError, ErrorCode};
use crate::results::copy::{CopyResult, CopyWhat, Selection};
use crate::results::filter::{self, FilterError};
use crate::results::layout::ViewLayout;
use crate::results::saved::SavedFilter;
use crate::results::{self, HostDetail, ResultCounts, ResultsPage, ResultsQuery, View};
use tauri::State;

/// RES-01, RES-03: one page of Subdomains, Resolved or Live hosts, sorted in SQL.
#[tauri::command]
pub async fn results_query(state: State<'_, AppState>, query: ResultsQuery) -> Result<ResultsPage> {
    with_db(&state, move |c| results::query(c, &query)).await
}

/// RES-04: checks a filter for a view without running it. None when it is valid; otherwise
/// where the problem is and what was expected, for the filter bar. Pure and small: no database.
#[tauri::command]
pub fn filter_parse(view: View, query: String) -> Option<FilterError> {
    filter::check(view, &query)
}

/// Row counts of the three views, for the sidebar.
#[tauri::command]
pub async fn results_counts(state: State<'_, AppState>) -> Result<ResultCounts> {
    with_db(&state, |c| results::counts(c)).await
}

/// RES-06: everything known about one host, for the inspector.
#[tauri::command]
pub async fn results_host(state: State<'_, AppState>, subdomain_id: i64) -> Result<HostDetail> {
    with_db(&state, move |c| results::host(c, subdomain_id)).await
}

/// RES-08: opens a probed URL in the system browser. The webview names the row; the URL is read
/// from the database and must be http or https, so no other scheme reaches the OS opener.
#[tauri::command]
pub async fn results_open_url(state: State<'_, AppState>, http_id: i64) -> Result<()> {
    let url = with_db(&state, move |c| results::service_url(c, http_id)).await?;
    tauri_plugin_opener::open_url(&url, None::<&str>).map_err(|e| AppError::new(ErrorCode::Io, format!("Could not open the browser: {e}")))
}

/// RES-08: the text of the chosen rows, built from the same filter and rows as `results_query`.
/// "Select all" means every row the filter keeps, loaded or not. `as_of` is the snapshot the
/// table shows, so rows a run added since are left out (RES-10).
#[tauri::command]
pub async fn results_copy(
    state: State<'_, AppState>,
    view: View,
    filter: String,
    what: CopyWhat,
    selection: Selection,
    as_of: Option<i64>,
) -> Result<CopyResult> {
    with_db(&state, move |c| results::copy::copy(c, view, &filter, what, &selection, as_of)).await
}

/// RES-05: the view's saved filters in this engagement.
#[tauri::command]
pub async fn saved_filter_list(state: State<'_, AppState>, view: View) -> Result<Vec<SavedFilter>> {
    with_db(&state, move |c| results::saved::list(c, view)).await
}

/// RES-05: saves a filter under a name. It must be valid for the view.
#[tauri::command]
pub async fn saved_filter_save(state: State<'_, AppState>, view: View, name: String, query: String) -> Result<SavedFilter> {
    with_writable_db(&state, move |c| results::saved::save(c, view, &name, &query)).await
}

#[tauri::command]
pub async fn saved_filter_delete(state: State<'_, AppState>, id: i64) -> Result<()> {
    with_writable_db(&state, move |c| results::saved::delete(c, id)).await
}

/// RES-02: the column layout of a view (the default when none is saved).
#[tauri::command]
pub async fn ui_layout_get(state: State<'_, AppState>, view: View) -> Result<ViewLayout> {
    with_store(&state, move |s| results::layout::get(s, view)).await
}

/// RES-02: saves a view's column layout. Returns it as stored.
#[tauri::command]
pub async fn ui_layout_set(state: State<'_, AppState>, view: View, layout: ViewLayout) -> Result<ViewLayout> {
    with_store(&state, move |s| results::layout::set(s, view, layout)).await
}
