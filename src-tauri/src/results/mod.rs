//! Results views (PRD §7.5): Subdomains, Resolved and Live hosts, read from the engagement
//! database. Sorting and paging run here in SQL, never in the UI thread (RES-03).
//!
//! Sort columns are an enum, and each (view, column) pair maps to a fixed SQL expression, so
//! nothing the user sends is ever placed in SQL. Empty values always sort last, and every order
//! ends with a unique key, so paging through a sorted view never skips or repeats a row.

use crate::error::{AppError, AppResult, ErrorCode};
use rusqlite::{params_from_iter, Connection};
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
    pub offset: u32,
    pub limit: u32,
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
    /// Rows in the whole view, not just this page.
    pub total: u32,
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
}

/// The most rows one page may hold.
pub const MAX_PAGE: u32 = 1000;

const SUB_FROM: &str = "FROM subdomain s";
const RES_FROM: &str = "FROM subdomain s WHERE s.resolved = 1 AND s.wildcard = 0";
const LIVE_FROM: &str = "FROM http_service h JOIN subdomain s ON s.id = h.subdomain_id";

/// The SQL expression a column sorts by in a view, or None if the view has no such column.
fn sort_expr(view: View, col: SortCol) -> Option<&'static str> {
    use SortCol::*;
    Some(match (view, col) {
        (View::Subdomains | View::Resolved, Host) => "s.host",
        (View::Subdomains, Sources) => "json_array_length(COALESCE(s.sources, '[]'))",
        (View::Subdomains, Resolved) => "s.resolved",
        (View::Subdomains | View::Resolved, FirstSeen) => "s.first_seen_at",
        (View::Subdomains, LastSeen) => "s.last_seen_at",
        (View::Resolved, A) => "(SELECT MIN(d.value) FROM dns_record d WHERE d.subdomain_id = s.id AND d.type = 'A')",
        (View::Resolved, Aaaa) => "(SELECT MIN(d.value) FROM dns_record d WHERE d.subdomain_id = s.id AND d.type = 'AAAA')",
        (View::Resolved, Cname) => "(SELECT MIN(d.value) FROM dns_record d WHERE d.subdomain_id = s.id AND d.type = 'CNAME')",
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
    let expr = sort_expr(view, sort.col)
        .ok_or_else(|| AppError::new(ErrorCode::Invalid, "That column can't be sorted in this view."))?;
    let dir = if sort.desc { "DESC" } else { "ASC" };
    Ok(format!("ORDER BY ({expr}) IS NULL, {expr} {dir}, {tiebreak} {dir}"))
}

fn json_list(s: Option<String>) -> Vec<String> {
    s.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn count(c: &Connection, from: &str) -> AppResult<u32> {
    let n: i64 = c.query_row(&format!("SELECT COUNT(*) {from}"), [], |r| r.get(0))?;
    Ok(n.max(0) as u32)
}

/// One page of a view, with the view's total (RES-01, RES-03).
pub fn query(c: &Connection, q: &ResultsQuery) -> AppResult<ResultsPage> {
    let limit = q.limit.clamp(1, MAX_PAGE);
    let order = order_by(q.view, q.sort)?;
    let rows = match q.view {
        View::Subdomains => Rows::Subdomains(subdomains(c, &order, limit, q.offset)?),
        View::Resolved => Rows::Resolved(resolved(c, &order, limit, q.offset)?),
        View::Live => Rows::Live(live(c, &order, limit, q.offset)?),
    };
    let total = count(c, from_of(q.view))?;
    Ok(ResultsPage { total, rows })
}

fn from_of(view: View) -> &'static str {
    match view {
        View::Subdomains => SUB_FROM,
        View::Resolved => RES_FROM,
        View::Live => LIVE_FROM,
    }
}

fn subdomains(c: &Connection, order: &str, limit: u32, offset: u32) -> AppResult<Vec<SubRow>> {
    let mut st = c.prepare(&format!(
        "SELECT s.id, s.host, s.sources, s.resolved, s.wildcard, s.scope_state = 'pending', s.third_party,
                s.first_seen_at, s.last_seen_at
         {SUB_FROM} {order} LIMIT ?1 OFFSET ?2"
    ))?;
    let rows = st.query_map([limit, offset], |r| {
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
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn resolved(c: &Connection, order: &str, limit: u32, offset: u32) -> AppResult<Vec<ResolvedRow>> {
    let mut st = c.prepare(&format!(
        "SELECT s.id, s.host, s.third_party, s.first_seen_at {RES_FROM} {order} LIMIT ?1 OFFSET ?2"
    ))?;
    let mut rows: Vec<ResolvedRow> = st
        .query_map([limit, offset], |r| {
            Ok(ResolvedRow {
                id: r.get(0)?,
                host: r.get(1)?,
                a: vec![],
                aaaa: vec![],
                cname: vec![],
                third_party: r.get(2)?,
                first_seen_at: r.get(3)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    if rows.is_empty() {
        return Ok(rows);
    }
    // The page's records in one query. A host keeps the records of earlier runs, so only its
    // latest answers (the highest run that saw any of its records) are shown.
    let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
    let marks = vec!["?"; ids.len()].join(",");
    let mut st = c.prepare(&format!(
        "SELECT d.subdomain_id, d.type, d.value FROM dns_record d
         WHERE d.subdomain_id IN ({marks})
           AND d.last_seen_run = (SELECT MAX(x.last_seen_run) FROM dns_record x WHERE x.subdomain_id = d.subdomain_id)
         ORDER BY d.subdomain_id, d.type, d.id"
    ))?;
    let at: HashMap<i64, usize> = rows.iter().enumerate().map(|(i, r)| (r.id, i)).collect();
    let recs = st.query_map(params_from_iter(ids.iter()), |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?;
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
    Ok(rows)
}

fn live(c: &Connection, order: &str, limit: u32, offset: u32) -> AppResult<Vec<LiveRow>> {
    let mut st = c.prepare(&format!(
        "SELECT h.id, s.id, s.host, h.url, h.status_code, h.title, h.tech, h.web_server, h.ip,
                h.content_length, h.response_ms, h.error, h.cdn, h.location
         {LIVE_FROM} {order} LIMIT ?1 OFFSET ?2"
    ))?;
    let rows = st.query_map([limit, offset], |r| {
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
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Row counts for the sidebar.
pub fn counts(c: &Connection) -> AppResult<ResultCounts> {
    Ok(ResultCounts {
        subdomains: count(c, SUB_FROM)?,
        resolved: count(c, RES_FROM)?,
        wildcard: count(c, "FROM subdomain s WHERE s.resolved = 1 AND s.wildcard = 1")?,
        live: count(c, LIVE_FROM)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::store::{HttpRow, RunDb};
    use crate::pipeline::RunState;
    use std::net::IpAddr;

    fn db() -> (tempfile::TempDir, RunDb) {
        let dir = tempfile::tempdir().unwrap();
        let d = RunDb::open(dir.path()).unwrap();
        (dir, d)
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn http<'a>(host: &'a str, url: &'a str, status: Option<u16>, title: Option<&'a str>, len: Option<i64>) -> HttpRow<'a> {
        HttpRow {
            host, url, scheme: "https", port: 443, status, title, web_server: Some("nginx"), content_type: None,
            content_length: len, response_ms: Some(120), tech: &[], ip: Some(ip("203.0.113.5")), cdn: None,
            location: None, error: if status.is_none() { Some("timeout") } else { None },
        }
    }

    /// Three hosts: a and b resolved, c not; w a wildcard answer; a and b probed.
    fn seed(db: &RunDb) -> i64 {
        let run = db.create_run("{\"name\":\"default\"}", RunState::Running).unwrap();
        let c = &db.conn;
        for h in ["a.acme.example", "b.acme.example", "c.acme.example", "w.dev.acme.example"] {
            RunDb::upsert_subdomain(c, run, h, "acme.example", &["crtsh".into()], false).unwrap();
        }
        RunDb::upsert_subdomain(c, run, "a.acme.example", "acme.example", &["github".into()], false).unwrap();
        RunDb::set_resolved(c, run, "a.acme.example", "acme.example", &[ip("203.0.113.5")], &[], &[], false).unwrap();
        RunDb::set_resolved(c, run, "b.acme.example", "acme.example", &[ip("203.0.113.9")], &[ip("2001:db8::1")], &["b.cdn.example".into()], false).unwrap();
        RunDb::set_resolved(c, run, "w.dev.acme.example", "acme.example", &[ip("198.51.100.1")], &[], &[], true).unwrap();
        assert!(RunDb::upsert_http(c, run, &http("a.acme.example", "https://a.acme.example", Some(200), Some("Home"), Some(512))).unwrap());
        assert!(RunDb::upsert_http(c, run, &http("b.acme.example", "https://b.acme.example", Some(403), None, Some(90))).unwrap());
        assert!(RunDb::upsert_http(c, run, &http("b.acme.example", "http://b.acme.example:8080", None, None, None)).unwrap());
        run
    }

    fn q(view: View, sort: Option<(SortCol, bool)>, offset: u32, limit: u32) -> ResultsQuery {
        ResultsQuery { view, sort: sort.map(|(col, desc)| Sort { col, desc }), offset, limit }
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
        assert_eq!(counts(c).unwrap(), ResultCounts { subdomains: 4, resolved: 2, wildcard: 1, live: 3 });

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
        assert_eq!((r[1].a.as_slice(), r[1].aaaa.as_slice(), r[1].cname.as_slice()), (&["203.0.113.9".to_string()][..], &["2001:db8::1".to_string()][..], &["b.cdn.example".to_string()][..]));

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
}
