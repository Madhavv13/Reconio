//! The columns of each view and how a database row becomes a result row.

use super::*;

/// The columns `sub_row` reads, in order, ending with the New flag (RES-07).
pub(super) fn sub_cols() -> String {
    format!(
        "s.id, s.host, s.sources, s.resolved, s.wildcard, s.scope_state = 'pending', s.third_party, s.first_seen_at, s.last_seen_at, {}",
        filter::is_new("s")
    )
}

pub(super) fn sub_row(r: &rusqlite::Row) -> rusqlite::Result<SubRow> {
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
pub(super) fn page_sql(cols: &str, view: View, from: &str, order: &PageOrder) -> String {
    let (base, key) = match view {
        View::Subdomains => (SUB_FROM, "s.id"),
        View::Resolved => (RES_FROM, "s.id"),
        View::Live => (LIVE_FROM, "h.id"),
    };
    let extra = order.sort_key.as_ref().map(|k| format!(", {k}")).unwrap_or_default();
    format!("SELECT {cols} {base} AND {key} IN (SELECT id FROM (SELECT {key} AS id{extra} {from} {} LIMIT ? OFFSET ?)) {}", order.inner, order.outer)
}

pub(super) fn subdomains(c: &Connection, from: &str, order: &PageOrder, p: &[Value]) -> AppResult<Vec<SubRow>> {
    let mut st = c.prepare(&page_sql(&sub_cols(), View::Subdomains, from, order))?;
    let rows = st.query_map(params_from_iter(p.iter()), sub_row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// The columns `resolved_row` reads, in order, ending with the New flag (RES-07).
pub(super) fn res_cols() -> String {
    format!("s.id, s.host, s.third_party, s.first_seen_at, {}", filter::is_new("s"))
}

/// A Resolved row without its records; `fill_records` adds them.
pub(super) fn resolved_row(r: &rusqlite::Row) -> rusqlite::Result<ResolvedRow> {
    Ok(ResolvedRow { id: r.get(0)?, host: r.get(1)?, a: vec![], aaaa: vec![], cname: vec![], third_party: r.get(2)?, first_seen_at: r.get(3)?, new: r.get(4)? })
}

pub(super) fn resolved(c: &Connection, from: &str, order: &PageOrder, p: &[Value], cut: i64) -> AppResult<Vec<ResolvedRow>> {
    let mut st = c.prepare(&page_sql(&res_cols(), View::Resolved, from, order))?;
    let mut rows: Vec<ResolvedRow> = st.query_map(params_from_iter(p.iter()), resolved_row)?.collect::<Result<_, _>>()?;
    fill_records(c, &mut rows, cut)?;
    Ok(rows)
}

/// Adds the DNS records to a batch of rows in one query. A host keeps the records of earlier
/// runs, so only its latest answers (the highest run that saw any of its records) are shown, among
/// the records up to `cut`, the snapshot's record id.
pub(super) fn fill_records(c: &Connection, rows: &mut [ResolvedRow], cut: i64) -> AppResult<()> {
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
pub(super) fn live_cols() -> String {
    format!(
        "h.id, s.id, s.host, h.url, h.status_code, h.title, h.tech, h.web_server, h.ip,
         h.content_length, h.response_ms, h.error, h.cdn, h.location, h.content_type, {}",
        filter::is_new("h")
    )
}

pub(super) fn live_row(r: &rusqlite::Row) -> rusqlite::Result<LiveRow> {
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

pub(super) fn live(c: &Connection, from: &str, order: &PageOrder, p: &[Value]) -> AppResult<Vec<LiveRow>> {
    let mut st = c.prepare(&page_sql(&live_cols(), View::Live, from, order))?;
    let rows = st.query_map(params_from_iter(p.iter()), live_row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}
