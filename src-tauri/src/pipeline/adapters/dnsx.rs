//! dnsx adapter: resolve stage (§11.2). Input: hostnames on stdin. Hosts that do not resolve
//! are absent from the output. `cname` is the full chain, in order (Q11, checked 2026-11-23).
//! Reconio never passes `-wd`: dnsx then prints nothing, and wildcard hosts must be kept and
//! marked instead (§11.2), so wildcard DNS is detected by `pipeline::wildcard`.

use super::{ParseStats, clean_host, object, str_field, str_list, valid_host};
use crate::pipeline::profile::Profile;
use std::net::IpAddr;

pub const MIN: super::Version = (1, 2, 0);
pub const MAX: super::Version = (2, 0, 0);
const KNOWN: &[&str] = &[
    "host",
    "ttl",
    "resolver",
    "a",
    "aaaa",
    "cname",
    "status_code",
    "timestamp",
    "query-time",
    "raw",
    "all",
    "ns",
    "mx",
    "ptr",
    "soa",
    "txt",
    "srv",
    "caa",
    "axfr",
    "has_internal_ips",
    "internal_ips",
    "wildcard",
];

pub fn supports(version: &str) -> bool {
    super::in_range(version, MIN, MAX)
}

pub fn args(p: &Profile) -> Vec<String> {
    vec![
        "-silent".into(),
        "-json".into(),
        "-a".into(),
        "-aaaa".into(),
        "-cname".into(),
        "-or".into(),
        "-r".into(),
        p.resolvers.join(","),
        "-t".into(),
        p.resolve.threads.to_string(),
        "-rl".into(),
        p.resolve.rate.to_string(),
        "-retry".into(),
        p.resolve.retry.to_string(),
    ]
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
pub struct Answer {
    pub host: String,
    pub a: Vec<IpAddr>,
    pub aaaa: Vec<IpAddr>,
    pub cname: Vec<String>,
}

impl Answer {
    pub fn ips(&self) -> Vec<IpAddr> {
        self.a.iter().chain(self.aaaa.iter()).copied().collect()
    }
}

pub fn parse(line: &str, stats: &mut ParseStats) -> Option<Answer> {
    let o = object(line, stats)?;
    stats.note_unknown(&o, KNOWN);
    // A name that is not a valid hostname is a parse failure and goes no further (`valid_host`).
    let Some(host) = str_field(&o, "host").and_then(|h| valid_host(&h)) else {
        stats.failures += 1;
        return None;
    };
    // Every address is canonical, so `::ffff:10.0.0.5` is judged as the IPv4 address it carries.
    let ips = |k: &str| str_list(&o, k).iter().filter_map(|s| s.parse::<IpAddr>().ok()).map(|ip| ip.to_canonical()).collect::<Vec<IpAddr>>();
    // A CNAME target is only compared and shown, never sent to a tool, so one that is not a valid
    // hostname is kept as printed: dropping it would hide a third-party target (SCOPE-11).
    let cname = str_list(&o, "cname").iter().map(|c| valid_host(c).unwrap_or_else(|| clean_host(c))).collect();
    Some(Answer { host, a: ips("a"), aaaa: ips("aaaa"), cname })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_recorded_output_with_full_cname_chain() {
        let text = include_str!("../../../tests/fixtures/dnsx/resolve-1.3.1.ndjson");
        let mut st = ParseStats::default();
        let ans: Vec<_> = text.lines().filter_map(|l| parse(l, &mut st)).collect();
        assert_eq!((st.failures, st.unknown.len()), (0, 0), "{st:?}");
        assert_eq!(ans.len(), 4, "the host that does not resolve is absent");
        let ms = ans.iter().find(|a| a.host == "www.microsoft.com").unwrap();
        assert_eq!(ms.cname, vec!["www.microsoft.com-c-3.edgekey.net", "e13678.dscb.akamaiedge.net"]);
        assert!(!ms.a.is_empty() && !ms.aaaa.is_empty());
    }

    #[test]
    fn counts_drift() {
        let text = include_str!("../../../tests/fixtures/dnsx/drift.ndjson");
        let mut st = ParseStats::default();
        let ans: Vec<_> = text.lines().filter_map(|l| parse(l, &mut st)).collect();
        assert_eq!(ans.len(), 1);
        assert_eq!(st.failures, 2);
        assert!(st.unknown.contains("new_field"));
    }

    #[test]
    fn addresses_are_canonical_and_bad_hosts_are_parse_failures() {
        let mut st = ParseStats::default();
        let a = parse(
            r#"{"host":"A.Acme.Example.","a":["::ffff:10.0.0.5","203.0.113.5"],"aaaa":["::ffff:10.0.0.6"],"cname":["Evil.com/.x.example","Shop.MyShopify.com."]}"#,
            &mut st,
        )
        .unwrap();
        assert_eq!(a.host, "a.acme.example");
        assert_eq!(a.ips(), ["10.0.0.5", "203.0.113.5", "10.0.0.6"].map(|s| s.parse::<IpAddr>().unwrap()));
        assert_eq!(a.cname, ["evil.com/.x.example", "shop.myshopify.com"], "a CNAME target is kept so it can be flagged");
        for bad in [
            "evil.com/.acme.example",
            "a\\\\b.acme.example",
            "x@acme.example",
            "a b.acme.example",
            "a\\u0000.acme.example",
            "*.acme.example",
            "a..acme.example",
        ] {
            assert!(parse(&format!(r#"{{"host":"{bad}","a":["203.0.113.5"]}}"#), &mut st).is_none(), "{bad}");
        }
        assert_eq!(st.failures, 7);
        assert_eq!(parse(r#"{"host":"bücher.example","a":["203.0.113.5"]}"#, &mut st).unwrap().host, "xn--bcher-kva.example");
    }

    #[test]
    fn never_uses_wildcard_flags() {
        let p = Profile::build(crate::pipeline::ProfileName::Default, &crate::settings::Settings::default());
        let a = display_args(&p);
        assert!(!a.iter().any(|x| x == "-wd" || x == "-auto-wildcard"));
        assert!(a.contains(&"<resolvers, 8>".to_string()));
    }
}
