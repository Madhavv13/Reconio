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
            rusqlite::params![
                id,
                format!("https://{host}"),
                [200, 301, 403, 404, 500][i % 5],
                format!("Page {i}"),
                format!("203.0.{}.{}", (i / 250) % 250, i % 250 + 1),
                run,
                i as i64
            ],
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
                let page =
                    query(&reader.conn, &ResultsQuery { view, sort: sort.map(|(col, desc)| Sort { col, desc }), filter: f.into(), offset, limit: 200, as_of })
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
