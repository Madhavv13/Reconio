//! Saved filters (RES-05): named §13 filters, kept per engagement and per view in the engagement
//! database. A filter is saved only if it compiles for its view, so applying one never fails.

use super::{filter, View};
use crate::error::{AppError, AppResult, ErrorCode};
use rusqlite::{params, Connection};
use serde::Serialize;
use ts_rs::TS;

/// The longest name, in characters.
pub const NAME_MAX: usize = 80;
/// The most saved filters one view may hold.
pub const MAX_PER_VIEW: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
pub struct SavedFilter {
    #[ts(type = "number")]
    pub id: i64,
    pub name: String,
    pub query: String,
}

/// The view's saved filters, by name.
pub fn list(c: &Connection, view: View) -> AppResult<Vec<SavedFilter>> {
    let mut st = c.prepare("SELECT id, name, query FROM saved_filter WHERE view = ?1 ORDER BY name COLLATE NOCASE, id")?;
    let rows = st
        .query_map([view.as_str()], |r| Ok(SavedFilter { id: r.get(0)?, name: r.get(1)?, query: r.get(2)? }))?
        .collect::<Result<_, _>>()?;
    Ok(rows)
}

/// Saves a filter under a name. The name is unique in the view, ignoring case.
pub fn save(c: &Connection, view: View, name: &str, query: &str) -> AppResult<SavedFilter> {
    let name = name.trim();
    let query = query.trim();
    if name.is_empty() {
        return Err(AppError::new(ErrorCode::Invalid, "Enter a name for the filter."));
    }
    if name.chars().count() > NAME_MAX {
        return Err(AppError::new(ErrorCode::Invalid, format!("Use at most {NAME_MAX} characters for the name.")));
    }
    if name.chars().any(char::is_control) {
        return Err(AppError::new(ErrorCode::Invalid, "The name can't contain line breaks or other control characters."));
    }
    if query.is_empty() {
        return Err(AppError::new(ErrorCode::Invalid, "Type a filter first. An empty filter has nothing to save."));
    }
    if let Some(e) = filter::check(view, query) {
        return Err(AppError::new(ErrorCode::Invalid, format!("The filter has an error: {}", e.message)));
    }
    let taken: i64 = c.query_row("SELECT COUNT(*) FROM saved_filter WHERE view = ?1 AND name = ?2 COLLATE NOCASE", params![view.as_str(), name], |r| r.get(0))?;
    if taken > 0 {
        return Err(AppError::new(ErrorCode::NameTaken, format!("A saved filter called {name} already exists. Choose another name.")));
    }
    let held: i64 = c.query_row("SELECT COUNT(*) FROM saved_filter WHERE view = ?1", [view.as_str()], |r| r.get(0))?;
    if held as usize >= MAX_PER_VIEW {
        return Err(AppError::new(ErrorCode::Invalid, format!("A view can keep {MAX_PER_VIEW} saved filters. Delete one first.")));
    }
    c.execute("INSERT INTO saved_filter (view, name, query) VALUES (?1, ?2, ?3)", params![view.as_str(), name, query])?;
    Ok(SavedFilter { id: c.last_insert_rowid(), name: name.to_string(), query: query.to_string() })
}

pub fn delete(c: &Connection, id: i64) -> AppResult<()> {
    if c.execute("DELETE FROM saved_filter WHERE id = ?1", [id])? == 0 {
        return Err(AppError::new(ErrorCode::NotFound, "That saved filter no longer exists."));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::results::tests::db;

    fn names(c: &Connection, view: View) -> Vec<String> {
        list(c, view).unwrap().into_iter().map(|f| f.name).collect()
    }

    #[test]
    fn saved_filters_are_kept_per_view_and_listed_by_name() {
        let (_d, db) = db();
        let c = &db.conn;
        save(c, View::Live, "Servers up", "status:2xx").unwrap();
        save(c, View::Live, "admin panels", "admin status:401,403").unwrap();
        save(c, View::Subdomains, "From GitHub", "source:github").unwrap();
        assert_eq!(names(c, View::Live), ["admin panels", "Servers up"]);
        assert_eq!(names(c, View::Subdomains), ["From GitHub"]);
        assert!(names(c, View::Resolved).is_empty());
        // The same name may be used in another view.
        save(c, View::Resolved, "Servers up", "ip:203.0.113.0/24").unwrap();
        // Name and filter are trimmed.
        let f = save(c, View::Live, "  trimmed  ", "  new:true  ").unwrap();
        assert_eq!((f.name.as_str(), f.query.as_str()), ("trimmed", "new:true"));
        delete(c, f.id).unwrap();
        assert!(matches!(delete(c, f.id).unwrap_err().code, ErrorCode::NotFound));
        assert_eq!(names(c, View::Live).len(), 2);
    }

    #[test]
    fn a_name_is_checked() {
        let (_d, db) = db();
        let c = &db.conn;
        let bad = |name: &str| save(c, View::Live, name, "status:2xx").unwrap_err();
        assert!(matches!(bad("").code, ErrorCode::Invalid));
        assert!(matches!(bad("   ").code, ErrorCode::Invalid));
        assert!(matches!(bad(&"x".repeat(NAME_MAX + 1)).code, ErrorCode::Invalid));
        assert!(matches!(bad("two\nlines").code, ErrorCode::Invalid));
        // Exactly the limit counts characters, not bytes.
        save(c, View::Live, &"é".repeat(NAME_MAX), "status:2xx").unwrap();
        save(c, View::Live, "Up", "status:2xx").unwrap();
        let e = bad("UP");
        assert!(matches!(e.code, ErrorCode::NameTaken), "names differ only in case");
        assert!(e.message.contains("UP"));
    }

    #[test]
    fn a_filter_must_work_in_its_view() {
        let (_d, db) = db();
        let c = &db.conn;
        let bad = |view, q: &str| save(c, view, "name", q).unwrap_err();
        assert!(matches!(bad(View::Live, "").code, ErrorCode::Invalid));
        // A syntax error, and a field that belongs to another view.
        assert!(bad(View::Live, "status:abc").message.contains("status code like 200"));
        assert!(bad(View::Subdomains, "status:200").message.contains("works in Live hosts only"));
        assert!(names(c, View::Live).is_empty() && names(c, View::Subdomains).is_empty());
        // A query that looks like SQL is only text to search for.
        let f = save(c, View::Live, "odd", "title:\"'; DROP TABLE saved_filter; --\"").unwrap();
        assert_eq!(list(c, View::Live).unwrap(), [f]);
    }

    #[test]
    fn a_view_holds_a_limited_number() {
        let (_d, db) = db();
        let c = &db.conn;
        for i in 0..MAX_PER_VIEW {
            save(c, View::Live, &format!("f{i}"), "status:2xx").unwrap();
        }
        let e = save(c, View::Live, "one too many", "status:2xx").unwrap_err();
        assert!(matches!(e.code, ErrorCode::Invalid));
        // The limit is per view, and deleting one makes room.
        save(c, View::Resolved, "elsewhere", "ip:203.0.113.5").unwrap();
        delete(c, list(c, View::Live).unwrap()[0].id).unwrap();
        save(c, View::Live, "one too many", "status:2xx").unwrap();
    }
}
