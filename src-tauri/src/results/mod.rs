//! Results views (PRD §7.5): Subdomains, Resolved and Live hosts, read from the engagement
//! database. Sorting and paging run here in SQL, never in the UI thread (RES-03).
//!
//! Sort columns are an enum, and each (view, column) pair maps to a fixed SQL expression, so
//! nothing the user sends is ever placed in SQL. Empty values always sort last, and every order
//! ends with a unique key, so paging through a sorted view never skips or repeats a row.
//! Filters (PRD §13) compile to a SQL condition with bound parameters in `filter`.

pub mod copy;
pub mod filter;
pub mod hidden;
pub mod layout;
pub mod saved;
#[cfg(test)]
mod scope_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) mod testutil;

use crate::error::{AppError, AppResult, ErrorCode};
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, params_from_iter};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use ts_rs::TS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum View {
    Subdomains,
    Resolved,
    Live,
}

impl View {
    /// The name the view has in saved filters and saved layouts.
    pub fn as_str(self) -> &'static str {
        match self {
            View::Subdomains => "subdomains",
            View::Resolved => "resolved",
            View::Live => "live",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum SortCol {
    Host,
    Sources,
    Resolved,
    FirstSeen,
    LastSeen,
    A,
    Aaaa,
    Cname,
    Records,
    Url,
    Status,
    Title,
    Tech,
    Server,
    Ip,
    Length,
    Time,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Sort {
    pub col: SortCol,
    pub desc: bool,
}

#[derive(Debug, Clone, Deserialize, TS)]
#[ts(export)]
pub struct ResultsQuery {
    pub view: View,
    /// None: the view's natural order (host, or URL for Live hosts).
    pub sort: Option<Sort>,
    /// A filter in the §13 language; empty for none.
    #[serde(default)]
    pub filter: String,
    pub offset: u32,
    pub limit: u32,
    /// The snapshot to read (RES-10): only rows that existed when it was taken, so pages fetched
    /// later still line up with the first one while a run adds rows. None starts a new snapshot.
    #[serde(default)]
    #[ts(type = "number | null", optional)]
    pub as_of: Option<i64>,
}

/// One discovered name (RES-01, Subdomains).
#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct SubRow {
    #[ts(type = "number")]
    pub id: i64,
    pub host: String,
    pub sources: Vec<String>,
    pub resolved: bool,
    /// Every address is a wildcard answer: hidden from Resolved and Live hosts, never probed.
    pub wildcard: bool,
    /// In scope only once its IPs are known (SCOPE-10).
    pub pending: bool,
    /// The provider when the host points to a third party (SCOPE-11).
    pub third_party: Option<String>,
    #[ts(type = "number")]
    pub first_seen_at: i64,
    #[ts(type = "number")]
    pub last_seen_at: i64,
    /// First seen in the latest completed run (RES-07).
    pub new: bool,
}

/// A name with DNS records (RES-01, Resolved). The records are its latest answers.
#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct ResolvedRow {
    #[ts(type = "number")]
    pub id: i64,
    pub host: String,
    pub a: Vec<String>,
    pub aaaa: Vec<String>,
    pub cname: Vec<String>,
    pub third_party: Option<String>,
    #[ts(type = "number")]
    pub first_seen_at: i64,
    /// First seen in the latest completed run (RES-07).
    pub new: bool,
}

/// One httpx response (RES-01, Live hosts).
#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct LiveRow {
    #[ts(type = "number")]
    pub id: i64,
    #[ts(type = "number")]
    pub subdomain_id: i64,
    pub host: String,
    pub url: String,
    /// None when the probe got no response (see `error`).
    pub status: Option<u16>,
    pub title: Option<String>,
    pub tech: Vec<String>,
    pub server: Option<String>,
    pub ip: Option<String>,
    #[ts(type = "number | null")]
    pub length: Option<i64>,
    #[ts(type = "number | null")]
    pub time_ms: Option<i64>,
    pub error: Option<String>,
    pub cdn: Option<String>,
    pub location: Option<String>,
    pub content_type: Option<String>,
    /// This response was first seen in the latest completed run (RES-07).
    pub new: bool,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(tag = "view", content = "rows", rename_all = "lowercase")]
