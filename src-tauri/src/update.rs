//! App updates (UPD-01, UPD-03): groundwork only, switched off.
//!
//! No update service and no signing key exist yet, so `privacy::UPDATE_ENDPOINT` is None and
//! `privacy::UPDATE_PUBKEY` is empty. In this build `status` says `not_configured` and `check` refuses
//! before it connects. When the founder fills both in (docs/RUNNER.md), the same code checks the
//! endpoint, shows the release notes and installs, and the updater plugin verifies the signature
//! before anything is installed.
//!
//! Two rules are enforced here, in Rust, and tested without a network:
//! - an update check runs only when "Check for updates" is on and an endpoint and key exist;
//! - an update is never applied while any run is active (UPD-03).

use crate::error::{AppError, AppResult, ErrorCode};
use crate::pipeline::RunManager;
use crate::privacy::{self, Toggle};
use crate::settings::Privacy;
use serde::Serialize;
use std::future::Future;
use ts_rs::TS;

/// Where updates come from and the key that signs them.
#[derive(Debug, Clone, Copy)]
pub struct UpdateConfig<'a> {
    pub endpoint: Option<&'a str>,
    pub pubkey: &'a str,
}

/// This build's configuration: empty, because nothing is set up yet.
pub const BUILD: UpdateConfig<'static> = UpdateConfig { endpoint: privacy::UPDATE_ENDPOINT, pubkey: privacy::UPDATE_PUBKEY };

