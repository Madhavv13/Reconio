//! httpx adapter: probe stage (§11.2). Input: resolved hostnames on stdin. Redirects are never
//! followed; `location` is recorded. With `-probe`, failed probes are printed too, as
//! `failed: true` with an `error` string. `host` is the hostname and `host_ip` the IP
//! (checked on 1.12.0, 2026-11-23).

use super::{ParseStats, clean_host, object, str_field, str_list};
use crate::pipeline::profile::Profile;
use std::net::IpAddr;

pub const MIN: super::Version = (1, 6, 0);
pub const MAX: super::Version = (2, 0, 0);
const KNOWN: &[&str] = &[
    "timestamp",
    "port",
    "url",
    "input",
    "location",
    "title",
    "scheme",
    "webserver",
    "content_type",
    "method",
    "host",
    "host_ip",
    "path",
    "time",
    "a",
    "aaaa",
    "cname",
    "tech",
    "words",
    "lines",
    "status_code",
    "content_length",
    "failed",
    "error",
    "knowledgebase",
    "cdn",
    "cdn_name",
    "cdn_type",
    "resolvers",
    "final_url",
    "chain_status_codes",
    "body_preview",
    "hash",
    "jarm",
    "tls",
    "http2",
    "pipeline",
    "vhost",
    "favicon",
    // Seen on real hosts with 1.12.0 (2026-11-23): CPE identification of the server software.
    "cpe",
];

pub fn supports(version: &str) -> bool {
    super::in_range(version, MIN, MAX)
}

/// The program's rate cap lowers the profile's rate (`-rl`, or `-rlm` for a per-minute cap) and each
/// of its headers is one `-H` argument followed by one `Name: value` argument, so a value is never
/// parsed as a flag or by a shell (ENG-10). The names and values were checked when they were saved.
pub fn args(p: &Profile) -> Vec<String> {
    let mut a: Vec<String> = ["-silent", "-json", "-probe", "-sc", "-title", "-server", "-td", "-ct", "-cl", "-rt", "-ip", "-cdn", "-location", "-ob", "-p"]
        .map(String::from)
        .into();
    a.extend([p.ports(), "-r".into(), p.resolvers.join(","), "-t".into(), p.probe.threads.to_string()]);
    a.extend(p.program.rate(p.probe.rate).flags());
    a.extend(["-timeout".into(), p.probe.timeout.to_string()]);
    for h in &p.program.headers {
        a.extend(["-H".into(), format!("{}: {}", h.name, h.value)]);
    }
    a
}

pub fn display_args(p: &Profile) -> Vec<String> {
    let mut a = args(p);
    if let Some(i) = a.iter().position(|x| x == "-r") {
        a[i + 1] = format!("<resolvers, {}>", p.resolvers.len());
    }
    a.extend(["-duc".into(), "-nc".into()]);
    a
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    /// The hostname that was probed (the stdin line).
    pub input: String,
    pub host: String,
    /// Normalized: default ports and a bare `/` path removed.
    pub url: String,
    pub scheme: String,
    pub port: u16,
    pub status: Option<u16>,
    pub title: Option<String>,
    pub web_server: Option<String>,
    pub content_type: Option<String>,
    pub content_length: Option<i64>,
    pub response_ms: Option<i64>,
    pub tech: Vec<String>,
    pub ip: Option<IpAddr>,
    pub cdn: Option<String>,
    pub location: Option<String>,
    /// Set for a failed probe: timeout, refused, reset, tls, dns or error.
    pub error: Option<String>,
}

/// `150.0639ms`, `1.2s`, `0s` → whole milliseconds.
fn parse_ms(t: &str) -> Option<i64> {
    let t = t.trim();
    if let Some(v) = t.strip_suffix("ms") {
        return v.parse::<f64>().ok().map(|x| x.round() as i64);
    }
    if let Some(v) = t.strip_suffix('s') {
        return v.parse::<f64>().ok().map(|x| (x * 1000.0).round() as i64);
    }
    None
}

/// httpx error text → a short class for the error column.
pub fn error_class(e: &str) -> &'static str {
    let e = e.to_ascii_lowercase();
    if e.contains("timeout") || e.contains("deadline") {
        "timeout"
    } else if e.contains("refused") {
        "refused"
    } else if e.contains("reset") {
        "reset"
    } else if e.contains("tls") || e.contains("certificate") || e.contains("handshake") {
        "tls"
    } else if e.contains("no address") || e.contains("no such host") {
        "dns"
    } else {
        "error"
    }
}

/// Splits `scheme://host[:port][/path]`.
fn split_url(url: &str) -> Option<(String, String, Option<u16>, String)> {
    let (scheme, rest) = url.split_once("://")?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if !h.ends_with(']') || authority.starts_with('[') => match p.parse::<u16>() {
            Ok(n) => (h.to_string(), Some(n)),
            Err(_) => (authority.to_string(), None),
        },
        _ => (authority.to_string(), None),
    };
    Some((scheme.to_ascii_lowercase(), host, port, path.to_string()))
}

pub fn default_port(scheme: &str) -> u16 {
    if scheme == "https" { 443 } else { 80 }
}

