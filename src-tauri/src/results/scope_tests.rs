//! Visibility, hiding by scope and snapshots (EXP-01, SCOPE-07, SCOPE-10, RES-10): one definition
//! of "visible" serves the views, the counts, copy and export.

use super::copy::{CopyWhat, Selection, copy};
use super::hidden::recompute;
use super::testutil::*;
use super::*;
use crate::export::{self, Context, Format, Preset, Spec};
use crate::pipeline::RunState;
use crate::pipeline::store::RunDb;
use crate::scope::{Effect, Rule};

fn rules(ins: &[&str], outs: &[&str]) -> Vec<Rule> {
    ins.iter().map(|r| Rule::from_input(r, Effect::In).unwrap()).chain(outs.iter().map(|r| Rule::from_input(r, Effect::Out).unwrap())).collect()
}

fn q(view: View) -> ResultsQuery {
    ResultsQuery { view, sort: None, filter: String::new(), offset: 0, limit: 100, as_of: None }
}

fn hosts_of(p: &ResultsPage) -> Vec<String> {
    match &p.rows {
        Rows::Subdomains(r) => r.iter().map(|x| x.host.clone()).collect(),
        Rows::Resolved(r) => r.iter().map(|x| x.host.clone()).collect(),
        Rows::Live(r) => r.iter().map(|x| x.host.clone()).collect(),
    }
}

fn export_spec(view: View, preset: Preset, format: Format) -> Spec {
    Spec { view, filter: String::new(), preset, format, as_of: None }
}

fn export_text(c: &Connection, spec: &Spec) -> (String, u32) {
    let mut out = Vec::new();
    let n = export::write(c, spec, &Context { engagement: "e".into(), exported_at: 0 }, &mut out).unwrap();
    (String::from_utf8(out).unwrap(), n)
}

/// A pending host is in the views with its tag, and in neither copy nor export. The counts say how
/// many there are, so the export screen can say "N pending hosts not included".
#[test]
fn pending_hosts_are_shown_but_never_copied_or_exported() {
    let (_d, db) = db();
    seed_more(&db);
    let c = &db.conn;
    c.execute("UPDATE subdomain SET scope_state = 'pending' WHERE host = 'b.acme.example'", []).unwrap();

    // The views keep the host, tagged, so the user can decide.
    let sub = query(c, &q(View::Subdomains)).unwrap();
    assert_eq!(sub.total, 4);
    let Rows::Subdomains(r) = &sub.rows else { unreachable!() };
    assert_eq!(r.iter().filter(|x| x.pending).map(|x| x.host.as_str()).collect::<Vec<_>>(), ["b.acme.example"]);
    assert_eq!((query(c, &q(View::Resolved)).unwrap().total, query(c, &q(View::Live)).unwrap().total), (2, 3));
    let counts = counts(c).unwrap();
    assert_eq!((counts.subdomains, counts.pending, counts.hidden), (4, 1, 0));

    // Copy and export leave it out, in every view.
    let all = Selection::All;
    assert_eq!(copy(c, View::Subdomains, "", CopyWhat::Hosts, &all, None).unwrap().text, "a.acme.example\nc.acme.example\nw.dev.acme.example");
    assert_eq!(copy(c, View::Live, "", CopyWhat::Urls, &all, None).unwrap().text, A);
    assert_eq!(copy(c, View::Resolved, "", CopyWhat::Ips, &all, None).unwrap().text, "203.0.113.5");
    let (txt, n) = export_text(c, &export_spec(View::Live, Preset::Urls, Format::Txt));
    assert_eq!((txt.as_str(), n), ("https://a.acme.example\n", 1));

    // EXP-01: the export holds the view's rows less its pending rows, and the preview says so.
    let ctx = Context { engagement: "e".into(), exported_at: 0 };
    for (view, shown, kept) in [(View::Subdomains, 4, 3), (View::Resolved, 2, 1), (View::Live, 3, 1)] {
        let preview = export::preview(c, &export_spec(view, Preset::Csv, Format::Csv), &ctx).unwrap();
        assert_eq!(query(c, &q(view)).unwrap().total, shown, "{view:?}");
        assert_eq!(preview.records, kept, "{view:?}");
        assert_eq!(preview.pending, 1, "{view:?}");
    }
}

