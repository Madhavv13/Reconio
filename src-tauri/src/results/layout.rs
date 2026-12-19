//! Column layouts of the results tables (RES-02): which columns show, in what order and how wide.
//! One layout per view, saved in app.db, so it holds for every engagement. The webview sends a
//! layout; this module checks it against the view's known columns before it is stored, and
//! repairs a stored layout that no longer fits (a column was added or removed in an update).

use super::View;
use crate::engagements::Store;
use crate::error::{AppError, AppResult, ErrorCode};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub const MIN_WIDTH: u32 = 60;
pub const MAX_WIDTH: u32 = 800;

/// The columns of a view in their default order. The first one holds the host or URL: the row's
/// identity, which can't be hidden.
fn known(view: View) -> &'static [&'static str] {
    match view {
        View::Subdomains => &["host", "sources", "resolved", "first", "last", "notes"],
        View::Resolved => &["host", "a", "aaaa", "cname", "records", "first", "notes"],
        View::Live => &["host", "status", "title", "tech", "server", "ip", "length", "time", "notes"],
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ColumnLayout {
    pub id: String,
    pub hidden: bool,
    /// In pixels; None for the column's own default width.
    pub width: Option<u32>,
}

/// Every column of a view, in display order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ViewLayout {
    pub columns: Vec<ColumnLayout>,
}

fn setting_key(view: View) -> String {
    format!("results_layout.{}", view.as_str())
}

fn default_layout(view: View) -> ViewLayout {
    ViewLayout { columns: known(view).iter().map(|id| ColumnLayout { id: (*id).to_string(), hidden: false, width: None }).collect() }
}

/// Checks a layout against the view. Widths are clamped to the allowed range. A known column
/// the layout leaves out is added at the end, shown, so the table never loses a column.
fn check(view: View, layout: ViewLayout) -> AppResult<ViewLayout> {
    let ids = known(view);
    let mut columns: Vec<ColumnLayout> = Vec::with_capacity(ids.len());
    for c in layout.columns {
        if !ids.contains(&c.id.as_str()) {
            return Err(AppError::new(ErrorCode::Invalid, format!("This view has no column called {}.", c.id)));
        }
        if columns.iter().any(|x| x.id == c.id) {
            return Err(AppError::new(ErrorCode::Invalid, format!("The column {} is listed twice.", c.id)));
        }
        if c.hidden && c.id == ids[0] {
            return Err(AppError::new(ErrorCode::Invalid, "The host column can't be hidden."));
        }
        columns.push(ColumnLayout { width: c.width.map(|w| w.clamp(MIN_WIDTH, MAX_WIDTH)), ..c });
    }
    let left_out: Vec<ColumnLayout> =
        ids.iter().filter(|id| !columns.iter().any(|x| x.id == **id)).map(|id| ColumnLayout { id: (*id).to_string(), hidden: false, width: None }).collect();
    columns.extend(left_out);
    Ok(ViewLayout { columns })
}

/// The saved layout of a view, or the default. A stored layout that can't be read, or that
/// no longer fits the view, is replaced by the default rather than reported: it is a preference.
pub fn get(store: &Store, view: View) -> AppResult<ViewLayout> {
    let saved = store.setting(&setting_key(view))?.and_then(|v| serde_json::from_str::<ViewLayout>(&v).ok());
    Ok(saved.and_then(|l| check(view, l).ok()).unwrap_or_else(|| default_layout(view)))
}

/// Saves a view's layout and returns it as stored (widths clamped, missing columns added).
pub fn set(store: &Store, view: View, layout: ViewLayout) -> AppResult<ViewLayout> {
    let layout = check(view, layout)?;
    let json = serde_json::to_string(&layout).map_err(|e| AppError::new(ErrorCode::Invalid, format!("The layout could not be saved: {e}")))?;
    store.set_setting(&setting_key(view), &json)?;
    Ok(layout)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn col(id: &str, hidden: bool, width: Option<u32>) -> ColumnLayout {
        ColumnLayout { id: id.into(), hidden, width }
    }

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(dir.path()).unwrap();
        (dir, s)
    }

    #[test]
    fn no_saved_layout_gives_every_column_in_default_order() {
        let (_d, s) = store();
        let l = get(&s, View::Live).unwrap();
        let ids: Vec<&str> = l.columns.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["host", "status", "title", "tech", "server", "ip", "length", "time", "notes"]);
        assert!(l.columns.iter().all(|c| !c.hidden && c.width.is_none()));
    }

    #[test]
    fn a_layout_is_saved_per_view_and_read_back() {
        let (_d, s) = store();
        let l = ViewLayout {
            columns: vec![
                col("host", false, Some(400)),
                col("first", false, None),
                col("sources", true, Some(120)),
                col("resolved", false, None),
                col("last", true, None),
                col("notes", false, None),
            ],
        };
        assert_eq!(set(&s, View::Subdomains, l.clone()).unwrap(), l);
        assert_eq!(get(&s, View::Subdomains).unwrap(), l);
        assert!(get(&s, View::Resolved).unwrap().columns.iter().all(|c| c.width.is_none()), "another view keeps its own");
    }

    #[test]
    fn widths_are_clamped_and_missing_columns_come_back() {
        let (_d, s) = store();
        let l = set(&s, View::Resolved, ViewLayout { columns: vec![col("cname", false, Some(5)), col("host", false, Some(5000))] }).unwrap();
        let ids: Vec<&str> = l.columns.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["cname", "host", "a", "aaaa", "records", "first", "notes"]);
        assert_eq!((l.columns[0].width, l.columns[1].width), (Some(MIN_WIDTH), Some(MAX_WIDTH)));
        assert!(l.columns[2..].iter().all(|c| !c.hidden && c.width.is_none()));
    }

    #[test]
    fn a_layout_that_does_not_fit_the_view_is_refused() {
        let (_d, s) = store();
        let bad = |view, cols: Vec<ColumnLayout>| set(&s, view, ViewLayout { columns: cols }).unwrap_err();
        // A column of another view, and one that does not exist.
        assert!(matches!(bad(View::Subdomains, vec![col("status", false, None)]).code, ErrorCode::Invalid));
        assert!(matches!(bad(View::Live, vec![col("'; DROP TABLE setting; --", false, None)]).code, ErrorCode::Invalid));
        // A column twice, and the host column hidden.
        assert!(matches!(bad(View::Live, vec![col("status", false, None), col("status", false, None)]).code, ErrorCode::Invalid));
        assert!(bad(View::Live, vec![col("host", true, None)]).message.contains("can't be hidden"));
        // Nothing was stored by the refused calls.
        assert!(get(&s, View::Live).unwrap().columns.iter().all(|c| !c.hidden));
    }

    #[test]
    fn a_stored_layout_that_no_longer_fits_becomes_the_default() {
        let (_d, s) = store();
        // Not JSON, then JSON for a column this version does not have, then a hidden host column.
        for stored in ["{not json", r#"{"columns":[{"id":"gone","hidden":false,"width":null}]}"#, r#"{"columns":[{"id":"host","hidden":true,"width":null}]}"#] {
            s.set_setting("results_layout.live", stored).unwrap();
            assert_eq!(get(&s, View::Live).unwrap(), default_layout(View::Live), "{stored}");
        }
    }
}
