//! Scope at the moment a tool is started (§11.3, SCOPE-08). Checks 2 to 4 judge what a tool
//! printed; this judges what is about to be sent to one. A chunk can sit in the database for a
//! long time (a paused run, a crash, a retried chunk), and the rules can change meanwhile, so
//! every list of inputs is judged again against the rules as they are now, right before the
//! tool is started. Anything that fails is not sent: it is recorded as a scope drop instead.
//!
//! The same functions filter what `resume::build` plans, so a resumed run reports its rejects
//! when it starts, and the one place where tools are launched (`exec_chunk`) cannot be reached
//! by a host that fails them.

use super::adapters::valid_host;
use crate::scope::{Decision, Matcher, Reason, Verdict};
use std::collections::HashMap;
use std::net::IpAddr;

/// An input that was not sent, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejected {
    /// The value to show in Dropped by scope: the host, or `host → address` when an address decided.
    pub value: String,
    pub decision: Decision,
    /// Set when the input was refused for its form, not for the rules.
    pub malformed: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Admit {
    pub ok: Vec<String>,
    pub rejected: Vec<Rejected>,
}

fn out(reason: Reason) -> Decision {
    Decision { verdict: Verdict::Out, reason, rule: None }
}

/// A tool input is one host name per line. A name that is not exactly its own normal form (an
/// embedded newline, a space, a scheme, a port, upper case) is refused: the lines are joined with
/// `\n`, so such a value could put a second, unchecked host on the tool's stdin.
fn malformed(host: &str) -> Option<Rejected> {
    (valid_host(host).as_deref() != Some(host)).then(|| Rejected {
        value: host.chars().filter(|c| !c.is_control()).take(253).collect(),
        decision: out(Reason::NoInScopeMatch),
        malformed: true,
    })
}

/// Enumerate: only a root domain of this run (the roots come from the current scope rules).
pub fn enumerate(roots: &[String], inputs: &[String]) -> Admit {
    let mut a = Admit::default();
    for h in inputs {
        if let Some(r) = malformed(h) {
            a.rejected.push(r);
        } else if roots.contains(h) {
            a.ok.push(h.clone());
        } else {
            a.rejected.push(Rejected { value: h.clone(), decision: out(Reason::NoInScopeMatch), malformed: false });
        }
    }
    a
}

/// Resolve: a host that the current rules do not rule out. A host that only waits for its
/// addresses (an IP or CIDR scope, SCOPE-10) goes to dnsx like any other: its addresses are what
/// decides it, and check 3 judges them when the answer arrives.
pub fn resolve(m: &Matcher, inputs: &[String]) -> Admit {
    let mut a = Admit::default();
    for h in inputs {
        if let Some(r) = malformed(h) {
            a.rejected.push(r);
            continue;
        }
        let d = m.decide_host(h);
        if d.verdict == Verdict::Out {
            a.rejected.push(Rejected { value: h.clone(), decision: d, malformed: false });
        } else {
            a.ok.push(h.clone());
        }
    }
    a
}

/// Probe: a host that is in scope now, by its name and by every address dnsx recorded for it in
/// this run. A host that is only waiting, or has an address that is out, is not probed.
pub fn probe(m: &Matcher, inputs: &[String], recorded: &HashMap<String, Vec<IpAddr>>) -> Admit {
    let mut a = Admit::default();
    for h in inputs {
        if let Some(r) = malformed(h) {
            a.rejected.push(r);
            continue;
        }
        let ips = recorded.get(h).map(Vec::as_slice).unwrap_or(&[]);
        let d = m.decide(Some(h), ips);
        if d.verdict == Verdict::In {
            a.ok.push(h.clone());
        } else {
            let value = match m.blamed_ip(&d, ips) {
                Some(ip) => format!("{h} → {ip}"),
                None => h.clone(),
            };
            a.rejected.push(Rejected { value, decision: d, malformed: false });
        }
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scope::{Effect, Rule};

    fn rule(pattern: &str, out: bool) -> Rule {
        Rule::from_input(pattern, if out { Effect::Out } else { Effect::In }).unwrap()
    }

    fn matcher(rules: &[Rule]) -> Matcher {
        Matcher::new(rules)
    }

    fn v(xs: &[&str]) -> Vec<String> {
        xs.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn resolve_refuses_hosts_the_rules_now_rule_out() {
        let m = matcher(&[rule("*.acme.example", false), rule("*.legacy.acme.example", true)]);
        let a = resolve(&m, &v(&["www.acme.example", "x.legacy.acme.example", "other.example"]));
        assert_eq!(a.ok, v(&["www.acme.example"]));
        let rejected: Vec<_> = a.rejected.iter().map(|r| r.value.as_str()).collect();
        assert_eq!(rejected, ["x.legacy.acme.example", "other.example"]);
    }

    #[test]
    fn a_name_with_a_newline_cannot_carry_a_second_host() {
        let m = matcher(&[rule("*.acme.example", false)]);
        for bad in [
            "evil.example\nwww.acme.example",
            "www.acme.example\nevil.example",
            "WWW.acme.example",
            "www.acme.example:8080",
            "https://www.acme.example",
            " www.acme.example",
        ] {
            let a = resolve(&m, &v(&[bad]));
            assert!(a.ok.is_empty(), "{bad:?} must not be sent");
            assert!(a.rejected[0].malformed);
            assert!(!a.rejected[0].value.contains('\n'));
        }
    }

    #[test]
    fn probe_judges_the_recorded_addresses_against_the_rules_of_now() {
        let mut m = matcher(&[rule("*.acme.example", false)]);
        let ips: HashMap<String, Vec<IpAddr>> =
            [("www.acme.example".to_string(), vec!["203.0.113.5".parse().unwrap()]), ("api.acme.example".to_string(), vec!["198.51.100.9".parse().unwrap()])]
                .into();
        let hosts = v(&["www.acme.example", "api.acme.example"]);
        assert_eq!(probe(&m, &hosts, &ips).ok, hosts);
        m = matcher(&[rule("*.acme.example", false), rule("198.51.100.0/24", true)]);
        let a = probe(&m, &hosts, &ips);
        assert_eq!(a.ok, v(&["www.acme.example"]));
        assert_eq!(a.rejected[0].value, "api.acme.example → 198.51.100.9");
        assert_eq!(a.rejected[0].decision.reason, Reason::IpOutRule);
    }

    #[test]
    fn probe_refuses_a_host_that_only_waits_for_an_address() {
        let m = matcher(&[rule("203.0.113.0/24", false)]);
        let a = probe(&m, &v(&["www.acme.example"]), &HashMap::new());
        assert!(a.ok.is_empty());
        let a = resolve(&m, &v(&["www.acme.example"]));
        assert_eq!(a.ok, v(&["www.acme.example"]), "dnsx is how a pending host gets its addresses");
    }

    #[test]
    fn enumerate_takes_only_the_roots_of_the_run() {
        let a = enumerate(&v(&["acme.example"]), &v(&["acme.example", "other.example"]));
        assert_eq!(a.ok, v(&["acme.example"]));
        assert_eq!(a.rejected.len(), 1);
    }
}