/// `http://example.com:80/` → `http://example.com`.
pub fn normalize_url(url: &str) -> String {
    let Some((scheme, host, port, path)) = split_url(url) else { return url.to_string() };
    let port = port.filter(|p| *p != default_port(&scheme)).map(|p| format!(":{p}")).unwrap_or_default();
    let path = if path == "/" { String::new() } else { path };
    format!("{scheme}://{}{port}{path}", host.to_ascii_lowercase())
}

/// The host a `Location` header points to, or None for a relative redirect.
pub fn location_host(location: &str) -> Option<String> {
    let (_, host, _, _) = split_url(location.trim())?;
    let h = clean_host(host.trim_start_matches('[').trim_end_matches(']'));
    (!h.is_empty()).then_some(h)
}

pub fn parse(line: &str, stats: &mut ParseStats) -> Option<Response> {
    let o = object(line, stats)?;
    stats.note_unknown(&o, KNOWN);
    let (Some(raw_url), Some(input)) = (str_field(&o, "url"), str_field(&o, "input")) else {
        stats.failures += 1;
        return None;
    };
    let Some((scheme, url_host, url_port, _)) = split_url(&raw_url) else {
        stats.failures += 1;
        return None;
    };
    let failed = o.get("failed").and_then(|v| v.as_bool()).unwrap_or(false);
    let port = str_field(&o, "port").and_then(|p| p.parse().ok()).or(url_port).unwrap_or_else(|| default_port(&scheme));
    let status = o.get("status_code").and_then(|v| v.as_u64()).filter(|s| *s > 0).map(|s| s as u16);
    let cdn = match o.get("cdn") {
        Some(serde_json::Value::Bool(true)) => Some(str_field(&o, "cdn_name").unwrap_or_else(|| "cdn".into())),
        _ => None,
    };
    let error = if failed || status.is_none() { Some(error_class(&str_field(&o, "error").unwrap_or_default()).to_string()) } else { None };
    Some(Response {
        input: clean_host(&input),
        host: str_field(&o, "host").map(|h| clean_host(&h)).unwrap_or_else(|| clean_host(&url_host)),
        url: normalize_url(&raw_url),
        scheme,
        port,
        status,
        title: str_field(&o, "title"),
        web_server: str_field(&o, "webserver"),
        content_type: str_field(&o, "content_type"),
        content_length: o.get("content_length").and_then(|v| v.as_i64()),
        response_ms: str_field(&o, "time").and_then(|t| parse_ms(&t)),
        tech: str_list(&o, "tech"),
        ip: str_field(&o, "host_ip").and_then(|s| s.parse().ok()),
        cdn,
        location: str_field(&o, "location"),
        error,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::program::{Header, ProgramProfile, ProgramRules, RateUnit};

    fn all(text: &str) -> (Vec<Response>, ParseStats) {
        let mut st = ParseStats::default();
        let r = text.lines().filter_map(|l| parse(l, &mut st)).collect();
        (r, st)
    }

    #[test]
    fn parses_recorded_output() {
        let (r, st) = all(include_str!("../../../tests/fixtures/httpx/probe-1.12.0.ndjson"));
        assert_eq!((st.failures, st.unknown.len()), (0, 0), "{st:?}");
        let redirect = r.iter().find(|x| x.status == Some(301)).unwrap();
        assert_eq!(redirect.location.as_deref(), Some("/admin/"));
        assert_eq!(location_host("/admin/"), None);
        let ok = r.iter().find(|x| x.status == Some(200)).unwrap();
        assert_eq!(ok.title.as_deref(), Some("Acme Test"));
        assert_eq!(ok.url, "http://127.0.0.1:18080");
        assert!(ok.error.is_none());
    }

    #[test]
    fn hostname_and_cdn_fields() {
        let (r, st) = all(include_str!("../../../tests/fixtures/httpx/probe-hostname-1.12.0.ndjson"));
        assert_eq!((st.failures, st.unknown.len()), (0, 0), "{st:?}");
        let https = r.iter().find(|x| x.scheme == "https").unwrap();
        assert_eq!(https.host, "example.com");
        assert_eq!(https.url, "https://example.com", "default port removed");
        assert_eq!(https.port, 443);
        assert_eq!(https.cdn.as_deref(), Some("cloudflare"));
        assert!(https.ip.is_some() && https.response_ms.is_some());
    }

    #[test]
    fn failed_probes_carry_an_error_class() {
        let (r, _) = all(include_str!("../../../tests/fixtures/httpx/probe-ports-1.12.0.ndjson"));
        let refused = r.iter().find(|x| x.url.ends_with(":18099") && x.input == "127.0.0.1").unwrap();
        assert_eq!(refused.error.as_deref(), Some("refused"));
        assert_eq!(refused.status, None);
        assert!(r.iter().any(|x| x.error.as_deref() == Some("dns")));
    }

    #[test]
    fn urls_and_redirects() {
        assert_eq!(normalize_url("HTTP://Example.com:80/"), "http://example.com");
        assert_eq!(normalize_url("https://a.example:8443/x"), "https://a.example:8443/x");
        assert_eq!(location_host("https://login.partner.example/sso?r=1"), Some("login.partner.example".into()));
        assert_eq!(location_host("//cdn.example/x"), None);
        assert_eq!(parse_ms("150.0639ms"), Some(150));
        assert_eq!(parse_ms("1.5s"), Some(1500));
    }

    /// Thorough (httpx 100/s) with the program's rules, resolved as a run does when it starts.
    fn with_program(cap: Option<u32>, unit: RateUnit, handle: Option<&str>, ua: Option<&str>, headers: &[(&str, &str)]) -> Profile {
        let mut p = Profile::build(crate::pipeline::ProfileName::Thorough, &crate::settings::Settings::default());
        assert_eq!(p.probe.rate, 100);
        let input = ProgramProfile {
            handle: handle.map(Into::into),
            rate_cap: cap,
            rate_unit: unit,
            user_agent: ua.map(Into::into),
            headers: headers.iter().map(|(n, v)| Header { name: n.to_string(), value: v.to_string() }).collect(),
            ..Default::default()
        };
        p.program = ProgramRules::resolve(&input).unwrap();
        p
    }

    fn pair<'a>(a: &'a [String], flag: &str) -> Vec<&'a str> {
        a.windows(2).filter(|w| w[0] == flag).map(|w| w[1].as_str()).collect()
    }

    #[test]
    fn a_per_second_cap_below_the_profile_gives_rl_with_the_cap() {
        let a = args(&with_program(Some(10), RateUnit::Second, None, None, &[]));
        assert_eq!(pair(&a, "-rl"), ["10"], "cap 10 and Thorough 100 give -rl 10");
        assert!(!a.contains(&"-rlm".to_string()));
    }

    #[test]
    fn a_cap_above_the_profile_changes_nothing() {
        let capped = args(&with_program(Some(500), RateUnit::Second, None, None, &[]));
        let plain = args(&Profile::build(crate::pipeline::ProfileName::Thorough, &crate::settings::Settings::default()));
        assert_eq!(capped, plain, "arguments are identical to a run with no program rules");
        assert_eq!(pair(&capped, "-rl"), ["100"]);
    }

    #[test]
    fn a_per_minute_cap_gives_rlm_and_no_conflicting_rl() {
        let a = args(&with_program(Some(30), RateUnit::Minute, None, None, &[]));
        assert_eq!(pair(&a, "-rlm"), ["30"]);
        assert!(!a.contains(&"-rl".to_string()), "{a:?}");
        // 6,000 a minute is 100 a second: not lower than the profile, so the profile's -rl stays.
        let high = args(&with_program(Some(6_000), RateUnit::Minute, None, None, &[]));
        assert_eq!(pair(&high, "-rl"), ["100"]);
        assert!(!high.contains(&"-rlm".to_string()));
    }

    #[test]
    fn each_header_is_one_h_argument_with_the_handle_replaced() {
        let p = with_program(None, RateUnit::Second, Some("pentester"), None, &[("X-Intigriti-Username", "{handle}"), ("X-Bug-Bounty", "h1-{handle}")]);
        let a = args(&p);
        assert_eq!(pair(&a, "-H"), ["X-Intigriti-Username: pentester", "X-Bug-Bounty: h1-pentester"]);
        // Name and value travel together as one argument, right after -H, so a value is never a flag.
        let i = a.iter().position(|x| x == "-H").unwrap();
        assert_eq!(a[i + 1], "X-Intigriti-Username: pentester");
        assert_eq!(a.iter().filter(|x| x.as_str() == "-H").count(), 2);
        assert!(!a.iter().any(|x| x.contains("{handle}")));
    }

    #[test]
    fn the_user_agent_is_sent_as_a_header() {
        let a = args(&with_program(None, RateUnit::Second, Some("me"), Some("Infomaniak-YWH-Bugbounty/{handle}"), &[("X-A", "1")]));
        assert_eq!(pair(&a, "-H"), ["User-Agent: Infomaniak-YWH-Bugbounty/me", "X-A: 1"]);
    }

    #[test]
    fn a_header_value_that_looks_like_a_flag_stays_one_argument() {
        // The supervisor refuses update and proxy flags in any argument (RUN-14). A header travels
        // as "Name: value", so it starts with a name and can never be one of those flags.
        let a = args(&with_program(None, RateUnit::Second, None, None, &[("X-A", "-proxy http://evil.example"), ("X-B", "-up")]));
        assert_eq!(pair(&a, "-H"), ["X-A: -proxy http://evil.example", "X-B: -up"]);
        assert!(crate::supervisor::final_args(&a).is_ok());
    }

    #[test]
    fn never_follows_redirects() {
        let p = Profile::build(crate::pipeline::ProfileName::Default, &crate::settings::Settings::default());
        let a = display_args(&p);
        assert!(!a.iter().any(|x| x == "-fr" || x == "-follow-redirects" || x == "-fhr"));
        assert!(a.contains(&"-probe".to_string()) && a.contains(&"80,443".to_string()));
    }
}
