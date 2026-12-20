//! Paging, counting and streaming a view's rows at a snapshot (RES-01, RES-03, RES-10, EXP-01).

use super::*;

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
pub(super) const TAG_SHIFT: u32 = 48;

pub(super) fn view_tag(view: View) -> i64 {
    match view {
        View::Subdomains => 1,
        View::Resolved => 2,
        View::Live => 3,
    }
}

/// The token for a view's highest id.
pub(super) fn token(view: View, id: i64) -> i64 {
    (view_tag(view) << TAG_SHIFT) | id.clamp(0, (1 << TAG_SHIFT) - 1)
}

/// The id inside a token, or an error if the token belongs to another view or is not a token.
pub(super) fn untoken(view: View, token: i64) -> AppResult<i64> {
    if token <= 0 || token >> TAG_SHIFT != view_tag(view) {
        return Err(AppError::new(ErrorCode::Invalid, "These rows belong to a different view. Reload the view to read them."));
    }
    Ok(token & ((1 << TAG_SHIFT) - 1))
}

/// The condition that keeps a view to the rows that existed at a snapshot, with one `?` for the
/// snapshot id. A host joins Resolved when it is resolved, so Resolved is cut by its DNS records.
pub(super) fn snapshot_sql(view: View) -> &'static str {
    match view {
        View::Subdomains => "s.id <= ?",
        View::Resolved => "EXISTS (SELECT 1 FROM dns_record k WHERE k.subdomain_id = s.id AND k.id <= ?)",
        View::Live => "h.id <= ?",
    }
}

/// The newest snapshot id of a view: the highest id its rows have now.
pub(super) fn newest(c: &Connection, view: View) -> AppResult<i64> {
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
pub(super) struct Scoped {
    pub(super) from: String,
    pub(super) params: Vec<Value>,
    /// The same rows without the filter, and its one parameter.
    pub(super) base: String,
    /// The snapshot token.
    pub(super) snapshot: i64,
    /// The snapshot id inside the token.
    pub(super) id: i64,
    /// The filter keeps some condition (an empty or blank filter keeps every row).
    pub(super) filtered: bool,
    /// The filter looks at hosts only (no Live column), so Live pages can scan hosts first.
    pub(super) hosts_only: bool,
}

pub(super) fn scoped(c: &Connection, view: View, filter_text: &str, as_of: Option<i64>, audience: Audience) -> AppResult<Scoped> {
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

pub(super) fn scoped_source(c: &Connection, src: &Source) -> AppResult<Scoped> {
    let mut s = scoped(c, src.view, src.filter, src.as_of, src.audience)?;
    s.from = restricted(std::mem::take(&mut s.from), src.extra);
    Ok(s)
}

pub(super) fn count(c: &Connection, from: &str, params: &[Value]) -> AppResult<u32> {
    let n: i64 = c.query_row(&format!("SELECT COUNT(*) {from}"), params_from_iter(params.iter()), |r| r.get(0))?;
    Ok(n.max(0) as u32)
}

pub(super) fn count_distinct_hosts(c: &Connection, from: &str, params: &[Value]) -> AppResult<u32> {
    let n: i64 = c.query_row(&format!("SELECT COUNT(DISTINCT s.host) {from}"), params_from_iter(params.iter()), |r| r.get(0))?;
    Ok(n.max(0) as u32)
}

/// The filter's parameters, then LIMIT and OFFSET.
pub(super) fn page_params(filter: &[Value], limit: u32, offset: u32) -> Vec<Value> {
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
pub(super) const CHUNK: usize = 1000;

/// `from` with each fixed condition added. The conditions are `'static`, so no user text can
/// reach the SQL through them.
pub(super) fn restricted(from: String, extra: &[&'static str]) -> String {
    extra.iter().fold(from, |f, e| format!("{f} AND ({e})"))
}

/// `LIMIT ?` takes a negative number for "no limit".
pub(super) fn limit_value(limit: Option<u32>) -> Value {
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
pub(super) fn each_chunk<T>(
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
pub(super) fn view_count_from(view: View) -> &'static str {
    match view {
        View::Live => "FROM http_service h WHERE h.subdomain_id NOT IN (SELECT id FROM subdomain WHERE hidden_by_scope = 1)",
        _ => from_of(view),
    }
}

pub(super) fn from_of(view: View) -> &'static str {
    match view {
        View::Subdomains => SUB_FROM,
        View::Resolved => RES_FROM,
        View::Live => LIVE_FROM,
    }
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
