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

// ---------- snapshots (RES-10) ----------
//
// A snapshot is the highest id the view's driving table had when it was taken; ids only grow (schema
// v4 uses AUTOINCREMENT, so a deleted row's id is never handed out again). The token the webview
// holds carries its view, so a token from one view is refused by another. Rows updated in place
// (a new status code, a record seen again in a later run) keep their id, so a sort by a column
// that a run changes can still move such a row between pages of one snapshot; rows added after
// the snapshot never appear in it.

/// Ids are below 2^48; the view's tag sits above them. The token stays below 2^53, so it is exact
/// as a JavaScript number.
const TAG_SHIFT: u32 = 48;

fn view_tag(view: View) -> i64 {
    match view {
        View::Subdomains => 1,
        View::Resolved => 2,
        View::Live => 3,
    }
}

/// The token for a view's highest id.
fn token(view: View, id: i64) -> i64 {
    (view_tag(view) << TAG_SHIFT) | id.clamp(0, (1 << TAG_SHIFT) - 1)
}

/// The id inside a token, or an error if the token belongs to another view or is not a token.
fn untoken(view: View, token: i64) -> AppResult<i64> {
    if token <= 0 || token >> TAG_SHIFT != view_tag(view) {
        return Err(AppError::new(ErrorCode::Invalid, "These rows belong to a different view. Reload the view to read them."));
    }
    Ok(token & ((1 << TAG_SHIFT) - 1))
}

/// The condition that keeps a view to the rows that existed at a snapshot, with one `?` for the
/// snapshot id. A host joins Resolved when it is resolved, so Resolved is cut by its DNS records.
fn snapshot_sql(view: View) -> &'static str {
    match view {
        View::Subdomains => "s.id <= ?",
        View::Resolved => "EXISTS (SELECT 1 FROM dns_record k WHERE k.subdomain_id = s.id AND k.id <= ?)",
        View::Live => "h.id <= ?",
    }
}

/// The newest snapshot id of a view: the highest id its rows have now.
fn newest(c: &Connection, view: View) -> AppResult<i64> {
    let table = match view {
        View::Subdomains => "subdomain",
        View::Resolved => "dns_record",
        View::Live => "http_service",
    };
    Ok(c.query_row(&format!("SELECT COALESCE(MAX(id), 0) FROM {table}"), [], |r| r.get(0))?)
}

/// The snapshot token to read a view at: the one given (checked against the view), or the newest.
pub fn snapshot(c: &Connection, view: View, as_of: Option<i64>) -> AppResult<i64> {
    match as_of {
        Some(t) => untoken(view, t).map(|id| token(view, id)),
        None => Ok(token(view, newest(c, view)?)),
    }
}

// ---------- scoped rows ----------

/// A view's rows at a snapshot, narrowed by a filter: the FROM clause (with its WHERE) and the
/// parameters in order. Paging, copying and exporting all start from this, so they see the same rows.
struct Scoped {
    from: String,
    params: Vec<Value>,
    /// The same rows without the filter, and its one parameter.
    base: String,
    /// The snapshot token.
    snapshot: i64,
    /// The snapshot id inside the token.
    id: i64,
    /// The filter keeps some condition (an empty or blank filter keeps every row).
    filtered: bool,
    /// The filter looks at hosts only (no Live column), so Live pages can scan hosts first.
    hosts_only: bool,
}

fn scoped(c: &Connection, view: View, filter_text: &str, as_of: Option<i64>, audience: Audience) -> AppResult<Scoped> {
    let token = snapshot(c, view, as_of)?;
    let id = untoken(view, token)?;
    let f = filter::compile(view, filter_text, record_cut(view, id))
        .map_err(|e| AppError::new(ErrorCode::Invalid, format!("The filter has an error: {}", e.message)))?;
    // Every query is cut at the snapshot, even the one that takes it: rows a run adds between
    // this read and the next page must not shift the pages after it (RES-10).
    let cut = snapshot_sql(view);
    let who = if audience == Audience::Shared { concat!(" AND ", decided!()) } else { "" };
    // The unfiltered rows of a screen count without the Live join (see `view_count_from`); a copy or
    // an export reads them with it, for the scope state it needs.
    let base = if audience == Audience::Screen { format!("{} AND {cut}", view_count_from(view)) } else { format!("{}{who} AND {cut}", from_of(view)) };
    if f.is_empty() {
        let from = format!("{}{who} AND {cut}", from_of(view));
        return Ok(Scoped { from, params: vec![Value::Integer(id)], base, snapshot: token, id, filtered: false, hosts_only: false });
    }
    let hosts_only = !f.sql.contains("h.");
    filter::register(c)?;
    // The cut goes after the filter: Resolved's cut looks at the host's DNS records, and SQLite
    // tests the terms in the order written, so it should run only on the rows the filter keeps.
    let mut params = f.params;
    params.push(Value::Integer(id));
    Ok(Scoped { from: format!("{}{who} AND {} AND {cut}", from_of(view), f.sql), params, base, snapshot: token, id, filtered: true, hosts_only })
}

/// Which rows a read covers: a view at a snapshot, narrowed by a filter, for an audience, with fixed
/// extra conditions (`extra` is `'static`, so no user text can reach the SQL through it).
#[derive(Debug, Clone, Copy)]
pub struct Source<'a> {
    pub view: View,
    pub filter: &'a str,
    /// A snapshot token from `snapshot`; None reads the newest rows.
    pub as_of: Option<i64>,
    pub audience: Audience,
    pub extra: &'a [&'static str],
}

fn scoped_source(c: &Connection, src: &Source) -> AppResult<Scoped> {
    let mut s = scoped(c, src.view, src.filter, src.as_of, src.audience)?;
    s.from = restricted(std::mem::take(&mut s.from), src.extra);
    Ok(s)
}

fn count(c: &Connection, from: &str, params: &[Value]) -> AppResult<u32> {
    let n: i64 = c.query_row(&format!("SELECT COUNT(*) {from}"), params_from_iter(params.iter()), |r| r.get(0))?;
    Ok(n.max(0) as u32)
}

fn count_distinct_hosts(c: &Connection, from: &str, params: &[Value]) -> AppResult<u32> {
    let n: i64 = c.query_row(&format!("SELECT COUNT(DISTINCT s.host) {from}"), params_from_iter(params.iter()), |r| r.get(0))?;
    Ok(n.max(0) as u32)
}

/// The filter's parameters, then LIMIT and OFFSET.
fn page_params(filter: &[Value], limit: u32, offset: u32) -> Vec<Value> {
    let mut p = filter.to_vec();
    p.push(Value::Integer(limit.into()));
    p.push(Value::Integer(offset.into()));
    p
}

/// One page of a view, with the view's totals (RES-01, RES-03, RES-04).
pub fn query(c: &Connection, q: &ResultsQuery) -> AppResult<ResultsPage> {
    let limit = q.limit.clamp(1, MAX_PAGE);
    let s = scoped(c, q.view, &q.filter, q.as_of, Audience::Screen)?;
    let order = page_order(q.view, q.sort, q.view == View::Live && s.hosts_only)?;
    let p = page_params(&s.params, limit, q.offset);
    let cut = record_cut(q.view, s.id);
    let rows = match q.view {
        View::Subdomains => Rows::Subdomains(subdomains(c, &s.from, &order, &p)?),
        View::Resolved => Rows::Resolved(resolved(c, &s.from, &order, &p, cut)?),
        View::Live => Rows::Live(live(c, &s.from, &order, &p)?),
    };
    // The view's own count needs no join: every http_service row belongs to a subdomain (a foreign
    // key), so Live hosts are counted from their table alone. It is a scan of one index, where
    // counting through the join costs a lookup per row. Without a filter it is also the page's total.
    let unfiltered = count(c, &s.base, &[Value::Integer(s.id)])?;
    let total = if s.filtered { count(c, &s.from, &s.params)? } else { unfiltered };
    Ok(ResultsPage { total, unfiltered, hidden: count_hidden(c, q.view)?, snapshot: s.snapshot, rows })
}