impl UpdateConfig<'_> {
    /// Updates exist only when there is both somewhere to ask and a key to verify the answer.
    pub fn configured(&self) -> bool {
        self.endpoint.is_some_and(|e| !e.trim().is_empty()) && !self.pubkey.trim().is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum UpdateState {
    /// This build has no endpoint or no key (the state of every build until the founder sets them up).
    NotConfigured,
    /// Set up, and "Check for updates" is off.
    Off,
    /// Set up and on, not checked yet.
    Idle,
    UpToDate,
    Available,
}

/// What the last check found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Last {
    UpToDate,
    Available { version: String, notes: Option<String> },
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct UpdateStatus {
    pub state: UpdateState,
    pub current_version: String,
    pub available_version: Option<String>,
    /// Release notes, shown before anything installs (UPD-01).
    pub notes: Option<String>,
    /// A run is active, so an update would wait (UPD-03).
    pub run_active: bool,
    /// One line for the screen.
    pub message: String,
}

/// The status the Updates panel shows.
pub fn status(p: &Privacy, cfg: &UpdateConfig, last: Option<&Last>, run_active: bool) -> UpdateStatus {
    let (state, message) = if !cfg.configured() {
        (UpdateState::NotConfigured, "Updates are not set up in this build.".to_string())
    } else if !Toggle::Updates.is_on(p) {
        (UpdateState::Off, "Update checks are off. Turn on Check for updates to look for a new version.".to_string())
    } else {
        match last {
            None => (UpdateState::Idle, "Ready to check for updates.".to_string()),
            Some(Last::UpToDate) => (UpdateState::UpToDate, "Reconio is up to date.".to_string()),
            Some(Last::Available { version, .. }) => (UpdateState::Available, format!("Version {version} is available.")),
        }
    };
    let (available_version, notes) = match (state, last) {
        (UpdateState::Available, Some(Last::Available { version, notes })) => (Some(version.clone()), notes.clone()),
        _ => (None, None),
    };
    UpdateStatus { state, current_version: env!("CARGO_PKG_VERSION").into(), available_version, notes, run_active, message }
}

/// The update check (UPD-01). It refuses, before anything connects, when "Check for updates" is off
/// or when this build has no endpoint or key. `fetch` is the code that connects: it is called only
/// after both checks pass, with the endpoint and the public key. Tests pass a counter instead.
pub async fn check<T, F, Fut>(p: &Privacy, cfg: &UpdateConfig<'_>, fetch: F) -> AppResult<T>
where
    F: FnOnce(String, String) -> Fut,
    Fut: Future<Output = AppResult<T>>,
{
    privacy::allow(p, Toggle::Updates)?;
    match cfg.endpoint {
        Some(e) if cfg.configured() => fetch(e.trim().to_string(), cfg.pubkey.trim().to_string()).await,
        _ => Err(AppError::new(ErrorCode::NotConfigured, "Updates are not set up in this build, so there is nothing to check.")),
    }
}

/// UPD-03: an update is never applied while a run is active. The user stops the run or waits for it.
pub fn apply_guard(runs: &RunManager) -> AppResult<()> {
    if runs.active_count() > 0 {
        return Err(AppError::new(
            ErrorCode::RunBlocked,
            "A run is active, so the update was not installed. Wait for the run to end, or stop it, then install the update.",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn privacy(updates: bool) -> Privacy {
        Privacy { check_for_updates: updates, send_crash_reports: false, send_usage_statistics: false }
    }

    const SET_UP: UpdateConfig<'static> = UpdateConfig { endpoint: Some("https://updates.example.invalid/latest.json"), pubkey: "test-key" };

    /// Counts how many times the connecting code ran.
    async fn run(p: &Privacy, cfg: &UpdateConfig<'_>) -> (AppResult<&'static str>, usize) {
        let calls = AtomicUsize::new(0);
        let r = check(p, cfg, |_endpoint, _key| {
            calls.fetch_add(1, Ordering::SeqCst);
            async { Ok("checked") }
        })
        .await;
        (r, calls.load(Ordering::SeqCst))
    }

    #[test]
    fn this_build_has_no_endpoint_and_no_key() {
        assert!(BUILD.endpoint.is_none() && BUILD.pubkey.is_empty(), "the endpoint and key are the founder's to supply");
        assert!(!BUILD.configured());
    }

    #[tokio::test]
    async fn the_update_check_does_nothing_when_the_switch_is_off() {
        // Even with an endpoint and a key, an off switch means no connection at all.
        let (r, calls) = run(&privacy(false), &SET_UP).await;
        assert_eq!(r.unwrap_err().code, ErrorCode::PrivacyOff);
        assert_eq!(calls, 0, "the update check connected while Check for updates was off");
        // And in this build, with nothing set up.
        let (r, calls) = run(&privacy(false), &BUILD).await;
        assert_eq!(r.unwrap_err().code, ErrorCode::PrivacyOff);
        assert_eq!(calls, 0);
    }

    #[tokio::test]
    async fn the_update_check_is_refused_when_nothing_is_set_up() {
        let (r, calls) = run(&privacy(true), &BUILD).await;
        assert_eq!(r.unwrap_err().code, ErrorCode::NotConfigured);
        assert_eq!(calls, 0, "the update check connected with no endpoint");
        // An endpoint without a key, or a key without an endpoint, is not set up either.
        for cfg in [
            UpdateConfig { endpoint: SET_UP.endpoint, pubkey: "" },
            UpdateConfig { endpoint: None, pubkey: "k" },
            UpdateConfig { endpoint: Some("  "), pubkey: "k" },
        ] {
            let (r, calls) = run(&privacy(true), &cfg).await;
            assert_eq!(r.unwrap_err().code, ErrorCode::NotConfigured);
            assert_eq!(calls, 0);
        }
    }

    /// The control: with the switch on and everything set up, the check does run, so the two tests
    /// above are not passing because the check can never run.
    #[tokio::test]
    async fn the_update_check_runs_once_when_on_and_set_up() {
        let (r, calls) = run(&privacy(true), &SET_UP).await;
        assert_eq!(r.unwrap(), "checked");
        assert_eq!(calls, 1);
    }

    #[test]
    fn the_status_says_why() {
        let s = status(&privacy(true), &BUILD, None, false);
        assert_eq!(s.state, UpdateState::NotConfigured);
        assert_eq!(s.message, "Updates are not set up in this build.");
        // Not configured wins over the switch.
        assert_eq!(status(&privacy(false), &BUILD, None, false).state, UpdateState::NotConfigured);
        assert_eq!(status(&privacy(false), &SET_UP, None, false).state, UpdateState::Off);
        assert_eq!(status(&privacy(true), &SET_UP, None, false).state, UpdateState::Idle);
        assert_eq!(status(&privacy(true), &SET_UP, Some(&Last::UpToDate), false).state, UpdateState::UpToDate);
        let found = Last::Available { version: "0.2.0".into(), notes: Some("Fixes.".into()) };
        let s = status(&privacy(true), &SET_UP, Some(&found), true);
        assert_eq!((s.state, s.available_version.as_deref(), s.notes.as_deref(), s.run_active), (UpdateState::Available, Some("0.2.0"), Some("Fixes."), true));
        // A result from an earlier check is not shown once the switch is turned off.
        assert!(status(&privacy(false), &SET_UP, Some(&found), false).available_version.is_none());
    }

    #[test]
    fn nothing_blocks_an_update_when_no_run_is_active() {
        assert!(apply_guard(&RunManager::new()).is_ok());
    }
}