#[ts(export)]
pub enum Rows {
    Subdomains(Vec<SubRow>),
    Resolved(Vec<ResolvedRow>),
    Live(Vec<LiveRow>),
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct ResultsPage {
    /// Rows the filter keeps in the whole view, not just this page.
    pub total: u32,
    /// Rows in the view without the filter, for "312 of 4,180".
    pub unfiltered: u32,
    /// Rows of this view hidden because a scope change put their host out of scope (SCOPE-07).
    /// They are in no total and in no row; the screen says how many there are.
    pub hidden: u32,
    /// The snapshot these rows and totals belong to. Pass it back as `as_of` to read the next page.
    /// It names its view: another view refuses it.
    #[ts(type = "number")]
    pub snapshot: i64,
    pub rows: Rows,
}

/// Row counts for the sidebar.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
pub struct ResultCounts {
    pub subdomains: u32,
    pub resolved: u32,
    /// Resolved hosts hidden as wildcard answers.
    pub wildcard: u32,
    pub live: u32,
    /// Hosts in Subdomains still waiting for a scope decision (SCOPE-10). They are shown in the
    /// views and never copied or exported.
    pub pending: u32,
    /// Hosts hidden because a scope change put them out of scope (SCOPE-07).
    pub hidden: u32,
}

/// The most rows one page may hold.
pub const MAX_PAGE: u32 = 1000;

// ---------- which rows a view holds ----------
//
// One definition of "visible" serves the views, the counts, copy and export, so they cannot drift
// apart (EXP-01): a host hidden by a scope change (SCOPE-07) is in none of them. A host still
// waiting for a scope decision (SCOPE-10) is shown in the views, with its "Pending scope" tag, so
// the user can decide; it is left out of copy and export (`Audience::Shared`).

/// The condition every view and every count starts from.
macro_rules! shown {
    () => {
        "s.hidden_by_scope = 0"
    };
}

/// What copy and export add: only hosts whose scope is decided.
macro_rules! decided {
    () => {
        "s.scope_state = 'in'"
    };
}

// Each view's rows. A filter adds `AND (...)` after the WHERE.
macro_rules! sub_from {
    () => {
        concat!("FROM subdomain s WHERE ", shown!())
    };
}
const SUB_FROM: &str = sub_from!();
const RES_FROM: &str = concat!("FROM subdomain s WHERE s.resolved = 1 AND s.wildcard = 0 AND ", shown!());
const LIVE_FROM: &str = concat!("FROM http_service h JOIN subdomain s ON s.id = h.subdomain_id WHERE ", shown!());

// The submodules come after the macros above, which they use.
mod host;
mod query;
mod rows;
pub use host::{HostDetail, ThirdPartyInfo, host, service_url};
use query::*;
pub use query::{Source, count_hidden, count_hosts, count_pending, count_rows, counts, query, snapshot, stream, stream_hosts};
use rows::*;

/// Who reads the rows: the screen shows pending hosts, copy and export do not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Audience {
    Screen,
    Shared,
}

/// SQL for a host's latest DNS answers at a snapshot, for `dns_record` aliased `d`: the records of
/// the highest run that saw any of the host's records, counting only records up to the snapshot.
/// It takes the snapshot twice (two `?`). Filters, record lists, copy and the inspector all use
/// this one definition.
pub(crate) const LATEST_ANSWERS: &str =
    "d.id <= ? AND d.last_seen_run = (SELECT MAX(x.last_seen_run) FROM dns_record x WHERE x.subdomain_id = d.subdomain_id AND x.id <= ?)";

/// The record cut of a view: Resolved is cut at its snapshot; the other views read every record.
fn record_cut(view: View, snapshot: i64) -> i64 {
    if view == View::Resolved { snapshot } else { i64::MAX }
}