/// How many rows of a view the filter and the extra conditions keep (see `stream`).
pub fn count_rows(c: &Connection, src: &Source) -> AppResult<u32> {
    let s = scoped_source(c, src)?;
    count(c, &s.from, &s.params)
}

/// How many different hosts those rows hold (a Live host with three URLs counts once).
pub fn count_hosts(c: &Connection, src: &Source) -> AppResult<u32> {
    let s = scoped_source(c, src)?;
    count_distinct_hosts(c, &s.from, &s.params)
}

/// How many hosts in the same rows are still waiting for a scope decision. They are in the view
/// and not in a copy or an export, which is why the export screen names them (EXP-01).
pub fn count_pending(c: &Connection, src: &Source) -> AppResult<u32> {
    let s = scoped_source(c, &Source { audience: Audience::Screen, ..*src })?;
    count_distinct_hosts(c, &format!("{} AND s.scope_state = 'pending'", s.from), &s.params)
}

/// How many rows of a view are hidden because a scope change put them out of scope (SCOPE-07).
pub fn count_hidden(c: &Connection, view: View) -> AppResult<u32> {
    let from = match view {
        View::Subdomains => "FROM subdomain s WHERE s.hidden_by_scope = 1",
        View::Resolved => "FROM subdomain s WHERE s.resolved = 1 AND s.wildcard = 0 AND s.hidden_by_scope = 1",
        View::Live => "FROM http_service h JOIN subdomain s ON s.id = h.subdomain_id WHERE s.hidden_by_scope = 1",
    };
    count(c, from, &[])
}

/// How many rows `stream` hands over at a time.
const CHUNK: usize = 1000;

/// `from` with each fixed condition added. The conditions are `'static`, so no user text can
/// reach the SQL through them.
fn restricted(from: String, extra: &[&'static str]) -> String {
    extra.iter().fold(from, |f, e| format!("{f} AND ({e})"))
}

/// `LIMIT ?` takes a negative number for "no limit".
fn limit_value(limit: Option<u32>) -> Value {
    Value::Integer(limit.map_or(-1, i64::from))
}

/// Every row of a view that the filter and the extra SQL conditions keep, in the view's natural
/// order, handed over in chunks of up to 1,000 rows so a large view never sits in memory whole.
/// These are the rows `query` pages through, so an export holds what the view shows (EXP-01).
/// `limit` stops after that many rows.
pub fn stream(c: &Connection, src: &Source, limit: Option<u32>, mut each: impl FnMut(Rows) -> AppResult<()>) -> AppResult<()> {
    let s = scoped_source(c, src)?;
    let view = src.view;
    let cut = record_cut(view, s.id);
    let (from, mut params) = (s.from, s.params);
    params.push(limit_value(limit));
    let order = order_by(view, None)?;
    match view {
        View::Subdomains => each_chunk(c, &format!("SELECT {} {from} {order} LIMIT ?", sub_cols()), &params, sub_row, |v| each(Rows::Subdomains(v))),
        View::Resolved => each_chunk(c, &format!("SELECT {} {from} {order} LIMIT ?", res_cols()), &params, resolved_row, |mut v| {
            fill_records(c, &mut v, cut)?;
            each(Rows::Resolved(v))
        }),
        View::Live => each_chunk(c, &format!("SELECT {} {from} {order} LIMIT ?", live_cols()), &params, live_row, |v| each(Rows::Live(v))),
    }
}

/// The distinct host names of those rows, sorted, in chunks (a host list). A Live host with three
/// URLs is listed once, and the database does the sorting and de-duplication.
pub fn stream_hosts(c: &Connection, src: &Source, limit: Option<u32>, mut each: impl FnMut(Vec<String>) -> AppResult<()>) -> AppResult<()> {
    let s = scoped_source(c, src)?;
    let (from, mut params) = (s.from, s.params);
    params.push(limit_value(limit));
    each_chunk(c, &format!("SELECT DISTINCT s.host {from} ORDER BY s.host LIMIT ?"), &params, |r| r.get::<_, String>(0), &mut each)
}

/// Runs a query and passes its rows on in chunks.
fn each_chunk<T>(
    c: &Connection,
    sql: &str,
    params: &[Value],
    map: fn(&rusqlite::Row) -> rusqlite::Result<T>,
    mut flush: impl FnMut(Vec<T>) -> AppResult<()>,
) -> AppResult<()> {
    let mut st = c.prepare(sql)?;
    let mut rows = st.query(params_from_iter(params.iter()))?;
    let mut chunk = Vec::with_capacity(CHUNK);
    while let Some(r) = rows.next()? {
        chunk.push(map(r)?);
        if chunk.len() == CHUNK {
            flush(std::mem::replace(&mut chunk, Vec::with_capacity(CHUNK)))?;
        }
    }
    if chunk.is_empty() { Ok(()) } else { flush(chunk) }
}

/// A FROM clause that counts a whole view without a join. Live leaves out the services of hidden hosts
/// with an uncorrelated list (the hidden hosts are few, and `ix_sub_hidden` holds just them), so the
/// count is still one pass over `http_service`.
fn view_count_from(view: View) -> &'static str {
    match view {
        View::Live => "FROM http_service h WHERE h.subdomain_id NOT IN (SELECT id FROM subdomain WHERE hidden_by_scope = 1)",
        _ => from_of(view),
    }
}

fn from_of(view: View) -> &'static str {
    match view {
        View::Subdomains => SUB_FROM,
        View::Resolved => RES_FROM,
        View::Live => LIVE_FROM,
    }
}

/// The columns `sub_row` reads, in order, ending with the New flag (RES-07).
fn sub_cols() -> String {
    format!(
        "s.id, s.host, s.sources, s.resolved, s.wildcard, s.scope_state = 'pending', s.third_party, s.first_seen_at, s.last_seen_at, {}",
        filter::is_new("s")
    )
}

fn sub_row(r: &rusqlite::Row) -> rusqlite::Result<SubRow> {
    Ok(SubRow {
        id: r.get(0)?,
        host: r.get(1)?,
        sources: json_list(r.get(2)?),
        resolved: r.get(3)?,
        wildcard: r.get(4)?,
        pending: r.get(5)?,
        third_party: r.get(6)?,
        first_seen_at: r.get(7)?,
        last_seen_at: r.get(8)?,
        new: r.get(9)?,
    })
}

