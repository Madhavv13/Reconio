//! Privacy gating (SET-08, PRD 15.2). Every network call that Reconio itself can make, other than
//! recon traffic, is a row in `DESTINATIONS`. The Privacy screen is built from that one table, and
//! the code that makes a call asks `allow` first, so the list and the behaviour cannot drift apart.
//!
//! Nothing is set up in this build: no update service, tool-pack service, crash-report service or
//! statistics service exists yet, so every endpoint below is `None` and no code can reach one. The
//! founder supplies each endpoint and key (see docs/RUNNER.md); until then the constants stay empty.

use crate::error::{AppError, AppResult, ErrorCode};
use crate::settings::Privacy;
use serde::Serialize;
use ts_rs::TS;

/// The app update endpoint (Tauri updater `latest.json` URL). None: no update service exists yet.
pub const UPDATE_ENDPOINT: Option<&str> = None;
/// The updater's minisign public key, as printed by `npx tauri signer generate`. Empty: none exists yet.
pub const UPDATE_PUBKEY: &str = "";
/// The signed tool manifest (`tools.json`) URL. None: no tool-pack service exists yet.
pub const TOOLPACK_ENDPOINT: Option<&str> = None;
/// The tool-pack manifest's Ed25519 public key, 64 hex characters. Empty: verification always refuses.
pub const TOOLPACK_PUBKEY: &str = "";
/// Crash reports are only written to a local file (`crash.rs`). No upload exists.
pub const CRASH_ENDPOINT: Option<&str> = None;
/// No usage statistics are collected, and no upload exists.
pub const USAGE_ENDPOINT: Option<&str> = None;

/// The privacy switches in Settings → Privacy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Toggle {
    /// Check for updates: the app update check and the tool-pack check.
    Updates,
    CrashReports,
    UsageStatistics,
}

impl Toggle {
    pub fn is_on(self, p: &Privacy) -> bool {
        match self {
            Toggle::Updates => p.check_for_updates,
            Toggle::CrashReports => p.send_crash_reports,
            Toggle::UsageStatistics => p.send_usage_statistics,
        }
    }

    fn switch_name(self) -> &'static str {
        match self {
            Toggle::Updates => "Check for updates",
            Toggle::CrashReports => "Send crash reports",
            Toggle::UsageStatistics => "Send anonymous usage statistics",
        }
    }
}

/// The check that every non-recon network call makes before it connects. Reads the saved switch,
/// never the webview's idea of it.
pub fn allow(p: &Privacy, t: Toggle) -> AppResult<()> {
    if t.is_on(p) {
        Ok(())
    } else {
        Err(AppError::new(ErrorCode::PrivacyOff, format!("{} is off in Settings → Privacy, so Reconio made no connection.", t.switch_name())))
    }
}

/// What lets a destination be contacted.
#[derive(Debug, Clone, Copy)]
enum Gate {
    /// Only while this switch is on.
    Switch(Toggle),
    /// Only when the user asks for it, with a button.
    UserAction,
    /// During runs, as the recon itself requires. Not gated by a switch.
    ReconTraffic,
}

struct Destination {
    id: &'static str,
    name: &'static str,
    endpoint: Option<&'static str>,
    purpose: &'static str,
    sends: &'static str,
    gate: Gate,
}