/// SCOPE-07: a scope change hides stored hosts that are now out of scope, and shows them again when
/// they are back in. Views, counts, copy and export all leave hidden hosts out.
#[test]
fn a_scope_change_hides_and_restores_stored_hosts() {
    let (_d, db) = db();
    seed_more(&db);
    let c = &db.conn;
    let live_before = query(c, &q(View::Live)).unwrap().total;
    assert_eq!(live_before, 3);

    // b.acme.example (two URLs, resolved) and w.dev.acme.example are now out of scope.
    let now = rules(&["*.acme.example", "acme.example"], &["b.acme.example", "*.dev.acme.example"]);
    let impact = recompute(c, &now).unwrap();
    assert_eq!((impact.newly_hidden, impact.shown_again, impact.hidden), (2, 0, 2));
    let flags: Vec<(String, bool)> = c
        .prepare("SELECT host, hidden_by_scope FROM subdomain ORDER BY host")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(flags.iter().filter(|(_, h)| *h).map(|(h, _)| h.as_str()).collect::<Vec<_>>(), ["b.acme.example", "w.dev.acme.example"]);

    // Views and counts.
    let sub = query(c, &q(View::Subdomains)).unwrap();
    assert_eq!((hosts_of(&sub), sub.total, sub.hidden), (vec!["a.acme.example".to_string(), "c.acme.example".to_string()], 2, 2));
    let live = query(c, &q(View::Live)).unwrap();
    assert_eq!((hosts_of(&live), live.hidden), (vec!["a.acme.example".to_string()], 2), "both of b's URLs are hidden with it");
    let resolved = query(c, &q(View::Resolved)).unwrap();
    assert_eq!((hosts_of(&resolved), resolved.hidden), (vec!["a.acme.example".to_string()], 1), "the wildcard answer was never in Resolved");
    let counts = counts(c).unwrap();
    assert_eq!((counts.subdomains, counts.resolved, counts.live, counts.hidden), (2, 1, 1, 2));
    // A filter still counts the hidden host out of both totals.
    let f = query(c, &ResultsQuery { filter: "b.acme".into(), ..q(View::Live) }).unwrap();
    assert_eq!((f.total, f.unfiltered), (0, 1));

    // The inspector says the host is gone, as it does for a removed one.
    let id = c.query_row("SELECT id FROM subdomain WHERE host = 'b.acme.example'", [], |r| r.get(0)).unwrap();
    assert!(matches!(host(c, id).unwrap_err().code, ErrorCode::NotFound));

    // Copy and export.
    let all = Selection::All;
    assert_eq!(copy(c, View::Live, "", CopyWhat::Urls, &all, None).unwrap().text, A);
    assert_eq!(copy(c, View::Subdomains, "", CopyWhat::Hosts, &all, None).unwrap().count, 2);
    for (view, preset, expect) in
        [(View::Live, Preset::Urls, 1), (View::Live, Preset::Hosts, 1), (View::Subdomains, Preset::Csv, 2), (View::Resolved, Preset::Hosts, 1)]
    {
        let (text, n) = export_text(c, &export_spec(view, preset, if preset == Preset::Csv { Format::Csv } else { Format::Txt }));
        assert_eq!(n, expect, "{view:?} {preset:?}: {text}");
        assert!(!text.contains("b.acme.example") && !text.contains("w.dev"), "{text}");
    }

    // Running it again changes nothing; widening the scope shows the hosts again.
    assert_eq!(recompute(c, &now).unwrap(), super::hidden::Impact { newly_hidden: 0, shown_again: 0, hidden: 2 });
    let wide = rules(&["*.acme.example", "acme.example"], &[]);
    let impact = recompute(c, &wide).unwrap();
    assert_eq!((impact.newly_hidden, impact.shown_again, impact.hidden), (0, 2, 0));
    assert_eq!(query(c, &q(View::Live)).unwrap().total, 3);
    assert_eq!(counts_hidden(c), 0);
}

fn counts_hidden(c: &Connection) -> u32 {
    counts(c).unwrap().hidden
}

/// Hosts are decided like a run decides them: by name, and by their latest resolved addresses.
#[test]
fn hiding_looks_at_addresses_as_well_as_names() {
    let (_d, db) = db();
    seed(&db);
    let c = &db.conn;
    // a resolves to 203.0.113.5 and b to 203.0.113.9; only 203.0.113.0/28 is in scope, with b's address out.
    let now = rules(&["203.0.113.0/24", "*.acme.example"], &["203.0.113.9"]);
    let impact = recompute(c, &now).unwrap();
    assert_eq!(impact.hidden, 1);
    assert_eq!(hosts_of(&query(c, &q(View::Resolved)).unwrap()), ["a.acme.example"]);
    // With no rules at all nothing is in scope: every host is hidden, and comes back with a rule.
    assert_eq!(recompute(c, &[]).unwrap().hidden, 4);
    assert_eq!(counts(c).unwrap().subdomains, 0);
    assert_eq!(recompute(c, &rules(&["*.acme.example"], &[])).unwrap().hidden, 0);
}

/// RES-10: a snapshot token names its view. The token of one view is refused by the others, and a
/// bare number is not a token.
#[test]
fn a_snapshot_token_is_tied_to_its_view() {
    let (_d, db) = db();
    seed_more(&db);
    let c = &db.conn;
    let live = query(c, &q(View::Live)).unwrap().snapshot;
    for other in [View::Subdomains, View::Resolved] {
        let e = query(c, &ResultsQuery { as_of: Some(live), ..q(other) }).unwrap_err();
        assert!(matches!(e.code, ErrorCode::Invalid), "{other:?}");
        let e = copy(c, other, "", CopyWhat::Hosts, &Selection::All, Some(live)).unwrap_err();
        assert!(matches!(e.code, ErrorCode::Invalid), "{other:?}");
    }
    for bad in [0, -1, 5, 1 << 40] {
        assert!(matches!(query(c, &ResultsQuery { as_of: Some(bad), ..q(View::Live) }).unwrap_err().code, ErrorCode::Invalid), "{bad}");
    }
    // A token fits in a JavaScript number, and its own view takes it.
    assert!(live < 1 << 53);
    assert_eq!(query(c, &ResultsQuery { as_of: Some(live), ..q(View::Live) }).unwrap().total, 3);
    // An export reads the same token, and only for its own view.
    let spec = Spec { as_of: Some(live), ..export_spec(View::Subdomains, Preset::Hosts, Format::Txt) };
    assert!(matches!(spec.pinned(c).unwrap_err().code, ErrorCode::Invalid));
}

