//! API keys for subfinder's passive sources (SET-01). Keys live only in the OS keychain
//! (Windows Credential Manager, macOS Keychain, Linux Secret Service). They are never written
//! to a database, log, export or crash report, and the UI only ever receives a masked form.

use crate::error::{AppError, AppResult, ErrorCode};
use serde::Serialize;
use ts_rs::TS;

const SERVICE: &str = "Reconio";

/// A passive source that takes a key. `id` is subfinder's provider-config name.
pub struct Source {
    pub id: &'static str,
    pub label: &'static str,
    /// What to paste, for the input placeholder.
    pub placeholder: &'static str,
}

pub const SOURCES: &[Source] = &[
    Source { id: "github", label: "GitHub", placeholder: "Paste API key" },
    Source { id: "chaos", label: "Chaos", placeholder: "Paste API key" },
    Source { id: "securitytrails", label: "SecurityTrails", placeholder: "Paste API key" },
    Source { id: "virustotal", label: "VirusTotal", placeholder: "Paste API key" },
    Source { id: "censys", label: "Censys", placeholder: "Paste API ID and secret as id:secret" },
    Source { id: "shodan", label: "Shodan", placeholder: "Paste API key" },
];

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct KeyStatus {
    pub source: String,
    pub label: String,
    pub placeholder: String,
    /// Masked key, for example `ghp_••••••••3f2a`. None when no key is saved.
    pub masked: Option<String>,
}

/// The shortest key that shows its last four characters. A shorter key shows nothing, so the
/// part left hidden is never short enough to guess.
const MASK_REVEAL_FROM: usize = 16;

/// Shows enough of a key to recognise it and never enough to use it: the last four characters of
/// a long key, plus a vendor prefix such as `ghp_` (public, not secret). A short key shows only
/// dots. The number of dots is fixed, so the length is not shown either.
pub fn mask(key: &str) -> String {
    let dots = "•".repeat(8);
    let n = key.chars().count();
    if n < MASK_REVEAL_FROM {
        return dots;
    }
    let tail: String = key.chars().skip(n - 4).collect();
    // A prefix is 2 to 5 letters and an underscore, and only counts when something else follows.
    let prefix: String = match key.char_indices().find(|(_, c)| !c.is_ascii_alphabetic()) {
        Some((i, '_')) if (2..=5).contains(&i) => key.chars().take(i + 1).collect(),
        _ => String::new(),
    };
    format!("{prefix}{dots}{tail}")
}

fn source(id: &str) -> AppResult<&'static Source> {
    SOURCES.iter().find(|s| s.id == id).ok_or_else(|| AppError::new(ErrorCode::Invalid, format!("Unknown source {id}.")))
}

fn entry(id: &str) -> AppResult<keyring::Entry> {
    keyring::Entry::new(SERVICE, &format!("apikey:{id}")).map_err(keychain_error)
}

fn keychain_error(e: keyring::Error) -> AppError {
    AppError::new(
        ErrorCode::Io,
        format!("The OS keychain is not available ({e}). Reconio never stores keys in plain text, so the key was not saved."),
    )
}

/// The key itself, for building subfinder's provider config at run time (Module 2).
pub fn get(id: &str) -> AppResult<Option<String>> {
    match entry(id)?.get_password() {
        Ok(k) => Ok(Some(k)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(keychain_error(e)),
    }
}

pub fn list() -> AppResult<Vec<KeyStatus>> {
    SOURCES
        .iter()
        .map(|s| {
            Ok(KeyStatus {
                source: s.id.into(),
                label: s.label.into(),
                placeholder: s.placeholder.into(),
                masked: get(s.id)?.map(|k| mask(&k)),
            })
        })
        .collect()
}

pub fn set(id: &str, value: &str) -> AppResult<KeyStatus> {
    let s = source(id)?;
    crate::limits::text_chars("The key", value, crate::limits::KEY_MAX)?;
    let v = value.trim();
    if v.is_empty() {
        return Err(AppError::new(ErrorCode::Invalid, "Paste a key first."));
    }
    if v.chars().any(char::is_whitespace) {
        return Err(AppError::new(ErrorCode::Invalid, "The key contains a space or line break. Check that you copied only the key."));
    }
    if v.chars().any(char::is_control) {
        return Err(AppError::new(ErrorCode::Invalid, "The key contains a control character. Check that you copied only the key."));
    }
    if id == "censys" && !v.contains(':') {
        return Err(AppError::new(ErrorCode::Invalid, "Censys needs the API ID and the secret, written as id:secret."));
    }
    entry(id)?.set_password(v).map_err(keychain_error)?;
    Ok(KeyStatus { source: s.id.into(), label: s.label.into(), placeholder: s.placeholder.into(), masked: Some(mask(v)) })
}

pub fn delete(id: &str) -> AppResult<()> {
    source(id)?;
    match entry(id)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(keychain_error(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// These are refused before the keychain is touched.
    #[test]
    fn bad_keys_are_refused_up_front() {
        let big = "k".repeat(crate::limits::KEY_MAX + 1);
        assert_eq!(set("github", &big).unwrap_err().code, ErrorCode::TooLarge);
        assert_eq!(set("github", "abc\u{7}def").unwrap_err().code, ErrorCode::Invalid);
        assert_eq!(set("github", "ab cd").unwrap_err().code, ErrorCode::Invalid);
        assert_eq!(set("nope", "abc").unwrap_err().code, ErrorCode::Invalid);
        assert_eq!(set("censys", "nocolon").unwrap_err().code, ErrorCode::Invalid);
    }

    #[test]
    fn masks_never_reveal_more_than_the_last_four() {
        // A long key with a vendor prefix: prefix, fixed dots, last four.
        assert_eq!(mask("ghp_abcdefghijklmnop3f2a"), "ghp_••••••••3f2a");
        // A long key without one: last four only.
        assert_eq!(mask("0123456789abcdefABCD"), "••••••••ABCD");
        // A prefix must be letters then an underscore; anything else is not shown.
        assert_eq!(mask("sk-0123456789abcdef9999"), "••••••••9999");
        assert_eq!(mask("a1b_0123456789abcdef9999"), "••••••••9999");
        // Below 16 characters nothing is shown, and the dots do not give the length away.
        assert_eq!(mask("short"), "••••••••");
        assert_eq!(mask("123456789012345"), "••••••••");
        assert_eq!(mask(""), "••••••••");
        assert_eq!(mask("0123456789abcdef"), "••••••••cdef");
        assert!(!mask("ghp_abcdefghijklmnop3f2a").contains("abcdef"));
        // Multi-byte characters are counted as characters, not bytes.
        assert_eq!(mask("ключ-ключ-ключ-ключ"), "••••••••ключ");
    }

    /// Whatever the key, at most 4 + 5 of its characters are ever shown.
    #[test]
    fn mask_shows_at_most_nine_characters() {
        for n in 0..80 {
            let key: String = (0..n).map(|i| char::from(b'a' + (i % 26) as u8)).collect();
            let shown = mask(&key).chars().filter(|&c| c != '•').count();
            assert!(shown <= 9, "{n}: {shown}");
            if n < MASK_REVEAL_FROM {
                assert_eq!(shown, 0);
            }
        }
    }
}
