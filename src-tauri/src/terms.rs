//! First-launch acceptance of the Terms of Service and Acceptable Use Policy (PRD 15.3).
//!
//! The accepted version and the time are kept in app.db. If `TERMS_VERSION` changes, the stored
//! acceptance no longer matches and the user is asked again, before onboarding or the app.
//!
//! The text in `terms/terms-and-aup.md` is a placeholder until the founder supplies the final legal
//! text. To replace it: edit that file, bump `TERMS_VERSION`, update `TEXT_SHA256`, set `PLACEHOLDER`
//! to false. `TEXT_SHA256` ties the version to the text: editing the text without bumping the version
//! fails a test, so nobody can be bound to terms they were not shown.

use crate::engagements::Store;
use crate::error::{AppError, AppResult, ErrorCode};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Change this whenever the text changes.
pub const TERMS_VERSION: &str = "0.1-placeholder";
/// True while the text is the placeholder. The screen says so. Set it to false with the final text.
pub const PLACEHOLDER: bool = true;
const TEXT: &str = include_str!("../terms/terms-and-aup.md");
/// SHA-256 of the text with LF line endings (a Windows checkout turns them into CRLF).
#[cfg(test)]
const TEXT_SHA256: &str = "8e0990f573a75605c9ccd47497b640f7c5f2e805bf71e4f940e3faf9852e4fe7";

const KEY: &str = "terms_accepted";

#[derive(Debug, Serialize, Deserialize)]
struct Stored {
    version: String,
    accepted_at: i64,
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct TermsView {
    pub version: String,
    /// The text: `## ` starts a heading, a blank line ends a paragraph.
    pub text: String,
    /// The text is a placeholder, not the final legal text.
    pub placeholder: bool,
    /// The version the user accepted, if any (it may be an older one).
    pub accepted_version: Option<String>,
    #[ts(type = "number | null")]
    pub accepted_at: Option<i64>,
    /// The user must accept before using Reconio: nothing was accepted, or the version changed.
    pub needs_acceptance: bool,
}

pub fn text() -> String {
    TEXT.replace("\r\n", "\n")
}

fn stored(store: &Store) -> Option<Stored> {
    store.setting(KEY).ok().flatten().and_then(|v| serde_json::from_str(&v).ok())
}

pub fn view(store: &Store) -> TermsView {
    let s = stored(store);
    TermsView {
        version: TERMS_VERSION.into(),
        text: text(),
        placeholder: PLACEHOLDER,
        needs_acceptance: s.as_ref().is_none_or(|s| s.version != TERMS_VERSION),
        accepted_version: s.as_ref().map(|s| s.version.clone()),
        accepted_at: s.map(|s| s.accepted_at),
    }
}

/// Records acceptance of `version`. It must be the version the user was shown, which is the current
/// one: a stale screen cannot accept terms that have since changed.
pub fn accept(store: &Store, version: &str) -> AppResult<TermsView> {
    if version != TERMS_VERSION {
        return Err(AppError::new(ErrorCode::Invalid, "The terms changed while this screen was open. Read the current terms and accept again."));
    }
    let json = serde_json::to_string(&Stored { version: version.into(), accepted_at: crate::db::now() })
        .map_err(|e| AppError::new(ErrorCode::Invalid, format!("The acceptance could not be saved: {e}")))?;
    store.set_setting(KEY, &json)?;
    Ok(view(store))
}

/// Commands that start work refuse until the terms are accepted, so a webview that skipped the
/// screen cannot run anything.
pub fn require(store: &Store) -> AppResult<()> {
    if view(store).needs_acceptance {
        return Err(AppError::new(ErrorCode::TermsNotAccepted, "Accept the Terms of Service and Acceptable Use Policy to use Reconio."));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    fn text_sha256() -> String {
        hex::encode(Sha256::digest(text().as_bytes()))
    }

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(dir.path()).unwrap();
        (dir, s)
    }

    #[test]
    fn the_text_and_its_version_move_together() {
        assert_eq!(text_sha256(), TEXT_SHA256, "The terms text changed. Bump TERMS_VERSION in terms.rs and update TEXT_SHA256.");
    }

    #[test]
    fn nothing_is_accepted_at_first_launch() {
        let (_d, s) = store();
        let v = view(&s);
        assert!(v.needs_acceptance && v.accepted_version.is_none() && v.accepted_at.is_none());
        assert_eq!(require(&s).unwrap_err().code, ErrorCode::TermsNotAccepted);
    }

    #[test]
    fn accepting_stores_the_version_and_the_time() {
        let (_d, s) = store();
        let v = accept(&s, TERMS_VERSION).unwrap();
        assert!(!v.needs_acceptance);
        assert_eq!(v.accepted_version.as_deref(), Some(TERMS_VERSION));
        assert!(v.accepted_at.unwrap() > 1_700_000_000);
        require(&s).unwrap();
        // It survives reopening the database.
        let root = s.root().to_path_buf();
        drop(s);
        let again = Store::open(&root).unwrap();
        assert!(!view(&again).needs_acceptance);
    }

    #[test]
    fn a_new_version_asks_again() {
        let (_d, s) = store();
        s.set_setting(KEY, r#"{"version":"0.0-older","accepted_at":1760000000}"#).unwrap();
        let v = view(&s);
        assert!(v.needs_acceptance);
        assert_eq!(v.accepted_version.as_deref(), Some("0.0-older"));
        assert!(require(&s).is_err());
    }

    #[test]
    fn only_the_version_that_was_shown_can_be_accepted() {
        let (_d, s) = store();
        assert_eq!(accept(&s, "0.0-older").unwrap_err().code, ErrorCode::Invalid);
        assert!(view(&s).needs_acceptance);
    }

    #[test]
    fn a_damaged_record_asks_again() {
        let (_d, s) = store();
        s.set_setting(KEY, "not json").unwrap();
        assert!(view(&s).needs_acceptance);
    }
}