const DESTINATIONS: &[Destination] = &[
    Destination {
        id: "update_check",
        name: "Reconio update service",
        endpoint: UPDATE_ENDPOINT,
        purpose: "Checks whether a newer Reconio exists, and downloads it.",
        sends: "The Reconio version and your operating system. Nothing about engagements, targets or results.",
        gate: Gate::Switch(Toggle::Updates),
    },
    Destination {
        id: "tool_pack",
        name: "Tool pack service",
        endpoint: TOOLPACK_ENDPOINT,
        purpose: "Checks for and downloads newer builds of subfinder, dnsx and httpx.",
        sends: "The tool names and versions you have, and your operating system.",
        gate: Gate::Switch(Toggle::Updates),
    },
    Destination {
        id: "crash_reports",
        name: "Crash report service",
        endpoint: CRASH_ENDPOINT,
        purpose: "Receives crash reports.",
        sends: "The crash report, with host names, URLs, IP addresses, folder paths and keys removed.",
        gate: Gate::Switch(Toggle::CrashReports),
    },
    Destination {
        id: "usage_statistics",
        name: "Usage statistics service",
        endpoint: USAGE_ENDPOINT,
        purpose: "Receives anonymous counts of which features are used.",
        sends: "Feature counts. No targets, results or identifiers.",
        gate: Gate::Switch(Toggle::UsageStatistics),
    },
    Destination {
        id: "resolvers",
        name: "The resolvers in your list",
        endpoint: None,
        purpose: "Test resolvers sends one DNS question, for example.com, to each resolver in Settings → Resolvers.",
        sends: "One DNS question for example.com. No target names.",
        gate: Gate::UserAction,
    },
    Destination {
        id: "key_test",
        name: "The passive source behind a key you test",
        endpoint: None,
        purpose: "Test key makes subfinder ask that one source's own API for subdomains of example.com, using only that key. It runs only when you press Test.",
        sends: "The key you are testing, to its own source, and the reserved name example.com. No target names. It does not depend on Check for updates.",
        gate: Gate::UserAction,
    },
    Destination {
        id: "passive_sources",
        name: "The passive sources you enable in subfinder",
        endpoint: None,
        purpose: "subfinder asks them for subdomains of your root domains.",
        sends: "The root domains being enumerated, and your API key for that source.",
        gate: Gate::ReconTraffic,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum DestState {
    /// This build has no endpoint for it, so it cannot be contacted at all.
    NotSetUp,
    /// It has an endpoint and its switch is off.
    Off,
    /// It has an endpoint and its switch is on.
    On,
    /// Only when the user presses a button for it.
    OnRequest,
    /// During runs.
    DuringRuns,
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct DestinationView {
    pub id: String,
    pub name: String,
    /// The host name, when this build has an endpoint for it.
    pub host: Option<String>,
    pub purpose: String,
    pub sends: String,
    /// The switch that controls it, as it is labelled in Settings → Privacy.
    pub switch: Option<String>,
    pub state: DestState,
}

/// The host part of an endpoint URL, for display.
fn host_of(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.split(['/', '?', '#']).next().unwrap_or(rest).to_string()
}

/// Every non-recon destination, as the Privacy screen shows it.
pub fn destinations(p: &Privacy) -> Vec<DestinationView> {
    DESTINATIONS
        .iter()
        .map(|d| {
            let has_endpoint = d.endpoint.is_some_and(|e| !e.is_empty());
            let (state, switch) = match d.gate {
                Gate::Switch(t) if !has_endpoint => (DestState::NotSetUp, Some(t.switch_name())),
                Gate::Switch(t) if t.is_on(p) => (DestState::On, Some(t.switch_name())),
                Gate::Switch(t) => (DestState::Off, Some(t.switch_name())),
                Gate::UserAction => (DestState::OnRequest, None),
                Gate::ReconTraffic => (DestState::DuringRuns, None),
            };
            DestinationView {
                id: d.id.into(),
                name: d.name.into(),
                host: d.endpoint.filter(|e| !e.is_empty()).map(host_of),
                purpose: d.purpose.into(),
                sends: d.sends.into(),
                switch: switch.map(String::from),
                state,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn off() -> Privacy {
        Privacy { check_for_updates: false, send_crash_reports: false, send_usage_statistics: false }
    }

    fn on() -> Privacy {
        Privacy { check_for_updates: true, send_crash_reports: true, send_usage_statistics: true }
    }

    #[test]
    fn a_switch_that_is_off_refuses_the_call() {
        for t in [Toggle::Updates, Toggle::CrashReports, Toggle::UsageStatistics] {
            let e = allow(&off(), t).unwrap_err();
            assert_eq!(e.code, ErrorCode::PrivacyOff);
            assert!(e.message.contains("Settings → Privacy"), "{}", e.message);
            assert!(allow(&on(), t).is_ok());
        }
        // One switch does not open another.
        let only_updates = Privacy { check_for_updates: true, ..off() };
        assert!(allow(&only_updates, Toggle::Updates).is_ok());
        assert!(allow(&only_updates, Toggle::CrashReports).is_err());
        assert!(allow(&only_updates, Toggle::UsageStatistics).is_err());
    }

    #[test]
    fn every_switch_guards_at_least_one_listed_destination() {
        for t in [Toggle::Updates, Toggle::CrashReports, Toggle::UsageStatistics] {
            assert!(DESTINATIONS.iter().any(|d| matches!(d.gate, Gate::Switch(x) if x == t)), "{t:?} guards nothing");
        }
        let mut ids: Vec<_> = DESTINATIONS.iter().map(|d| d.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), DESTINATIONS.len(), "destination ids must be unique");
    }

    #[test]
    fn a_destination_without_an_endpoint_is_not_set_up_whatever_the_switch() {
        for p in [off(), on()] {
            for v in destinations(&p) {
                if v.switch.is_some() {
                    let d = DESTINATIONS.iter().find(|d| d.id == v.id).unwrap();
                    assert_eq!(v.state == DestState::NotSetUp, !d.endpoint.is_some_and(|e| !e.is_empty()));
                    assert_eq!(v.host.is_some(), d.endpoint.is_some());
                }
            }
        }
    }

    #[test]
    fn recon_traffic_and_user_actions_are_listed_but_not_switch_gated() {
        let v = destinations(&off());
        let s = v.iter().find(|d| d.id == "passive_sources").unwrap();
        assert_eq!((s.state, s.switch.as_deref()), (DestState::DuringRuns, None));
        let r = v.iter().find(|d| d.id == "resolvers").unwrap();
        assert_eq!((r.state, r.switch.as_deref()), (DestState::OnRequest, None));
        // Test key contacts a key's own source when the user presses Test, whatever the switches say.
        for p in [off(), on()] {
            let k = destinations(&p).into_iter().find(|d| d.id == "key_test").unwrap();
            assert_eq!((k.state, k.switch.as_deref()), (DestState::OnRequest, None));
            assert!(k.purpose.contains("only when you press Test") && k.sends.contains("example.com"));
        }
    }

    #[test]
    fn hosts_are_shown_without_scheme_or_path() {
        assert_eq!(host_of("https://updates.example.org/stable/latest.json?x=1"), "updates.example.org");
        assert_eq!(host_of("updates.example.org"), "updates.example.org");
    }
}
