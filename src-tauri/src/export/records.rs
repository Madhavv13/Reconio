//! What an export holds per row (PRD §14): the columns of each preset and the cell values.
//!
//! The row types come from `results`, so an export holds exactly what the views show. The
//! program profile, rules, headers and handle are not in the engagement tables these rows are
//! read from, and no column here refers to them (ENG-09, ENG-10).

use super::Preset;
use crate::results::{Rows, View};
use serde::Serialize;

/// One value of a row. JSON writes it as its own type; the text formats write its text.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Cell {
    Null,
    Bool(bool),
    Int(i64),
    Text(String),
    List(Vec<String>),
}

impl Cell {
    fn text(s: impl Into<String>) -> Cell {
        Cell::Text(s.into())
    }
    fn opt(s: &Option<String>) -> Cell {
        s.clone().map_or(Cell::Null, Cell::Text)
    }
    fn opt_int(n: Option<i64>) -> Cell {
        n.map_or(Cell::Null, Cell::Int)
    }
    fn time(secs: i64) -> Cell {
        Cell::Text(rfc3339(secs))
    }
}

const SUBDOMAIN_COLUMNS: &[&str] = &["host", "sources", "resolved", "wildcard", "third_party", "first_seen", "last_seen"];
const RESOLVED_COLUMNS: &[&str] = &["host", "a", "aaaa", "cname", "third_party", "first_seen"];
const LIVE_COLUMNS: &[&str] =
    &["url", "host", "status", "title", "tech", "server", "ip", "content_length", "response_ms", "cdn", "content_type", "location", "error"];

/// The columns a preset writes for a view. The three lists have one; Full CSV has them all.
pub fn columns(view: View, preset: Preset) -> &'static [&'static str] {
    match (preset, view) {
        (Preset::Hosts, _) => &["host"],
        (Preset::Urls | Preset::Nuclei, _) => &["url"],
        (Preset::Csv, View::Subdomains) => SUBDOMAIN_COLUMNS,
        (Preset::Csv, View::Resolved) => RESOLVED_COLUMNS,
        (Preset::Csv, View::Live) => LIVE_COLUMNS,
    }
}

/// The cells of every row of a chunk, in `columns` order.
pub fn cells(rows: &Rows, preset: Preset) -> Vec<Vec<Cell>> {
    match (rows, preset) {
        (Rows::Subdomains(v), Preset::Csv) => v
            .iter()
            .map(|r| {
                vec![
                    Cell::text(&r.host),
                    Cell::List(r.sources.clone()),
                    Cell::Bool(r.resolved),
                    Cell::Bool(r.wildcard),
                    Cell::opt(&r.third_party),
                    Cell::time(r.first_seen_at),
                    Cell::time(r.last_seen_at),
                ]
            })
            .collect(),
        (Rows::Resolved(v), Preset::Csv) => v
            .iter()
            .map(|r| {
                vec![
                    Cell::text(&r.host),
                    Cell::List(r.a.clone()),
                    Cell::List(r.aaaa.clone()),
                    Cell::List(r.cname.clone()),
                    Cell::opt(&r.third_party),
                    Cell::time(r.first_seen_at),
                ]
            })
            .collect(),
        (Rows::Live(v), Preset::Csv) => v
            .iter()
            .map(|r| {
                vec![
                    Cell::text(canonical_url(&r.url)),
                    Cell::text(&r.host),
                    Cell::opt_int(r.status.map(i64::from)),
                    Cell::opt(&r.title),
                    Cell::List(r.tech.clone()),
                    Cell::opt(&r.server),
                    Cell::opt(&r.ip),
                    Cell::opt_int(r.length),
                    Cell::opt_int(r.time_ms),
                    Cell::opt(&r.cdn),
                    Cell::opt(&r.content_type),
                    Cell::opt(&r.location),
                    Cell::opt(&r.error),
                ]
            })
            .collect(),
        (_, Preset::Hosts) => host_names(rows).into_iter().map(|h| vec![Cell::text(h)]).collect(),
        // URL lists only exist for Live hosts (`Spec::check`); the other views have no URLs.
        (Rows::Live(v), Preset::Urls | Preset::Nuclei) => v.iter().map(|r| vec![Cell::text(canonical_url(&r.url))]).collect(),
        (_, Preset::Urls | Preset::Nuclei) => Vec::new(),
    }
}

fn host_names(rows: &Rows) -> Vec<&str> {
    match rows {
        Rows::Subdomains(v) => v.iter().map(|r| r.host.as_str()).collect(),
        Rows::Resolved(v) => v.iter().map(|r| r.host.as_str()).collect(),
        Rows::Live(v) => v.iter().map(|r| r.host.as_str()).collect(),
    }
}

/// `scheme://host:port` with the default port left out (PRD §14). A path or query stays.
pub fn canonical_url(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else { return url.to_string() };
    let default = match scheme.to_ascii_lowercase().as_str() {
        "http" => ":80",
        "https" => ":443",
        _ => return url.to_string(),
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    match authority.strip_suffix(default) {
        Some(host) if !host.is_empty() => format!("{scheme}://{host}{tail}"),
        _ => url.to_string(),
    }
}

/// A Unix time as `2026-11-14T14:44:02Z` (UTC).
pub fn rfc3339(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Days since 1970-01-01 to a calendar date (Howard Hinnant's civil_from_days).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}