/// The SQL for one page, in two steps: the inner query sorts and pages bare row ids (so the sorter
/// carries a key and an id, not a whole row, and the sort value is worked out once per row), and the
/// outer one reads the columns of just those rows. On a deep page of a sorted 50,000-row view this is
/// several times faster than sorting whole rows. `from` is the view with its filter; the outer query
/// uses the view alone, so only the inner one has parameters (the filter's, then LIMIT and OFFSET).
fn page_sql(cols: &str, view: View, from: &str, order: &PageOrder) -> String {
    let (base, key) = match view {
        View::Subdomains => (SUB_FROM, "s.id"),
        View::Resolved => (RES_FROM, "s.id"),
        View::Live => (LIVE_FROM, "h.id"),
    };
    let extra = order.sort_key.as_ref().map(|k| format!(", {k}")).unwrap_or_default();
    format!("SELECT {cols} {base} AND {key} IN (SELECT id FROM (SELECT {key} AS id{extra} {from} {} LIMIT ? OFFSET ?)) {}", order.inner, order.outer)
}

fn subdomains(c: &Connection, from: &str, order: &PageOrder, p: &[Value]) -> AppResult<Vec<SubRow>> {
    let mut st = c.prepare(&page_sql(&sub_cols(), View::Subdomains, from, order))?;
    let rows = st.query_map(params_from_iter(p.iter()), sub_row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// The columns `resolved_row` reads, in order, ending with the New flag (RES-07).
fn res_cols() -> String {
    format!("s.id, s.host, s.third_party, s.first_seen_at, {}", filter::is_new("s"))
}

/// A Resolved row without its records; `fill_records` adds them.
fn resolved_row(r: &rusqlite::Row) -> rusqlite::Result<ResolvedRow> {
    Ok(ResolvedRow { id: r.get(0)?, host: r.get(1)?, a: vec![], aaaa: vec![], cname: vec![], third_party: r.get(2)?, first_seen_at: r.get(3)?, new: r.get(4)? })
}

fn resolved(c: &Connection, from: &str, order: &PageOrder, p: &[Value], cut: i64) -> AppResult<Vec<ResolvedRow>> {
    let mut st = c.prepare(&page_sql(&res_cols(), View::Resolved, from, order))?;
    let mut rows: Vec<ResolvedRow> = st.query_map(params_from_iter(p.iter()), resolved_row)?.collect::<Result<_, _>>()?;
    fill_records(c, &mut rows, cut)?;
    Ok(rows)
}

/// Adds the DNS records to a batch of rows in one query. A host keeps the records of earlier
/// runs, so only its latest answers (the highest run that saw any of its records) are shown, among
/// the records up to `cut`, the snapshot's record id.
fn fill_records(c: &Connection, rows: &mut [ResolvedRow], cut: i64) -> AppResult<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
    let marks = vec!["?"; ids.len()].join(",");
    let mut st = c.prepare(&format!(
        "SELECT d.subdomain_id, d.type, d.value FROM dns_record d
         WHERE {LATEST_ANSWERS} AND d.subdomain_id IN ({marks})
         ORDER BY d.subdomain_id, d.type, d.id"
    ))?;
    let at: HashMap<i64, usize> = rows.iter().enumerate().map(|(i, r)| (r.id, i)).collect();
    let params: Vec<i64> = [cut, cut].into_iter().chain(ids.iter().copied()).collect();
    let recs = st.query_map(params_from_iter(params.iter()), |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?;
    for rec in recs {
        let (id, kind, value) = rec?;
        let Some(&i) = at.get(&id) else { continue };
        match kind.as_str() {
            "A" => rows[i].a.push(value),
            "AAAA" => rows[i].aaaa.push(value),
            "CNAME" => rows[i].cname.push(value),
            _ => {}
        }
    }
    Ok(())
}

/// The columns `live_row` reads, in order.
fn live_cols() -> String {
    format!(
        "h.id, s.id, s.host, h.url, h.status_code, h.title, h.tech, h.web_server, h.ip,
         h.content_length, h.response_ms, h.error, h.cdn, h.location, h.content_type, {}",
        filter::is_new("h")
    )
}

fn live_row(r: &rusqlite::Row) -> rusqlite::Result<LiveRow> {
    Ok(LiveRow {
        id: r.get(0)?,
        subdomain_id: r.get(1)?,
        host: r.get(2)?,
        url: r.get(3)?,
        // httpx reports 0 for a probe with no response; that is "no status", not a code.
        status: r.get::<_, Option<i64>>(4)?.filter(|&s| s > 0).map(|s| s as u16),
        title: r.get(5)?,
        tech: json_list(r.get(6)?),
        server: r.get(7)?,
        ip: r.get(8)?,
        length: r.get(9)?,
        time_ms: r.get(10)?,
        error: r.get(11)?,
        cdn: r.get(12)?,
        location: r.get(13)?,
        content_type: r.get(14)?,
        new: r.get(15)?,
    })
}

fn live(c: &Connection, from: &str, order: &PageOrder, p: &[Value]) -> AppResult<Vec<LiveRow>> {
    let mut st = c.prepare(&page_sql(&live_cols(), View::Live, from, order))?;
    let rows = st.query_map(params_from_iter(p.iter()), live_row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// A third-party host's flag and decision (SCOPE-11).
#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct ThirdPartyInfo {
    /// The provider, or `unknown`.
    pub provider: String,
    /// The CNAME target that caused the flag.
    pub target: Option<String>,
    /// `held`, `probe` or `skip`.
    pub decision: String,
    /// host, provider, policy, remembered_host or remembered_provider.
    pub how: Option<String>,
    pub decided_by: Option<String>,
    #[ts(type = "number | null")]
    pub decided_at: Option<i64>,
}

/// Everything known about one host, for the inspector (RES-06).
#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct HostDetail {
    #[ts(type = "number")]
    pub id: i64,
    pub host: String,
    pub sources: Vec<String>,
    pub resolved: bool,
    pub wildcard: bool,
    pub pending: bool,
    /// First seen in the latest completed run (RES-07).
    pub new: bool,
    /// The latest DNS answers. CNAMEs are in chain order.
    pub a: Vec<String>,
    pub aaaa: Vec<String>,
    pub cname: Vec<String>,
    /// Every probed URL of the host, all ports.
    pub http: Vec<LiveRow>,
    pub third_party: Option<ThirdPartyInfo>,
    #[ts(type = "number")]
    pub first_seen_at: i64,
    #[ts(type = "number")]
    pub last_seen_at: i64,
    #[ts(type = "number")]
    pub first_seen_run: i64,
    #[ts(type = "number")]
    pub last_seen_run: i64,
}

/// One host's details for the inspector (RES-06).
pub fn host(c: &Connection, id: i64) -> AppResult<HostDetail> {
    type Raw = (
        String,
        Option<String>,
        bool,
        bool,
        bool,
        bool,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<i64>,
        i64,
        i64,
        i64,
        i64,
    );
    let raw: Option<Raw> = c
        .query_row(
            &format!(
                "SELECT s.host, s.sources, s.resolved, s.wildcard, s.scope_state = 'pending',
                        {},
                        s.third_party, s.third_party_target, s.probe_decision, s.decided_how, s.decided_by, s.decided_at,
                        s.first_seen_at, s.last_seen_at, s.first_seen_run, s.last_seen_run
                 FROM subdomain s WHERE s.id = ?1 AND s.hidden_by_scope = 0",
                filter::is_new("s")
            ),
            [id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                    r.get(9)?,
                    r.get(10)?,
                    r.get(11)?,
                    r.get(12)?,
                    r.get(13)?,
                    r.get(14)?,
                    r.get(15)?,
                ))
            },
        )
        .optional()?;
    let Some((host, sources, resolved, wildcard, pending, new, tp, target, decision, how, by, at, first_at, last_at, first_run, last_run)) = raw else {
        return Err(AppError::new(ErrorCode::NotFound, "This host is no longer in the engagement. It may have been removed by a scope change."));
    };
    let mut d = HostDetail {
        id,
        host,
        sources: json_list(sources),
        resolved,
        wildcard,
        pending,
        new,
        a: vec![],
        aaaa: vec![],
        cname: vec![],
        http: vec![],
        third_party: tp.map(|provider| ThirdPartyInfo {
            provider,
            target,
            decision: decision.unwrap_or_else(|| "held".into()),
            how,
            decided_by: by,
            decided_at: at,
        }),
        first_seen_at: first_at,
        last_seen_at: last_at,
        first_seen_run: first_run,
        last_seen_run: last_run,
    };
    // The latest answers only, as in Resolved; record order keeps the CNAME chain in order.
    let mut st = c.prepare(&format!("SELECT d.type, d.value FROM dns_record d WHERE {LATEST_ANSWERS} AND d.subdomain_id = ?3 ORDER BY d.id"))?;
    for rec in st.query_map(rusqlite::params![i64::MAX, i64::MAX, id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (kind, value) = rec?;
        match kind.as_str() {
            "A" => d.a.push(value),
            "AAAA" => d.aaaa.push(value),
            "CNAME" => d.cname.push(value),
            _ => {}
        }
    }
    let mut st = c.prepare(&format!("SELECT {} {LIVE_FROM} AND s.id = ?1 ORDER BY h.url", live_cols()))?;
    d.http = st.query_map([id], live_row)?.collect::<Result<_, _>>()?;
    Ok(d)
}

/// The URL of one probed service, for "Open in browser". Only http and https are returned, so
/// nothing else stored in a row can reach the system opener.
pub fn service_url(c: &Connection, http_id: i64) -> AppResult<String> {
    let url: Option<String> = c.query_row("SELECT url FROM http_service WHERE id = ?1", [http_id], |r| r.get(0)).optional()?;
    let url = url.ok_or_else(|| AppError::new(ErrorCode::NotFound, "This URL is no longer in the engagement."))?;
    if !crate::net::is_http_url(&url) {
        return Err(AppError::new(ErrorCode::Invalid, "Only http and https URLs can be opened in the browser."));
    }
    Ok(url)
}

/// Row counts for the sidebar.
pub fn counts(c: &Connection) -> AppResult<ResultCounts> {
    Ok(ResultCounts {
        subdomains: count(c, SUB_FROM, &[])?,
        resolved: count(c, RES_FROM, &[])?,
        wildcard: count(c, concat!("FROM subdomain s WHERE s.resolved = 1 AND s.wildcard = 1 AND ", shown!()), &[])?,
        live: count(c, view_count_from(View::Live), &[])?,
        pending: count(c, concat!(sub_from!(), " AND s.scope_state = 'pending'"), &[])?,
        hidden: count_hidden(c, View::Subdomains)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::RunState;
    use crate::pipeline::store::RunDb;
    use crate::results::testutil::*;

    fn src<'a>(view: View, filter: &'a str, extra: &'a [&'static str]) -> Source<'a> {
        Source { view, filter, as_of: None, audience: Audience::Shared, extra }
    }

    fn q(view: View, sort: Option<(SortCol, bool)>, offset: u32, limit: u32) -> ResultsQuery {
        ResultsQuery { view, sort: sort.map(|(col, desc)| Sort { col, desc }), filter: String::new(), offset, limit, as_of: None }
    }

    fn sub_hosts(p: &ResultsPage) -> Vec<String> {
        match &p.rows {
            Rows::Subdomains(r) => r.iter().map(|x| x.host.clone()).collect(),
            _ => panic!("not subdomains"),
        }
    }

    #[test]
    fn each_view_holds_the_right_rows() {
        let (_d, db) = db();
        seed(&db);
        let c = &db.conn;
        assert_eq!(counts(c).unwrap(), ResultCounts { subdomains: 4, resolved: 2, wildcard: 1, live: 3, pending: 0, hidden: 0 });

        let p = query(c, &q(View::Subdomains, None, 0, 100)).unwrap();
        assert_eq!(p.total, 4);
        assert_eq!(sub_hosts(&p), ["a.acme.example", "b.acme.example", "c.acme.example", "w.dev.acme.example"]);
        let Rows::Subdomains(r) = &p.rows else { unreachable!() };
        let mut src = r[0].sources.clone();
        src.sort();
        assert_eq!(src, ["crtsh", "github"]);
        assert!(r[0].resolved && !r[2].resolved && r[3].wildcard);

        // Wildcard answers are hidden from Resolved.
        let p = query(c, &q(View::Resolved, None, 0, 100)).unwrap();
        let Rows::Resolved(r) = &p.rows else { unreachable!() };
        assert_eq!(p.total, 2);
        assert_eq!(r[1].host, "b.acme.example");
        assert_eq!(
            (r[1].a.as_slice(), r[1].aaaa.as_slice(), r[1].cname.as_slice()),
            (&["203.0.113.9".to_string()][..], &["2001:db8::1".to_string()][..], &["b.cdn.example".to_string()][..])
        );

        let p = query(c, &q(View::Live, None, 0, 100)).unwrap();
        let Rows::Live(r) = &p.rows else { unreachable!() };
        assert_eq!(p.total, 3);
        assert_eq!(r[0].url, "http://b.acme.example:8080");
        assert_eq!((r[0].status, r[0].error.as_deref()), (None, Some("timeout")));
        assert_eq!(r[1].status, Some(200));
    }

    #[test]
    fn sorting_puts_empty_values_last_both_ways() {
        let (_d, db) = db();
        seed(&db);
        let c = &db.conn;
        let urls = |desc| {
            let p = query(c, &q(View::Live, Some((SortCol::Status, desc)), 0, 100)).unwrap();
            let Rows::Live(r) = p.rows else { unreachable!() };
            r.into_iter().map(|x| x.status).collect::<Vec<_>>()
        };
        assert_eq!(urls(false), [Some(200), Some(403), None]);
        assert_eq!(urls(true), [Some(403), Some(200), None]);

        let p = query(c, &q(View::Resolved, Some((SortCol::Records, true)), 0, 100)).unwrap();
        let Rows::Resolved(r) = p.rows else { unreachable!() };
        assert_eq!(r[0].host, "b.acme.example", "b has 3 records, a has 1");
    }

    #[test]
    fn pages_cover_every_row_once() {
        let (_d, db) = db();
        let run = db.create_run("{\"name\":\"default\"}", RunState::Running).unwrap();
        for i in 0..57 {
            // Many hosts share a first-seen time, so the tiebreak decides their order.
            RunDb::upsert_subdomain(&db.conn, run, &format!("h{i:02}.acme.example"), "acme.example", &[], false).unwrap();
        }
        let mut seen = Vec::new();
        for page in 0..6 {
            let p = query(&db.conn, &q(View::Subdomains, Some((SortCol::FirstSeen, true)), page * 10, 10)).unwrap();
            assert_eq!(p.total, 57);
            seen.extend(sub_hosts(&p));
        }
        let mut sorted = seen.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(seen.len(), 57);
        assert_eq!(sorted.len(), 57, "no host repeated across pages");
    }

    /// The hosts of a page's rows, in order.
    fn page_hosts(p: &ResultsPage) -> Vec<String> {
        match &p.rows {
            Rows::Subdomains(r) => r.iter().map(|x| x.host.clone()).collect(),
            Rows::Resolved(r) => r.iter().map(|x| x.host.clone()).collect(),
            Rows::Live(r) => r.iter().map(|x| x.host.clone()).collect(),
        }
    }

    /// RES-10: while a run adds rows, the pages of one snapshot still cover exactly the rows the
    /// snapshot had, each once, wherever the new rows sort and whichever view they join.
    #[test]
    fn a_snapshot_keeps_pages_in_line_while_rows_arrive() {
        let (_d, db) = db();
        let c = &db.conn;
        let run = db.create_run("{\"name\":\"default\"}", RunState::Running).unwrap();
        for i in 10..40 {
            found(&db, run, &format!("h{i}.acme.example"));
        }
        // Found but not resolved yet: it is in Subdomains now and joins Resolved and Live later.
        RunDb::upsert_subdomain(c, run, "late.acme.example", "acme.example", &[], false).unwrap();

        let views = [View::Subdomains, View::Resolved, View::Live];
        let firsts: Vec<ResultsPage> = views.iter().map(|&v| query(c, &q(v, None, 0, 10)).unwrap()).collect();
        assert_eq!(firsts.iter().map(|p| p.total).collect::<Vec<_>>(), [31, 30, 30]);

        // The run goes on: one name sorts before every old one, one after, and the late one resolves.
        found(&db, run, "a00.acme.example");
        found(&db, run, "zzz.acme.example");
        found(&db, run, "late.acme.example");

        for (&view, first) in views.iter().zip(&firsts) {
            let mut seen = page_hosts(first);
            while (seen.len() as u32) < first.total {
                let p = query(c, &ResultsQuery { as_of: Some(first.snapshot), ..q(view, None, seen.len() as u32, 10) }).unwrap();
                assert_eq!((p.total, p.snapshot), (first.total, first.snapshot), "{view:?}: the snapshot holds still");
                seen.extend(page_hosts(&p));
            }
            let mut once = seen.clone();
            once.sort();
            once.dedup();
            assert_eq!((seen.len() as u32, once.len() as u32), (first.total, first.total), "{view:?}: every row once");
            assert!(!seen.iter().any(|h| h == "a00.acme.example" || h == "zzz.acme.example"), "{view:?}: no row from after the snapshot");

            // The filtered view of the snapshot counts its own unfiltered rows.
            let f = query(c, &ResultsQuery { filter: "h1".into(), as_of: Some(first.snapshot), ..q(view, None, 0, 100) }).unwrap();
            assert_eq!((f.total, f.unfiltered), (10, first.total), "{view:?}");

            // A new snapshot has the new rows.
            let now = query(c, &q(view, None, 0, 100)).unwrap();
            assert!(now.snapshot > first.snapshot, "{view:?}");
            assert_eq!(now.total, first.total + if view == View::Subdomains { 2 } else { 3 }, "{view:?}");
        }
    }

    #[test]
    fn streaming_gives_the_rows_paging_gives_in_chunks() {
        let (_d, db) = db();
        let run = db.create_run("{\"name\":\"default\"}", RunState::Running).unwrap();
        // More than two chunks, so rows cross chunk boundaries.
        for i in 0..2500 {
            RunDb::upsert_subdomain(&db.conn, run, &format!("h{i:04}.acme.example"), "acme.example", &[], false).unwrap();
        }
        RunDb::set_resolved(&db.conn, run, "h0007.acme.example", "acme.example", &[ip("203.0.113.7")], &[], &[], false).unwrap();
        let mut chunks = Vec::new();
        let mut hosts = Vec::new();
        stream(&db.conn, &src(View::Subdomains, "", &[]), None, |rows| {
            let Rows::Subdomains(r) = rows else { unreachable!() };
            chunks.push(r.len());
            hosts.extend(r.into_iter().map(|x| x.host));
            Ok(())
        })
        .unwrap();
        assert_eq!(chunks, [1000, 1000, 500]);
        let paged: Vec<String> = (0..3).flat_map(|p| sub_hosts(&query(&db.conn, &q(View::Subdomains, None, p * 1000, 1000)).unwrap())).collect();
        assert_eq!(hosts, paged);

        // A filter and an extra condition both apply, and the records come with each chunk.
        let mut seen = Vec::new();
        stream(&db.conn, &src(View::Resolved, "host:h0007.acme.example", &["s.resolved = 1"]), None, |rows| {
            let Rows::Resolved(r) = rows else { unreachable!() };
            seen.extend(r.into_iter().map(|x| (x.host, x.a)));
            Ok(())
        })
        .unwrap();
        assert_eq!(seen, [("h0007.acme.example".to_string(), vec!["203.0.113.7".to_string()])]);
        assert_eq!(count_rows(&db.conn, &src(View::Subdomains, "", &[])).unwrap(), 2500);
        assert_eq!(count_rows(&db.conn, &src(View::Subdomains, "host:h00*", &["s.resolved = 1"])).unwrap(), 1);
        // A limit stops the stream early.
        let mut n = 0;
        stream(&db.conn, &src(View::Subdomains, "", &[]), Some(50), |rows| {
            let Rows::Subdomains(r) = rows else { unreachable!() };
            n += r.len();
            Ok(())
        })
        .unwrap();
        assert_eq!(n, 50);
        // Nothing to stream is not an error, and a bad filter still is.
        stream(&db.conn, &src(View::Live, "", &[]), None, |_| panic!("no rows")).unwrap();
        assert!(matches!(count_rows(&db.conn, &src(View::Subdomains, "status:200", &[])).unwrap_err().code, ErrorCode::Invalid));
    }

    #[test]
    fn a_column_from_another_view_is_refused() {
        let (_d, db) = db();
        let e = query(&db.conn, &q(View::Subdomains, Some((SortCol::Status, false)), 0, 10)).unwrap_err();
        assert!(matches!(e.code, ErrorCode::Invalid));
    }

    #[test]
    fn resolved_shows_only_the_latest_answers() {
        let (_d, db) = db();
        let r1 = db.create_run("{\"name\":\"default\"}", RunState::Running).unwrap();
        RunDb::set_resolved(&db.conn, r1, "a.acme.example", "acme.example", &[ip("203.0.113.5")], &[], &[], false).unwrap();
        let r2 = db.create_run("{\"name\":\"default\"}", RunState::Running).unwrap();
        RunDb::set_resolved(&db.conn, r2, "a.acme.example", "acme.example", &[ip("203.0.113.77")], &[], &[], false).unwrap();
        let p = query(&db.conn, &q(View::Resolved, None, 0, 10)).unwrap();
        let Rows::Resolved(r) = p.rows else { unreachable!() };
        assert_eq!(r[0].a, ["203.0.113.77"]);
    }

    #[test]
    fn a_page_is_never_larger_than_the_limit() {
        let (_d, db) = db();
        seed(&db);
        let p = query(&db.conn, &q(View::Subdomains, None, 0, 2)).unwrap();
        assert_eq!(sub_hosts(&p).len(), 2);
        assert_eq!(p.total, 4);
        let p = query(&db.conn, &q(View::Subdomains, None, 0, 0)).unwrap();
        assert_eq!(sub_hosts(&p).len(), 1, "a limit of 0 still returns one row");
    }

    // ---------- inspector (RES-06) ----------

    pub(super) fn id_of(c: &Connection, host: &str) -> i64 {
        c.query_row("SELECT id FROM subdomain WHERE host = ?1", [host], |r| r.get(0)).unwrap()
    }

    #[test]
    fn host_detail_has_every_record_response_and_decision() {
        let (_d, db) = db();
        seed_more(&db);
        let c = &db.conn;
        c.execute_batch("UPDATE subdomain SET third_party_target = 'b.cdn.example', probe_decision = 'skip', decided_by = 'tester', decided_at = 42, decided_how = 'host' WHERE host = 'b.acme.example';").unwrap();
        let d = host(c, id_of(c, "b.acme.example")).unwrap();
        assert_eq!(d.host, "b.acme.example");
        assert_eq!(
            (d.a.as_slice(), d.aaaa.as_slice(), d.cname.as_slice()),
            (&["203.0.113.9".to_string()][..], &["2001:db8::1".to_string()][..], &["b.cdn.example".to_string()][..])
        );
        // Both ports, in URL order, each with its own response.
        let urls: Vec<_> = d.http.iter().map(|h| (h.url.as_str(), h.status)).collect();
        assert_eq!(urls, [(B8080, None), (B, Some(403))]);
        assert_eq!(d.http[1].tech, ["Apache"]);
        assert!(d.http.iter().all(|h| h.subdomain_id == d.id));
        let tp = d.third_party.unwrap();
        assert_eq!((tp.provider.as_str(), tp.target.as_deref(), tp.decision.as_str()), ("Shopify", Some("b.cdn.example"), "skip"));
        assert_eq!((tp.decided_by.as_deref(), tp.decided_at, tp.how.as_deref()), (Some("tester"), Some(42), Some("host")));
        assert!(d.resolved && !d.wildcard && !d.pending && !d.new);

        // A host that was found but never resolved or probed.
        let d = host(c, id_of(c, "c.acme.example")).unwrap();
        assert!(!d.resolved && d.a.is_empty() && d.http.is_empty() && d.third_party.is_none());
        assert_eq!(d.sources, ["crtsh"]);
    }

    #[test]
    fn host_detail_shows_only_the_latest_answers() {
        let (_d, db) = db();
        let r1 = db.create_run("{\"name\":\"default\"}", RunState::Completed).unwrap();
        RunDb::set_resolved(&db.conn, r1, "a.acme.example", "acme.example", &[ip("203.0.113.5")], &[], &[], false).unwrap();
        let r2 = db.create_run("{\"name\":\"default\"}", RunState::Running).unwrap();
        RunDb::set_resolved(&db.conn, r2, "a.acme.example", "acme.example", &[ip("203.0.113.77")], &[], &[], false).unwrap();
        let d = host(&db.conn, id_of(&db.conn, "a.acme.example")).unwrap();
        assert_eq!(d.a, ["203.0.113.77"]);
        assert!(d.new, "first seen in run 1, the latest completed run");
    }

    #[test]
    fn a_missing_host_or_url_is_refused() {
        let (_d, db) = db();
        seed(&db);
        assert!(matches!(host(&db.conn, 9999).unwrap_err().code, ErrorCode::NotFound));
        assert!(matches!(service_url(&db.conn, 9999).unwrap_err().code, ErrorCode::NotFound));
    }

    #[test]
    fn only_http_urls_can_be_opened() {
        let (_d, db) = db();
        seed(&db);
        let c = &db.conn;
        let id: i64 = c.query_row("SELECT id FROM http_service WHERE url = ?1", ["https://a.acme.example"], |r| r.get(0)).unwrap();
        assert_eq!(service_url(c, id).unwrap(), "https://a.acme.example");
        for bad in ["file:///C:/Windows/System32/calc.exe", "javascript:alert(1)", "https://a.example/\ncalc", "ms-settings:"] {
            c.execute("UPDATE http_service SET url = ?1 WHERE id = ?2", rusqlite::params![bad, id]).unwrap();
            assert!(matches!(service_url(c, id).unwrap_err().code, ErrorCode::Invalid), "{bad}");
        }
    }

    // ---------- filters (RES-04, PRD §13) ----------

    fn qf(view: View, filter: &str) -> ResultsQuery {
        ResultsQuery { view, sort: None, filter: filter.into(), offset: 0, limit: 100, as_of: None }
    }

    fn live_urls(c: &Connection, f: &str) -> Vec<String> {
        let p = query(c, &qf(View::Live, f)).unwrap_or_else(|e| panic!("{f}: {e}"));
        let Rows::Live(r) = p.rows else { unreachable!() };
        assert_eq!(p.total as usize, r.len());
        r.into_iter().map(|x| x.url).collect()
    }

    fn hosts(c: &Connection, view: View, f: &str) -> Vec<String> {
        let p = query(c, &qf(view, f)).unwrap_or_else(|e| panic!("{f}: {e}"));
        match p.rows {
            Rows::Subdomains(r) => r.into_iter().map(|x| x.host).collect(),
            Rows::Resolved(r) => r.into_iter().map(|x| x.host).collect(),
            Rows::Live(r) => r.into_iter().map(|x| x.host).collect(),
        }
    }

    #[test]
    fn live_filters() {
        let (_d, db) = db();
        seed_more(&db);
        let c = &db.conn;
        assert_eq!(live_urls(c, "status:200"), [A]);
        assert_eq!(live_urls(c, "status:2xx,4xx"), [A, B]);
        assert_eq!(live_urls(c, "status:400-499"), [B]);
        assert_eq!(live_urls(c, "status:err"), [B8080]);
        assert_eq!(live_urls(c, "-status:err"), [A, B]);
        assert_eq!(live_urls(c, "tech:nginx"), [A], "case-insensitive, any technology");
        assert_eq!(live_urls(c, "tech:react,apache"), [A, B]);
        // A negated term keeps rows where the field is empty.
        assert_eq!(live_urls(c, "-title:\"default page\""), [B8080, A]);
        assert_eq!(live_urls(c, "server:NGINX port:8080 scheme:http"), [B8080]);
        assert_eq!(live_urls(c, "cdn:true"), [A]);
        assert_eq!(live_urls(c, "-cdn:true"), [B8080, B]);
        assert_eq!(live_urls(c, "cdn:cloud"), [A]);
        assert_eq!(live_urls(c, "error:timeout"), [B8080]);
        assert_eq!(live_urls(c, "ip:203.0.113.0/24"), [B8080, A, B]);
        assert_eq!(live_urls(c, "ip:203.0.113.6"), Vec::<String>::new());
        // Free text: host or title.
        assert_eq!(live_urls(c, "home"), [A]);
        assert_eq!(live_urls(c, "b.acme"), [B8080, B]);
        assert_eq!(live_urls(c, "host:a.acme.example"), [A]);
        assert_eq!(live_urls(c, "host:*.acme.example -host:b.*"), [A]);
    }

    #[test]
    fn subdomain_and_resolved_filters() {
        let (_d, db) = db();
        seed_more(&db);
        let c = &db.conn;
        assert_eq!(hosts(c, View::Subdomains, "source:github"), ["a.acme.example"]);
        assert_eq!(hosts(c, View::Subdomains, "source:CRTSH -wildcard:true").len(), 3);
        assert_eq!(hosts(c, View::Subdomains, "wildcard:true"), ["w.dev.acme.example"]);
        assert_eq!(hosts(c, View::Subdomains, "host:*.dev.acme.example"), ["w.dev.acme.example"]);
        assert_eq!(hosts(c, View::Subdomains, "thirdparty:held"), ["b.acme.example"]);
        assert_eq!(hosts(c, View::Resolved, "thirdparty:shopify"), ["b.acme.example"]);
        assert_eq!(hosts(c, View::Resolved, "thirdparty:false"), ["a.acme.example"]);
        assert_eq!(hosts(c, View::Resolved, "cname:CDN"), ["b.acme.example"]);
        assert_eq!(hosts(c, View::Resolved, "ip:2001:db8::/32"), ["b.acme.example"]);
        assert_eq!(hosts(c, View::Resolved, "ip:203.0.113.5"), ["a.acme.example"]);
        // Networks that end on a dot are read from the records by a text range; the others test every host.
        for net in ["203.0.0.0/8", "203.0.0.0/16", "203.0.113.0/24"] {
            assert_eq!(hosts(c, View::Resolved, &format!("ip:{net}")), ["a.acme.example", "b.acme.example"], "{net}");
        }
        assert_eq!(hosts(c, View::Resolved, "ip:203.0.114.0/24"), Vec::<String>::new());
        assert_eq!(hosts(c, View::Resolved, "ip:203.0.113.4/30"), ["a.acme.example"], "an unaligned network still tests each address");
        assert_eq!(hosts(c, View::Resolved, "-ip:203.0.113.0/24"), Vec::<String>::new());
        // Wildcard answers stay hidden from Resolved whatever the filter says.
        assert_eq!(hosts(c, View::Resolved, "ip:198.51.100.0/24"), Vec::<String>::new());
    }

    #[test]
    fn new_means_first_seen_in_the_latest_completed_run() {
        let (_d, db) = db();
        let r1 = seed(&db);
        let c = &db.conn;
        // No completed run yet: nothing is new.
        assert!(hosts(c, View::Subdomains, "new:true").is_empty());
        db.set_run_state(r1, RunState::Completed, None).unwrap();
        let r2 = db.create_run("{\"name\":\"default\"}", RunState::Running).unwrap();
        RunDb::upsert_subdomain(c, r2, "n.acme.example", "acme.example", &[], false).unwrap();
        // Run 2 is still running, so run 1's hosts are the new ones.
        assert_eq!(hosts(c, View::Subdomains, "new:true").len(), 4);
        db.set_run_state(r2, RunState::Completed, None).unwrap();
        assert_eq!(hosts(c, View::Subdomains, "new:true"), ["n.acme.example"]);
        assert_eq!(hosts(c, View::Subdomains, "new:false").len(), 4);
        assert!(live_urls(c, "new:true").is_empty());
    }

    /// (host, new) of every row of a view, in the view's order.
    fn new_flags(c: &Connection, view: View) -> Vec<(String, bool)> {
        match query(c, &q(view, None, 0, 100)).unwrap().rows {
            Rows::Subdomains(r) => r.into_iter().map(|x| (x.host, x.new)).collect(),
            Rows::Resolved(r) => r.into_iter().map(|x| (x.host, x.new)).collect(),
            Rows::Live(r) => r.into_iter().map(|x| (x.host, x.new)).collect(),
        }
    }

    /// A host that a run finds, resolves and probes.
    fn found(db: &RunDb, run: i64, host: &str) {
        let c = &db.conn;
        RunDb::upsert_subdomain(c, run, host, "acme.example", &[], false).unwrap();
        RunDb::set_resolved(c, run, host, "acme.example", &[ip("203.0.113.5")], &[], &[], false).unwrap();
        RunDb::upsert_http(c, run, &http(host, &format!("https://{host}"), Some(200), Some("Home"), Some(1))).unwrap();
    }

    /// RES-07: every row says whether it was first seen in the latest completed run, by the rule
    /// the `new:` filter uses. It holds across a pause and Resume of one run, and across a run
    /// that was interrupted and then resumed or discarded.
    #[test]
    fn rows_are_new_when_first_seen_in_the_latest_completed_run() {
        let (_d, db) = db();
        let c = &db.conn;
        let profile = "{\"name\":\"default\"}";
        let new_in = |view| new_flags(c, view).into_iter().filter(|(_, n)| *n).map(|(h, _)| h).collect::<Vec<_>>();
        let views = [View::Subdomains, View::Resolved, View::Live];
        let all_views_new = |want: &[&str]| {
            for view in views {
                assert_eq!(new_in(view), want, "{view:?}");
                // The marker and the filter never disagree.
                assert_eq!(hosts(c, view, "new:true"), want, "{view:?} new:true");
                assert_eq!(hosts(c, view, "new:false").len() + want.len(), new_flags(c, view).len(), "{view:?} new:false");
            }
        };

        // Nothing is new before a run has completed.
        let r1 = db.create_run(profile, RunState::Running).unwrap();
        found(&db, r1, "a.acme.example");
        all_views_new(&[]);
        db.set_run_state(r1, RunState::Completed, None).unwrap();
        all_views_new(&["a.acme.example"]);

        // Run 2 pauses partway and resumes. It is one run, so hosts found before and after the
        // pause become new together, when it completes; until then run 1's host is still new.
        let r2 = db.create_run(profile, RunState::Running).unwrap();
        found(&db, r2, "b.acme.example");
        db.set_run_state(r2, RunState::Paused, None).unwrap();
        all_views_new(&["a.acme.example"]);
        db.set_run_state(r2, RunState::Running, None).unwrap();
        found(&db, r2, "c.acme.example");
        found(&db, r2, "a.acme.example"); // seen again, but not for the first time
        all_views_new(&["a.acme.example"]);
        db.set_run_state(r2, RunState::Completed, None).unwrap();
        all_views_new(&["b.acme.example", "c.acme.example"]);

        // Run 3 is cut off by a crash and recovered as interrupted. Resuming it completes the
        // same run, and its hosts are new then.
        let r3 = db.create_run(profile, RunState::Running).unwrap();
        found(&db, r3, "d.acme.example");
        assert_eq!(db.recover(|_| 0).unwrap(), Some(r3));
        assert_eq!(db.run_state(r3).unwrap(), Some(RunState::Interrupted));
        all_views_new(&["b.acme.example", "c.acme.example"]);
        db.set_run_state(r3, RunState::Running, None).unwrap();
        found(&db, r3, "e.acme.example");
        db.set_run_state(r3, RunState::Completed, None).unwrap();
        all_views_new(&["d.acme.example", "e.acme.example"]);

        // Run 4 is interrupted and then discarded ("Discard the rest" ends it as Stopped). It
        // never completes, so its host is not new and run 3's hosts stay new.
        let r4 = db.create_run(profile, RunState::Running).unwrap();
        found(&db, r4, "f.acme.example");
        assert_eq!(db.recover(|_| 0).unwrap(), Some(r4));
        db.set_run_state(r4, RunState::Stopped, None).unwrap();
        all_views_new(&["d.acme.example", "e.acme.example"]);
    }

    #[test]
    fn a_filter_counts_both_totals() {
        let (_d, db) = db();
        seed(&db);
        let p = query(&db.conn, &qf(View::Live, "status:200")).unwrap();
        assert_eq!((p.total, p.unfiltered), (1, 3));
        let p = query(&db.conn, &qf(View::Live, "")).unwrap();
        assert_eq!((p.total, p.unfiltered), (3, 3));
        // Paging and sorting still work under a filter.
        let p = query(
            &db.conn,
            &ResultsQuery { view: View::Live, sort: Some(Sort { col: SortCol::Url, desc: true }), filter: "b.acme".into(), offset: 1, limit: 1, as_of: None },
        )
        .unwrap();
        let Rows::Live(r) = p.rows else { unreachable!() };
        assert_eq!((p.total, r[0].url.as_str()), (2, B8080));
    }

    /// Text sorts ignoring case with empty values last, and the unique columns sort in both directions,
    /// on a page read in two steps (ids first, then rows) with the sort value taken once per row.
    #[test]
    fn text_and_host_sorts_hold_on_a_two_step_page() {
        let (_d, db) = db();
        seed(&db);
        let c = &db.conn;
        c.execute_batch("UPDATE http_service SET title = 'apple' WHERE url = 'https://b.acme.example'").unwrap();
        let titles = |desc| {
            let p = query(c, &q(View::Live, Some((SortCol::Title, desc)), 0, 100)).unwrap();
            let Rows::Live(r) = p.rows else { unreachable!() };
            r.into_iter().map(|x| x.title).collect::<Vec<_>>()
        };
        assert_eq!(titles(false), [Some("apple".to_string()), Some("Home".to_string()), None]);
        assert_eq!(titles(true), [Some("Home".to_string()), Some("apple".to_string()), None]);
        for (desc, want) in [
            (false, ["a.acme.example", "b.acme.example", "c.acme.example", "w.dev.acme.example"]),
            (true, ["w.dev.acme.example", "c.acme.example", "b.acme.example", "a.acme.example"]),
        ] {
            let p = query(c, &q(View::Subdomains, Some((SortCol::Host, desc)), 0, 100)).unwrap();
            assert_eq!(sub_hosts(&p), want);
        }
        // A host with no CNAME sorts last whichever way the column is ordered.
        for desc in [false, true] {
            let p = query(c, &q(View::Resolved, Some((SortCol::Cname, desc)), 0, 100)).unwrap();
            let Rows::Resolved(r) = p.rows else { unreachable!() };
            assert_eq!(r.iter().map(|x| x.host.as_str()).collect::<Vec<_>>(), ["b.acme.example", "a.acme.example"], "desc {desc}");
        }
        // A host filter on Live hosts, whose rows are found by sorting (see `page_order`), still pages in URL order.
        let p = query(c, &ResultsQuery { view: View::Live, sort: None, filter: "host:*.acme.example".into(), offset: 1, limit: 1, as_of: None }).unwrap();
        let Rows::Live(r) = p.rows else { unreachable!() };
        assert_eq!((p.total, r[0].url.as_str()), (3, A), "http://b.acme.example:8080 sorts first");
    }

    #[test]
    fn a_bad_filter_is_refused_and_input_stays_data() {
        let (_d, db) = db();
        seed(&db);
        let e = query(&db.conn, &qf(View::Subdomains, "status:200")).unwrap_err();
        assert!(matches!(e.code, ErrorCode::Invalid));
        assert!(e.message.contains("works in Live hosts only"), "{}", e.message);
        for f in [r#"title:"'; DROP TABLE subdomain; --""#, "' OR 1=1 --", "host:*' OR '1'='1", "tech:%", "a_b"] {
            assert!(live_urls(&db.conn, f).is_empty(), "{f}");
        }
        assert_eq!(counts(&db.conn).unwrap().subdomains, 4, "the table is still there");
    }

    /// RES-03: a filter or sort over 50,000 rows answers in under 150 ms (release build). It reads
    /// the way the app does: a connection of its own (not the one that wrote the rows), every query
    /// cut at a snapshot taken first, and a deep page at offset 20,000.
    /// Opt-in: `cargo test --release --lib filters_over_50k_rows -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn filters_over_50k_rows() {
        let (_d, db) = db();
        let run = db.create_run("{\"name\":\"default\"}", RunState::Completed).unwrap();
        let tx = db.conn.unchecked_transaction().unwrap();
        for i in 0..50_000 {
            let host = format!("h{i}.acme.example");
            tx.execute(
                "INSERT INTO subdomain (host, root_domain, sources, resolved, first_seen_run, last_seen_run, first_seen_at, last_seen_at)
                 VALUES (?1, 'acme.example', '[\"crtsh\"]', 1, ?2, ?2, ?3, ?3)",
                rusqlite::params![host, run, i as i64],
            )
            .unwrap();
            let id = tx.last_insert_rowid();
            tx.execute(
                "INSERT INTO dns_record (subdomain_id, type, value, last_seen_run) VALUES (?1, 'A', ?2, ?3)",
                rusqlite::params![id, format!("203.0.{}.{}", (i / 250) % 250, i % 250 + 1), run],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO http_service (subdomain_id, url, scheme, port, status_code, title, web_server, tech, ip, first_seen_run, last_seen_run, last_seen_at)
                 VALUES (?1, ?2, 'https', 443, ?3, ?4, 'nginx', '[\"Nginx\",\"React\"]', ?5, ?6, ?6, ?7)",
                rusqlite::params![id, format!("https://{host}"), [200, 301, 403, 404, 500][i % 5], format!("Page {i}"), format!("203.0.{}.{}", (i / 250) % 250, i % 250 + 1), run, i as i64],
            )
            .unwrap();
        }
        tx.commit().unwrap();
        let reader = RunDb::open(_d.path()).unwrap();
        let cases = [
            (View::Live, "", None),
            (View::Live, "", Some((SortCol::Title, false))),
            (View::Live, "status:2xx,4xx", None),
            (View::Live, "tech:react", None),
            (View::Live, "-title:\"page 1\"", None),
            (View::Live, "status:2xx,4xx tech:react -title:\"page 1\"", None),
            (View::Live, "status:2xx,4xx tech:react -title:\"page 1\"", Some((SortCol::Title, false))),
            (View::Live, "ip:203.0.0.0/16 page", None),
            (View::Resolved, "ip:203.0.10.0/24", Some((SortCol::A, true))),
            (View::Resolved, "", None),
            (View::Resolved, "", Some((SortCol::A, false))),
            (View::Resolved, "", Some((SortCol::Records, true))),
            (View::Subdomains, "host:*.acme.example source:crtsh new:true", Some((SortCol::Host, true))),
        ];
        for (view, f, sort) in cases {
            // The first page (what a filter or sort change asks for) and a page deep in the list.
            for offset in [0, 20_000] {
                let mut times = Vec::new();
                for _ in 0..10 {
                    // A page asked with a snapshot, as every page after the first is (RES-10).
                    let as_of = Some(snapshot(&reader.conn, view, None).unwrap());
                    let t = std::time::Instant::now();
                    let page = query(
                        &reader.conn,
                        &ResultsQuery { view, sort: sort.map(|(col, desc)| Sort { col, desc }), filter: f.into(), offset, limit: 200, as_of },
                    )
                    .unwrap();
                    times.push(t.elapsed());
                    assert!(page.total > 0, "{view:?} {f:?}: no rows");
                }
                times.sort();
                let p95 = times[9];
                println!("{view:?} {f:?} {sort:?} @{offset}: p95 {p95:?}");
                if offset == 0 {
                    assert!(p95.as_millis() < 150, "{f}: {p95:?}");
                }
            }
        }
    }
}
