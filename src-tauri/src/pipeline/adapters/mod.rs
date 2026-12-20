//! Tool adapters (PRD §9.6). Each tool has one adapter with a supported version range, an
//! argument builder and a tolerant NDJSON parser. The pipeline only talks to adapters, never to
//! raw flags or raw JSON.

pub mod dnsx;
pub mod httpx;
pub mod subfinder;

use std::collections::BTreeSet;

/// A version as (major, minor, patch).
pub type Version = (u32, u32, u32);

pub fn parse_version(v: &str) -> Option<Version> {
    let mut it = v.trim().trim_start_matches('v').split('.').map(|p| {
        let digits: String = p.chars().take_while(|c| c.is_ascii_digit()).collect();
        digits.parse::<u32>().ok()
    });
    Some((it.next()??, it.next().flatten().unwrap_or(0), it.next().flatten().unwrap_or(0)))
}

/// `min <= v < max`.
pub fn in_range(v: &str, min: Version, max: Version) -> bool {
    parse_version(v).is_some_and(|x| x >= min && x < max)
}

/// Per chunk: lines that failed to parse and fields new to the adapter (RUN-16 counters).
#[derive(Debug, Default, Clone)]
pub struct ParseStats {
    pub lines: u64,
    pub failures: u64,
    pub unknown: BTreeSet<String>,
    /// Batches of results of the current attempt that could not be saved. The orchestrator counts
    /// them here so a chunk with an unsaved batch fails instead of finishing as if all was kept.
    pub unsaved: u32,
}

impl ParseStats {
    fn note_unknown(&mut self, obj: &serde_json::Map<String, serde_json::Value>, known: &[&str]) {
        for k in obj.keys() {
            if !known.contains(&k.as_str()) {
                self.unknown.insert(k.clone());
            }
        }
    }
}

/// Parses one NDJSON line into an object, counting failures. Blank lines are ignored.
fn object(line: &str, stats: &mut ParseStats) -> Option<serde_json::Map<String, serde_json::Value>> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    stats.lines += 1;
    match serde_json::from_str::<serde_json::Value>(line) {
        Ok(serde_json::Value::Object(o)) => Some(o),
        _ => {
            stats.failures += 1;
            None
        }
    }
}

fn str_field(o: &serde_json::Map<String, serde_json::Value>, k: &str) -> Option<String> {
    match o.get(k)? {
        serde_json::Value::String(s) if !s.is_empty() => Some(s.clone()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn str_list(o: &serde_json::Map<String, serde_json::Value>, k: &str) -> Vec<String> {
    match o.get(k) {
        Some(serde_json::Value::Array(a)) => a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect(),
        Some(serde_json::Value::String(s)) if !s.is_empty() => vec![s.clone()],
        _ => Vec::new(),
    }
}

/// A name as the tool printed it, lowercase and without a trailing dot. This does not check that it
/// is a hostname: use `valid_host` for anything that is stored, scope-checked or sent to a tool.
/// It is for text that is only displayed or compared, such as a CNAME target in a chain.
pub fn clean_host(h: &str) -> String {
    h.trim().trim_end_matches('.').to_ascii_lowercase()
}

/// The one check every hostname goes through that a tool printed: a subfinder host, a dnsx host, the
/// httpx input echo and the host of a `Location` header (PRD §11.3).
///
/// A name is converted to punycode (IDNA, UTS 46) and must then be letters, digits, `-` and `_`
/// in labels of 1 to 63 characters, 253 in all, with no empty label, and not look like an IP
/// address. Anything else is None, for example `evil.com/.acme.example`, a name with `\`, `@`,
/// a space or a control byte, or `*.acme.example`. A name that passes is the form that is stored,
/// matched against scope and sent to the next tool; a name that does not is counted as a parse
/// failure and goes no further. Without this, a suffix rule such as `*.acme.example` accepts
/// `evil.com/.acme.example`, because the name ends with `.acme.example`.
pub fn valid_host(h: &str) -> Option<String> {
    crate::scope::normalize::normalize_host(h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_ranges() {
        assert_eq!(parse_version("v2.17.0"), Some((2, 17, 0)));
        assert_eq!(parse_version("1.3"), Some((1, 3, 0)));
        assert_eq!(parse_version("dev"), None);
        assert!(in_range("1.12.0", (1, 6, 0), (2, 0, 0)));
        assert!(!in_range("1.5.9", (1, 6, 0), (2, 0, 0)));
        assert!(!in_range("2.0.0", (1, 6, 0), (2, 0, 0)));
    }

    /// The pinned version of every tool must match its adapter (§9.6).
    #[test]
    fn pinned_versions_have_an_adapter() {
        use crate::tools::{Tool, pinned};
        assert!(subfinder::supports(&pinned(Tool::Subfinder).unwrap().version));
        assert!(dnsx::supports(&pinned(Tool::Dnsx).unwrap().version));
        assert!(httpx::supports(&pinned(Tool::Httpx).unwrap().version));
    }
}
