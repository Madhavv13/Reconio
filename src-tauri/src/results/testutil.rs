//! Seeded engagement databases for the tests of `results` and `export`.

use crate::pipeline::RunState;
use crate::pipeline::store::{HttpRow, RunDb};
use std::net::IpAddr;

pub const A: &str = "https://a.acme.example";
pub const B: &str = "https://b.acme.example";
pub const B8080: &str = "http://b.acme.example:8080";

pub fn db() -> (tempfile::TempDir, RunDb) {
    let dir = tempfile::tempdir().unwrap();
    let d = RunDb::open(dir.path()).unwrap();
    (dir, d)
}

pub fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

pub fn http<'a>(host: &'a str, url: &'a str, status: Option<u16>, title: Option<&'a str>, len: Option<i64>) -> HttpRow<'a> {
    HttpRow {
        host,
        url,
        scheme: "https",
        port: 443,
        status,
        title,
        web_server: Some("nginx"),
        content_type: None,
        content_length: len,
        response_ms: Some(120),
        tech: &[],
        ip: Some(ip("203.0.113.5")),
        cdn: None,
        location: None,
        error: if status.is_none() { Some("timeout") } else { None },
    }
}

/// Three hosts: a and b resolved, c not; w a wildcard answer; a and b probed.
pub fn seed(db: &RunDb) -> i64 {
    let run = db.create_run("{\"name\":\"default\"}", RunState::Running).unwrap();
    let c = &db.conn;
    for h in ["a.acme.example", "b.acme.example", "c.acme.example", "w.dev.acme.example"] {
        RunDb::upsert_subdomain(c, run, h, "acme.example", &["crtsh".into()], false).unwrap();
    }
    RunDb::upsert_subdomain(c, run, "a.acme.example", "acme.example", &["github".into()], false).unwrap();
    RunDb::set_resolved(c, run, "a.acme.example", "acme.example", &[ip("203.0.113.5")], &[], &[], false).unwrap();
    RunDb::set_resolved(c, run, "b.acme.example", "acme.example", &[ip("203.0.113.9")], &[ip("2001:db8::1")], &["b.cdn.example".into()], false).unwrap();
    RunDb::set_resolved(c, run, "w.dev.acme.example", "acme.example", &[ip("198.51.100.1")], &[], &[], true).unwrap();
    assert!(RunDb::upsert_http(c, run, &http("a.acme.example", A, Some(200), Some("Home"), Some(512))).unwrap());
    assert!(RunDb::upsert_http(c, run, &http("b.acme.example", B, Some(403), None, Some(90))).unwrap());
    assert!(RunDb::upsert_http(c, run, &http("b.acme.example", B8080, None, None, None)).unwrap());
    run
}

/// The seed, plus tech, CDN and a third-party host to filter on.
pub fn seed_more(db: &RunDb) {
    seed(db);
    db.conn
        .execute_batch(
            r#"UPDATE http_service SET tech = '["Nginx","React"]', cdn = 'cloudflare' WHERE url = 'https://a.acme.example';
               UPDATE http_service SET tech = '["Apache"]', title = 'Default Page' WHERE url = 'https://b.acme.example';
               UPDATE http_service SET scheme = 'http', port = 8080 WHERE url = 'http://b.acme.example:8080';
               UPDATE subdomain SET third_party = 'Shopify', probe_decision = 'held' WHERE host = 'b.acme.example';"#,
        )
        .unwrap();
}
