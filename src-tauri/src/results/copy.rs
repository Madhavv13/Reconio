//! Copying results to the clipboard (RES-08). The text is built here, in SQL, from the same
//! rows and the same compiled filter that `results_query` pages through, so "select all" means
//! every row the filter keeps, not just the rows the table has loaded. Hidden and wildcard rows
//! are left out exactly as the views leave them out, and so are hosts still waiting for a scope
//! decision, as in an export (`Audience::Shared`). Each value appears once, in a stable order, on
//! one line (a line break or control character in a value is replaced or dropped).

use super::{Audience, LATEST_ANSWERS, View, scoped};
use crate::error::{AppError, AppResult, ErrorCode};
use crate::text::one_line;
use rusqlite::Connection;
use rusqlite::params_from_iter;
use rusqlite::types::Value;
use serde::{Deserialize, Serialize};
use std::net::IpAddr;
use ts_rs::TS;

/// What to copy from the chosen rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum CopyWhat {
    Hosts,
    Urls,
    Ips,
}

/// Which rows of the view to copy from. The ids are the rows' own ids: a host's id in Subdomains
/// and Resolved, a response's id in Live hosts.
#[derive(Debug, Clone, Deserialize, TS)]
#[serde(tag = "kind", content = "ids", rename_all = "lowercase")]
#[ts(export)]
pub enum Selection {
    /// Every row the filter keeps.
    All,
    /// Only these rows (the ones the filter keeps).
    Ids(#[ts(type = "Array<number>")] Vec<i64>),
    /// Every row the filter keeps except these. This is "select all" after a row was unticked.
    Except(#[ts(type = "Array<number>")] Vec<i64>),
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct CopyResult {
    /// One value per line, with no line break after the last.
    pub text: String,
    /// How many values the text holds.
    pub count: u32,
}

/// The most ids one request may carry. More than this and "select all" is the better way.
pub const MAX_IDS: usize = 200_000;

/// The text of the chosen rows (RES-08). `as_of` is the snapshot the table shows (RES-10): rows a
/// run added since are not copied, so the text matches the count the user selected.
pub fn copy(c: &Connection, view: View, filter_text: &str, what: CopyWhat, selection: &Selection, as_of: Option<i64>) -> AppResult<CopyResult> {
    let mut s = scoped(c, view, filter_text, as_of, Audience::Shared)?;
    let id = if view == View::Live { "h.id" } else { "s.id" };
    let (ids, op) = match selection {
        Selection::All => (None, ""),
        Selection::Ids(ids) => (Some(ids), "IN"),
        Selection::Except(ids) => (Some(ids), "NOT IN"),
    };
    if let Some(ids) = ids {
        if ids.len() > MAX_IDS {
            return Err(AppError::new(ErrorCode::Invalid, "Too many rows are selected to copy one by one. Use Select all instead."));
        }
        // One JSON array as a single bound parameter: no limit on SQL variables, and the ids
        // stay data. They are integers, so the text is built from their digits alone.
        s.from.push_str(&format!(" AND {id} {op} (SELECT value FROM json_each(?))"));
        let list: Vec<String> = ids.iter().map(i64::to_string).collect();
        s.params.push(Value::Text(format!("[{}]", list.join(","))));
    }

    let from = &s.from;
    // Resolved IPs read the latest answers at the snapshot; the cut's two `?` come first in the SQL.
    let mut head: Vec<Value> = Vec::new();
    let sql = match (view, what) {
        (_, CopyWhat::Hosts) => format!("SELECT DISTINCT s.host {from} ORDER BY s.host"),
        (View::Live, CopyWhat::Urls) => format!("SELECT h.url {from} ORDER BY h.url"),
        (View::Live, CopyWhat::Ips) => format!("SELECT DISTINCT h.ip {from} AND h.ip IS NOT NULL"),
        (View::Resolved, CopyWhat::Ips) => {
            head = vec![Value::Integer(s.id), Value::Integer(s.id)];
            format!(
                "SELECT DISTINCT d.value FROM dns_record d
                 WHERE d.type IN ('A', 'AAAA') AND {LATEST_ANSWERS} AND d.subdomain_id IN (SELECT s.id {from})"
            )
        }
        (view, what) => {
            return Err(AppError::new(ErrorCode::Invalid, format!("{} can't be copied from {}.", noun(what), view_name(view))));
        }
    };
    let mut st = c.prepare(&sql)?;
    let mut lines: Vec<String> = st
        .query_map(params_from_iter(head.iter().chain(s.params.iter())), |r| r.get::<_, String>(0))?
        .map(|v| v.map(|v| one_line(&v)))
        .collect::<Result<_, _>>()?;
    if what == CopyWhat::Ips {
        // Addresses in numeric order, IPv4 first. Text order would put 10.0.0.9 after 10.0.0.10.
        lines.sort_by_cached_key(|x| (x.parse::<IpAddr>().ok(), x.clone()));
    }
    Ok(CopyResult { count: lines.len() as u32, text: lines.join("\n") })
}

fn noun(what: CopyWhat) -> &'static str {
    match what {
        CopyWhat::Hosts => "Hosts",
        CopyWhat::Urls => "URLs",
        CopyWhat::Ips => "IPs",
    }
}

fn view_name(view: View) -> &'static str {
    match view {
        View::Subdomains => "Subdomains",
        View::Resolved => "Resolved",
        View::Live => "Live hosts",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::RunState;
    use crate::pipeline::store::RunDb;
    use crate::results::snapshot;
    use crate::results::tests::id_of;
    use crate::results::testutil::{db, seed_more};

    const URLS: [&str; 3] = ["http://b.acme.example:8080", "https://a.acme.example", "https://b.acme.example"];

    fn text(c: &Connection, view: View, f: &str, what: CopyWhat, sel: &Selection) -> String {
        copy(c, view, f, what, sel, None).unwrap_or_else(|e| panic!("{view:?} {f:?} {what:?}: {e}")).text
    }

    fn lines(c: &Connection, view: View, f: &str, what: CopyWhat, sel: &Selection) -> Vec<String> {
        text(c, view, f, what, sel).lines().map(str::to_string).collect()
    }

    fn live_id(c: &Connection, url: &str) -> i64 {
        c.query_row("SELECT id FROM http_service WHERE url = ?1", [url], |r| r.get(0)).unwrap()
    }

    #[test]
    fn select_all_copies_every_row_the_views_show() {
        let (_d, db) = db();
        seed_more(&db);
        let c = &db.conn;
        let all = Selection::All;
        // Subdomains holds the wildcard answer and the unresolved name too.
        assert_eq!(lines(c, View::Subdomains, "", CopyWhat::Hosts, &all), ["a.acme.example", "b.acme.example", "c.acme.example", "w.dev.acme.example"]);
        // Resolved hides wildcard answers; Live hosts lists each host once however many URLs it has.
        assert_eq!(lines(c, View::Resolved, "", CopyWhat::Hosts, &all), ["a.acme.example", "b.acme.example"]);
        assert_eq!(lines(c, View::Live, "", CopyWhat::Hosts, &all), ["a.acme.example", "b.acme.example"]);
        assert_eq!(lines(c, View::Live, "", CopyWhat::Urls, &all), URLS);
        // The text has no trailing line break, and the count is the number of lines.
        let r = copy(c, View::Live, "", CopyWhat::Urls, &all, None).unwrap();
        assert_eq!((r.count, r.text.ends_with('\n')), (3, false));
    }

    #[test]
    fn the_filter_decides_which_rows() {
        let (_d, db) = db();
        seed_more(&db);
        let c = &db.conn;
        assert_eq!(lines(c, View::Live, "status:2xx,4xx", CopyWhat::Urls, &Selection::All), ["https://a.acme.example", "https://b.acme.example"]);
        assert_eq!(lines(c, View::Live, "tech:react", CopyWhat::Hosts, &Selection::All), ["a.acme.example"]);
        assert_eq!(lines(c, View::Live, "ip:203.0.113.0/24", CopyWhat::Ips, &Selection::All), ["203.0.113.5"]);
        assert_eq!(lines(c, View::Subdomains, "source:github", CopyWhat::Hosts, &Selection::All), ["a.acme.example"]);
        // A filter that keeps nothing copies nothing, and says so with a count of 0.
        let r = copy(c, View::Live, "zzz", CopyWhat::Urls, &Selection::All, None).unwrap();
        assert_eq!((r.count, r.text.as_str()), (0, ""));
        // A filter with an error is refused, as results_query refuses it.
        assert!(matches!(copy(c, View::Live, "status:abc", CopyWhat::Urls, &Selection::All, None).unwrap_err().code, ErrorCode::Invalid));
    }

    #[test]
    fn chosen_rows_and_all_except_rows() {
        let (_d, db) = db();
        seed_more(&db);
        let c = &db.conn;
        let (a, b) = (live_id(c, URLS[1]), live_id(c, URLS[2]));
        assert_eq!(lines(c, View::Live, "", CopyWhat::Urls, &Selection::Ids(vec![b, a])), [URLS[1], URLS[2]], "in the stable order, not the order of the ids");
        assert_eq!(lines(c, View::Live, "", CopyWhat::Urls, &Selection::Except(vec![a])), [URLS[0], URLS[2]]);
        assert_eq!(
            lines(c, View::Live, "", CopyWhat::Hosts, &Selection::Ids(vec![live_id(c, URLS[0]), b])),
            ["b.acme.example"],
            "two URLs of one host give one host"
        );
        assert!(text(c, View::Live, "", CopyWhat::Urls, &Selection::Ids(vec![])).is_empty());
        // The ids of a host in Subdomains are host ids; an id that is not in the view adds nothing.
        let sub = |h| id_of(c, h);
        assert_eq!(lines(c, View::Subdomains, "", CopyWhat::Hosts, &Selection::Ids(vec![sub("c.acme.example"), 9999])), ["c.acme.example"]);
        // A chosen row the filter hides is not copied: the text is what the table can show.
        assert!(text(c, View::Live, "status:2xx", CopyWhat::Urls, &Selection::Ids(vec![b])).is_empty());
        // Wildcard answers are not in Resolved, so choosing one there copies nothing.
        assert!(text(c, View::Resolved, "", CopyWhat::Hosts, &Selection::Ids(vec![sub("w.dev.acme.example")])).is_empty());
    }

    #[test]
    fn each_value_once_and_addresses_in_numeric_order() {
        let (_d, db) = db();
        seed_more(&db);
        let c = &db.conn;
        // The latest answers only: an older run's address is not copied.
        let r2 = db.create_run("{\"name\":\"default\"}", RunState::Running).unwrap();
        RunDb::set_resolved(
            c,
            r2,
            "a.acme.example",
            "acme.example",
            &["203.0.113.10".parse().unwrap(), "203.0.113.9".parse().unwrap()],
            &["2001:db8::2".parse().unwrap()],
            &[],
            false,
        )
        .unwrap();
        assert_eq!(
            lines(c, View::Resolved, "", CopyWhat::Ips, &Selection::All),
            ["203.0.113.9", "203.0.113.10", "2001:db8::1", "2001:db8::2"],
            "b.acme.example also answers 203.0.113.9, which is listed once; 203.0.113.5 is an older answer"
        );
        // Live hosts: the address each probe connected to. All three responses used one.
        assert_eq!(lines(c, View::Live, "", CopyWhat::Ips, &Selection::All), ["203.0.113.5"]);
    }

    #[test]
    fn rows_added_after_the_snapshot_are_not_copied() {
        let (_d, db) = db();
        seed_more(&db);
        let c = &db.conn;
        let snapshot = snapshot(c, View::Live, None).unwrap();
        c.execute(
            "INSERT INTO http_service (subdomain_id, url, scheme, port, first_seen_run, last_seen_run, last_seen_at)
             VALUES (?1, 'https://c.acme.example', 'https', 443, 1, 1, 0)",
            [id_of(c, "c.acme.example")],
        )
        .unwrap();
        let urls = |as_of| copy(c, View::Live, "", CopyWhat::Urls, &Selection::All, as_of).unwrap();
        assert_eq!(urls(Some(snapshot)).text.lines().collect::<Vec<_>>(), URLS, "what the table showed");
        assert_eq!(urls(None).count, 4, "a new snapshot has the new row");
    }

    #[test]
    fn a_kind_the_view_does_not_have_is_refused() {
        let (_d, db) = db();
        seed_more(&db);
        let c = &db.conn;
        for (view, what) in [(View::Subdomains, CopyWhat::Urls), (View::Subdomains, CopyWhat::Ips), (View::Resolved, CopyWhat::Urls)] {
            let e = copy(c, view, "", what, &Selection::All, None).unwrap_err();
            assert!(matches!(e.code, ErrorCode::Invalid), "{view:?} {what:?}");
        }
    }

    #[test]
    fn ids_stay_data_and_too_many_are_refused() {
        let (_d, db) = db();
        seed_more(&db);
        let c = &db.conn;
        let e = copy(c, View::Live, "", CopyWhat::Urls, &Selection::Ids(vec![0; MAX_IDS + 1]), None).unwrap_err();
        assert!(matches!(e.code, ErrorCode::Invalid));
        // Exactly the limit is fine, and negative ids simply match nothing.
        assert!(text(c, View::Live, "", CopyWhat::Urls, &Selection::Ids(vec![-1; MAX_IDS])).is_empty());
    }

    /// RES-08: copying 10,000 rows takes under 500 ms. Opt-in, like `filters_over_50k_rows`:
    /// `cargo test --release --lib copies_10k_rows -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn copies_10k_rows() {
        let (_d, db) = db();
        let run = db.create_run("{\"name\":\"default\"}", RunState::Completed).unwrap();
        let tx = db.conn.unchecked_transaction().unwrap();
        for i in 0..10_000 {
            let host = format!("h{i}.acme.example");
            tx.execute(
                "INSERT INTO subdomain (host, root_domain, sources, resolved, first_seen_run, last_seen_run, first_seen_at, last_seen_at)
                 VALUES (?1, 'acme.example', '[\"crtsh\"]', 1, ?2, ?2, ?3, ?3)",
                rusqlite::params![host, run, i],
            )
            .unwrap();
            let id = tx.last_insert_rowid();
            let ip = format!("203.0.{}.{}", (i / 250) % 250, i % 250 + 1);
            tx.execute("INSERT INTO dns_record (subdomain_id, type, value, last_seen_run) VALUES (?1, 'A', ?2, ?3)", rusqlite::params![id, ip, run]).unwrap();
            tx.execute(
                "INSERT INTO http_service (subdomain_id, url, scheme, port, status_code, title, web_server, tech, ip, first_seen_run, last_seen_run, last_seen_at)
                 VALUES (?1, ?2, 'https', 443, 200, ?3, 'nginx', '[\"Nginx\"]', ?4, ?5, ?5, ?6)",
                rusqlite::params![id, format!("https://{host}"), format!("Page {i}"), ip, run, i],
            )
            .unwrap();
        }
        tx.commit().unwrap();
        let ids: Vec<i64> = (1..=10_000).collect();
        let cases = [
            (View::Live, "", CopyWhat::Urls, Selection::All),
            (View::Live, "status:2xx tech:nginx", CopyWhat::Urls, Selection::All),
            (View::Live, "", CopyWhat::Urls, Selection::Ids(ids.clone())),
            (View::Live, "", CopyWhat::Ips, Selection::Except(ids[..100].to_vec())),
            (View::Resolved, "", CopyWhat::Hosts, Selection::Ids(ids.clone())),
            (View::Resolved, "ip:203.0.0.0/16", CopyWhat::Ips, Selection::All),
            (View::Subdomains, "source:crtsh", CopyWhat::Hosts, Selection::All),
        ];
        for (view, f, what, sel) in cases {
            let mut times = Vec::new();
            let mut n = 0;
            for _ in 0..10 {
                let t = std::time::Instant::now();
                n = copy(&db.conn, view, f, what, &sel, None).unwrap().count;
                times.push(t.elapsed());
            }
            times.sort();
            let worst = times[9];
            println!("{view:?} {f:?} {what:?}: {n} values, worst of 10 {worst:?}");
            assert!(n >= 9_900, "{view:?} {f:?} copied {n}");
            assert!(worst.as_millis() < 500, "{view:?} {f:?} {what:?}: {worst:?}");
        }
    }
}
