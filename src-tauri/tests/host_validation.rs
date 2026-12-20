//! Every hostname a tool prints goes through one validator before it is stored, matched against
//! scope or sent to another tool (PRD §11.3). These properties hold for any input, so a name such
//! as `evil.com/.acme.example`, which ends in an in-scope suffix, can never get through.

use proptest::prelude::*;
use reconio_lib::pipeline::adapters::{ParseStats, dnsx, httpx, subfinder, valid_host};
use reconio_lib::scope::{Effect, Matcher, Rule, Verdict};
use std::net::IpAddr;

fn ldh(h: &str) -> bool {
    h.len() <= 253
        && h.split('.').all(|l| (1..=63).contains(&l.len()) && l.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_'))
}

proptest! {
    /// Whatever comes out is a plain lowercase LDH name within the length limits, and checking it
    /// again changes nothing.
    #[test]
    fn what_passes_is_plain_and_stable(s in any::<String>()) {
        if let Some(h) = valid_host(&s) {
            prop_assert!(ldh(&h), "{h:?} from {s:?}");
            prop_assert_eq!(valid_host(&h), Some(h));
        }
    }

    /// The same for strings built from the characters an attack would use.
    #[test]
    fn what_passes_is_plain_for_hostile_looking_input(s in "[a-zA-Z0-9./\\\\@ _*:#?\t\u{0}\u{7f}ü。-]{0,80}") {
        if let Some(h) = valid_host(&s) {
            prop_assert!(ldh(&h), "{h:?} from {s:?}");
        }
    }

    /// A character that can end a host or start a path, userinfo or another name is never accepted
    /// inside a name, wherever it sits.
    #[test]
    fn separators_and_control_bytes_are_refused(
        before in "[a-z]{1,10}",
        bad in prop::sample::select(vec!['/', '\\', '@', ' ', '\t', '\n', '\r', '\u{0}', '\u{7}', '\u{7f}', '*', '?', '#', ':', '%', '[', ']', '"', '\'']),
        after in "[a-z]{1,10}\\.acme\\.example",
    ) {
        prop_assert_eq!(valid_host(&format!("{before}{bad}{after}")), None);
    }

    /// A name that the suffix rule accepts is a name under that suffix, with nothing hidden in it.
    #[test]
    fn a_name_in_scope_is_under_the_suffix(s in "[a-z0-9./\\\\@ -]{0,30}\\.acme\\.example") {
        let m = Matcher::new(&[Rule::from_input("*.acme.example", Effect::In).unwrap()]);
        if let Some(h) = valid_host(&s)
            && m.decide_host(&h).verdict == Verdict::In
        {
            prop_assert!(h.ends_with(".acme.example") && !h.contains(['/', '\\', '@', ' ']), "{h:?} from {s:?}");
        }
    }

    /// Lengths: 63 per label and 253 in all are the limits.
    #[test]
    fn length_limits(label in 1usize..80, labels in 1usize..6) {
        let name = vec!["a".repeat(label); labels].join(".");
        prop_assert_eq!(valid_host(&name).is_some(), label <= 63 && name.len() <= 253);
    }

    /// A Location host is a valid name or an address, never a string with a path or user part.
    #[test]
    fn a_location_host_is_a_name_or_an_address(s in "(https?:)?[/\\\\]{0,3}[a-zA-Z0-9./\\\\@: _\\[\\]#?-]{0,40}") {
        if let Some(h) = httpx::location_host(&s) {
            prop_assert!(h.parse::<IpAddr>().is_ok() || ldh(&h), "{h:?} from {s:?}");
        }
    }

    /// The three adapters keep a hostile host out of what they return, and count it.
    #[test]
    fn adapters_refuse_a_host_that_is_not_a_name(host in "[a-z]{1,8}[/\\\\@ ][a-z]{1,8}\\.acme\\.example") {
        let mut st = ParseStats::default();
        let sub = format!(r#"{{"host":{},"input":"acme.example","sources":["x"]}}"#, serde_json::to_string(&host).unwrap());
        prop_assert!(subfinder::parse(&sub, &mut st).is_none());
        let dns = format!(r#"{{"host":{},"a":["203.0.113.5"]}}"#, serde_json::to_string(&host).unwrap());
        prop_assert!(dnsx::parse(&dns, &mut st).is_none());
        let hx = format!(r#"{{"url":"https://a.acme.example","input":{},"status_code":200}}"#, serde_json::to_string(&host).unwrap());
        prop_assert!(httpx::parse(&hx, &mut st).is_none());
        prop_assert_eq!(st.failures, 3);
    }
}