/// The SQL expression a column sorts by in a view, or None if the view has no such column.
fn sort_expr(view: View, col: SortCol) -> Option<&'static str> {
    use SortCol::*;
    Some(match (view, col) {
        (View::Subdomains | View::Resolved, Host) => "s.host",
        (View::Subdomains, Sources) => "json_array_length(COALESCE(s.sources, '[]'))",
        (View::Subdomains, Resolved) => "s.resolved",
        (View::Subdomains | View::Resolved, FirstSeen) => "s.first_seen_at",
        (View::Subdomains, LastSeen) => "s.last_seen_at",
        (View::Resolved, A) => "(SELECT d.value FROM dns_record d WHERE d.subdomain_id = s.id AND d.type = 'A' ORDER BY d.value LIMIT 1)",
        (View::Resolved, Aaaa) => "(SELECT d.value FROM dns_record d WHERE d.subdomain_id = s.id AND d.type = 'AAAA' ORDER BY d.value LIMIT 1)",
        (View::Resolved, Cname) => "(SELECT d.value FROM dns_record d WHERE d.subdomain_id = s.id AND d.type = 'CNAME' ORDER BY d.value LIMIT 1)",
        (View::Resolved, Records) => "(SELECT COUNT(*) FROM dns_record d WHERE d.subdomain_id = s.id)",
        (View::Live, Host) => "s.host",
        (View::Live, Url) => "h.url",
        (View::Live, Status) => "h.status_code",
        (View::Live, Title) => "h.title COLLATE NOCASE",
        (View::Live, Tech) => "h.tech COLLATE NOCASE",
        (View::Live, Server) => "h.web_server COLLATE NOCASE",
        (View::Live, Ip) => "h.ip",
        (View::Live, Length) => "h.content_length",
        (View::Live, Time) => "h.response_ms",
        _ => return None,
    })
}

/// `ORDER BY` for a view: empty values last, then the unique tiebreak.
fn order_by(view: View, sort: Option<Sort>) -> AppResult<String> {
    let tiebreak = if view == View::Live { "h.url" } else { "s.host" };
    let Some(sort) = sort else { return Ok(format!("ORDER BY {tiebreak}")) };
    let expr = sort_expr(view, sort.col).ok_or_else(|| AppError::new(ErrorCode::Invalid, "That column can't be sorted in this view."))?;
    let dir = if sort.desc { "DESC" } else { "ASC" };
    // The unique column itself: walk its index, in either direction.
    if expr == tiebreak {
        return Ok(format!("ORDER BY {tiebreak} {dir}"));
    }
    let nulls = if never_empty(sort.col) { String::new() } else { format!("({expr}) IS NULL, ") };
    Ok(format!("ORDER BY {nulls}{expr} {dir}, {tiebreak} {dir}"))
}

/// Columns that always have a value, so no empty values sort last and the order needs no NULL test.
fn never_empty(col: SortCol) -> bool {
    use SortCol::*;
    matches!(col, Host | Sources | Resolved | FirstSeen | LastSeen | Records | Url)
}

/// A value that sorts after every real value of the column in the given direction.
fn beyond(col: SortCol, desc: bool) -> &'static str {
    use SortCol::*;
    match (col, desc) {
        (Status | Length | Time, false) => "9223372036854775807",
        (Status | Length | Time, true) => "-9223372036854775808",
        (_, false) => "char(1114111)",
        (_, true) => "''",
    }
}

/// How a page is ordered: for the outer query that reads the rows, and for the inner one that picks them.
struct PageOrder {
    outer: String,
    /// The sort value as an extra column of the inner query, so it is worked out once per row.
    sort_key: Option<String>,
    inner: String,
}

/// `hint`: the filter looks at hosts only, so the rows are found by scanning those and sorting the few
/// that match. Without the unary +, SQLite walks the URL index to skip a sort, and reads every row of
/// a view with 250,000 rows to find a handful (Live hosts).
fn page_order(view: View, sort: Option<Sort>, hint: bool) -> AppResult<PageOrder> {
    let outer = order_by(view, sort)?;
    let tiebreak = if view == View::Live { "h.url" } else { "s.host" };
    let tb = if hint { format!("+{tiebreak}") } else { tiebreak.to_string() };
    let Some(sort) = sort else { return Ok(PageOrder { inner: format!("ORDER BY {tb}"), outer, sort_key: None }) };
    let expr = sort_expr(view, sort.col).ok_or_else(|| AppError::new(ErrorCode::Invalid, "That column can't be sorted in this view."))?;
    let dir = if sort.desc { "DESC" } else { "ASC" };
    if expr == tiebreak {
        return Ok(PageOrder { inner: format!("ORDER BY {tb} {dir}"), outer, sort_key: None });
    }
    // Empty values go last either way by taking a value that sorts after (or before) every real one,
    // so the sorter compares one key, not "is empty" and then the value: half the time on 250,000 rows.
    let key = if never_empty(sort.col) { format!("({expr}) AS k") } else { format!("COALESCE(({expr}), {}) AS k", beyond(sort.col, sort.desc)) };
    Ok(PageOrder { inner: format!("ORDER BY k {dir}, {tb} {dir}"), outer, sort_key: Some(key) })
}

fn json_list(s: Option<String>) -> Vec<String> {
    s.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}