/// Ids only grow (schema v4), so a row added after a snapshot is never inside it, even when the
/// highest row was deleted first and SQLite would have handed its id out again.
#[test]
fn a_deleted_last_row_does_not_let_a_new_row_into_an_old_snapshot() {
    let (_d, db) = db();
    let run = db.create_run("{\"name\":\"default\"}", RunState::Running).unwrap();
    for h in ["a", "b", "c"] {
        RunDb::upsert_subdomain(&db.conn, run, &format!("{h}.acme.example"), "acme.example", &[], false).unwrap();
    }
    let first = query(&db.conn, &q(View::Subdomains)).unwrap();
    assert_eq!(first.total, 3);
    // The newest row goes away (out of scope after resolve), and a new one is found.
    RunDb::delete_host(&db.conn, "c.acme.example").unwrap();
    RunDb::upsert_subdomain(&db.conn, run, "d.acme.example", "acme.example", &[], false).unwrap();
    let at_first = query(&db.conn, &ResultsQuery { as_of: Some(first.snapshot), ..q(View::Subdomains) }).unwrap();
    assert_eq!(hosts_of(&at_first), ["a.acme.example", "b.acme.example"], "d is newer than the snapshot and c is gone");
    let ids: Vec<i64> = db.conn.prepare("SELECT id FROM subdomain ORDER BY id").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
    assert_eq!(ids, [1, 2, 4], "the id of the deleted row was not reused");
}

/// The DNS answers a snapshot shows are the latest ones up to the snapshot: a later run's answer
/// changes neither the rows, nor the copied IPs, nor what an `ip:` filter keeps.
#[test]
fn dns_answers_are_cut_at_the_snapshot() {
    let (_d, db) = db();
    let r1 = db.create_run("{\"name\":\"default\"}", RunState::Completed).unwrap();
    let c = &db.conn;
    RunDb::set_resolved(c, r1, "a.acme.example", "acme.example", &[ip("203.0.113.5")], &[], &[], false).unwrap();
    let first = query(c, &q(View::Resolved)).unwrap();
    let r2 = db.create_run("{\"name\":\"default\"}", RunState::Running).unwrap();
    RunDb::set_resolved(c, r2, "a.acme.example", "acme.example", &[ip("203.0.113.77")], &[], &[], false).unwrap();

    let at = |filter: &str| query(c, &ResultsQuery { filter: filter.into(), as_of: Some(first.snapshot), ..q(View::Resolved) }).unwrap();
    let Rows::Resolved(r) = &at("").rows else { unreachable!() };
    assert_eq!(r[0].a, ["203.0.113.5"], "the answer the table showed");
    assert_eq!(at("ip:203.0.113.5").total, 1);
    assert_eq!(at("ip:203.0.113.77").total, 0, "a later answer is not in the snapshot");
    let ips = |as_of| copy(c, View::Resolved, "", CopyWhat::Ips, &Selection::All, as_of).unwrap().text;
    assert_eq!(ips(Some(first.snapshot)), "203.0.113.5");
    assert_eq!(ips(None), "203.0.113.77");
    // The same holds in an export read at the snapshot.
    let spec = Spec { as_of: Some(first.snapshot), ..export_spec(View::Resolved, Preset::Csv, Format::Csv) };
    assert!(export_text(c, &spec).0.contains("203.0.113.5") && !export_text(c, &spec).0.contains("203.0.113.77"));
    // The inspector has no snapshot: it shows the latest.
    assert_eq!(host(c, 1).unwrap().a, ["203.0.113.77"]);
}

/// Sorting by a DNS column puts hosts without a value last in both directions (NULLS LAST).
#[test]
fn dns_sorts_put_empty_values_last() {
    let (_d, db) = db();
    seed_more(&db);
    let c = &db.conn;
    let order = |col, desc| {
        let p = query(c, &ResultsQuery { sort: Some(Sort { col, desc }), ..q(View::Resolved) }).unwrap();
        hosts_of(&p)
    };
    // a has no AAAA or CNAME, b has both.
    assert_eq!(order(SortCol::Aaaa, false), ["b.acme.example", "a.acme.example"]);
    assert_eq!(order(SortCol::Aaaa, true), ["b.acme.example", "a.acme.example"]);
    assert_eq!(order(SortCol::Cname, false), ["b.acme.example", "a.acme.example"]);
    assert_eq!(order(SortCol::A, false), ["a.acme.example", "b.acme.example"]);
    assert_eq!(order(SortCol::A, true), ["b.acme.example", "a.acme.example"]);
}
