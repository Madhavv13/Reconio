//! subfinder adapter: enumerate stage (§11.2). Input: one root domain on stdin.

use super::{ParseStats, object, str_field, str_list, valid_host};
use crate::pipeline::profile::Profile;
use std::path::Path;

pub const MIN: super::Version = (2, 6, 0);
pub const MAX: super::Version = (3, 0, 0);
const KNOWN: &[&str] = &["host", "input", "sources", "source", "ip", "timestamp"];

pub fn supports(version: &str) -> bool {
    super::in_range(version, MIN, MAX)
}

/// `-config` and `-pc` point to Reconio's own temporary files, so a subfinder setup in the
/// user's profile folder never changes a run, and API keys never appear in arguments.
pub fn args(p: &Profile, config: &Path, provider_config: &Path) -> Vec<String> {
    let mut a: Vec<String> = vec!["-silent".into(), "-json".into(), "-cs".into()];
    a.extend(["-config".into(), config.display().to_string(), "-pc".into(), provider_config.display().to_string()]);
    if p.enumerate.all {
        a.push("-all".into());
    }
    a.extend(["-t".into(), p.enumerate.threads.to_string(), "-timeout".into(), p.enumerate.timeout.to_string()]);
    if p.enumerate.rate > 0 {
        a.extend(["-rl".into(), p.enumerate.rate.to_string()]);
    }
    a
}

/// The arguments as run details show them (RUN-11): temporary paths replaced by placeholders.
pub fn display_args(p: &Profile) -> Vec<String> {
    let mut a = args(p, Path::new("<temp config>"), Path::new("<temp provider config>"));
    a.extend(["-duc".into(), "-nc".into()]);
    a
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub host: String,
    pub sources: Vec<String>,
}

pub fn parse(line: &str, stats: &mut ParseStats) -> Option<Found> {
    let o = object(line, stats)?;
    stats.note_unknown(&o, KNOWN);
    // A name that is not a valid hostname is a parse failure and goes no further (`valid_host`).
    let Some(host) = str_field(&o, "host").and_then(|h| valid_host(&h)) else {
        stats.failures += 1;
        return None;
    };
    let mut sources = str_list(&o, "sources");
    if sources.is_empty() {
        sources = str_list(&o, "source");
    }
    Some(Found { host, sources })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_recorded_output() {
        let text = include_str!("../../../tests/fixtures/subfinder/enum-1.17.0.ndjson");
        let mut st = ParseStats::default();
        let found: Vec<_> = text.lines().filter_map(|l| parse(l, &mut st)).collect();
        assert_eq!(found.len(), 150);
        assert_eq!((st.failures, st.unknown.len()), (0, 0), "{st:?}");
        assert!(found.iter().all(|f| f.host.ends_with(".example.com") && !f.sources.is_empty()));
    }

    #[test]
    fn names_that_are_not_hostnames_are_parse_failures() {
        let mut st = ParseStats::default();
        let long = "a".repeat(64);
        for bad in ["evil.com/.acme.example", "a\\\\b.acme.example", "x@acme.example", "a b.acme.example", "*.acme.example", "a.acme.example\\u0007", &long] {
            assert!(parse(&format!(r#"{{"host":"{bad}","input":"acme.example","sources":["x"]}}"#), &mut st).is_none(), "{bad}");
        }
        assert_eq!(st.failures, 7);
        let f = parse(r#"{"host":"WWW.Acme.Example.","input":"acme.example","sources":["x"]}"#, &mut st).unwrap();
        assert_eq!(f.host, "www.acme.example");
    }

    #[test]
    fn arguments() {
        let s = crate::settings::Settings::default();
        let p = Profile::build(crate::pipeline::ProfileName::Thorough, &s);
        let a = display_args(&p).join(" ");
        assert!(a.contains("-pc <temp provider config>") && a.contains("-all") && a.contains("-duc"), "{a}");
        assert!(!a.contains("-rl"), "subfinder rate limit 0 means no -rl");
    }
}
