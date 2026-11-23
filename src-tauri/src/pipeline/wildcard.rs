//! Wildcard DNS (§11.2). For each root domain Reconio resolves a few random labels. If they
//! answer, the root has wildcard DNS, and a host whose every address is one of those answers is
//! a wildcard answer: kept with `wildcard = 1`, hidden from the Resolved and Live hosts views
//! by default, and not probed. Reconio does this itself because dnsx `-wd` drops such hosts
//! from its output instead (checked on dnsx 1.3.1, 2026-11-23).

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;

pub const LABELS: usize = 3;

/// Random labels to resolve under `root`, such as `rw-3f9a1c0e7b2d.acme.example`.
pub fn probe_names(root: &str) -> Vec<String> {
    (0..LABELS)
        .map(|_| {
            let id = uuid::Uuid::new_v4().simple().to_string();
            format!("rw-{}.{root}", &id[..12])
        })
        .collect()
}

/// The root a probe name belongs to.
pub fn root_of_probe(name: &str) -> Option<&str> {
    name.strip_prefix("rw-").and_then(|r| r.split_once('.')).map(|(_, root)| root)
}

/// Wildcard answers per root domain.
#[derive(Debug, Default, Clone)]
pub struct Wildcards(HashMap<String, HashSet<IpAddr>>);

impl Wildcards {
    pub fn add(&mut self, root: &str, ips: &[IpAddr]) {
        if !ips.is_empty() {
            self.0.entry(root.to_string()).or_default().extend(ips.iter().copied());
        }
    }
    pub fn roots(&self) -> impl Iterator<Item = (&String, &HashSet<IpAddr>)> {
        self.0.iter()
    }
    /// True when `root` has wildcard DNS and every one of the host's addresses is a wildcard answer.
    pub fn is_wildcard(&self, root: &str, ips: &[IpAddr]) -> bool {
        match self.0.get(root) {
            Some(set) => !ips.is_empty() && ips.iter().all(|ip| set.contains(ip)),
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::adapters::{dnsx, ParseStats};

    #[test]
    fn detects_wildcard_answers_from_recorded_output() {
        let mut st = ParseStats::default();
        let mut w = Wildcards::default();
        for a in include_str!("../../tests/fixtures/dnsx/wildcard-probe-1.3.1.ndjson").lines().filter_map(|l| dnsx::parse(l, &mut st)) {
            w.add("github.io", &a.ips());
        }
        let gh: Vec<IpAddr> = vec!["185.199.108.153".parse().unwrap()];
        assert!(w.is_wildcard("github.io", &gh));
        let own: Vec<IpAddr> = vec!["185.199.108.153".parse().unwrap(), "192.0.2.10".parse().unwrap()];
        assert!(!w.is_wildcard("github.io", &own), "a host with its own address is real");
        assert!(!w.is_wildcard("acme.example", &gh), "no wildcard for roots without answers");
        assert!(!w.is_wildcard("github.io", &[]));
    }

    #[test]
    fn probe_names_map_back_to_their_root() {
        for n in probe_names("dev.acme.example") {
            assert_eq!(root_of_probe(&n), Some("dev.acme.example"));
        }
    }
}
