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
    /// Whether subfinder's answer for example.com depends on the key being valid, so that Test key can tell a
    /// wrong key from a right one. Shodan answered with results for a key that does not exist (observed with
    /// subfinder 2.17.0), so a result from it proves nothing.
    pub verifiable: bool,
}

pub const SOURCES: &[Source] = &[
    Source { id: "github", label: "GitHub", placeholder: "Paste API key", verifiable: true },
    Source { id: "chaos", label: "Chaos", placeholder: "Paste API key", verifiable: true },
    Source { id: "securitytrails", label: "SecurityTrails", placeholder: "Paste API key", verifiable: true },
    Source { id: "virustotal", label: "VirusTotal", placeholder: "Paste API key", verifiable: true },
    Source { id: "censys", label: "Censys", placeholder: "Paste API ID and secret as id:secret", verifiable: true },
    Source { id: "shodan", label: "Shodan", placeholder: "Paste API key", verifiable: false },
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

pub fn source(id: &str) -> AppResult<&'static Source> {
    SOURCES.iter().find(|s| s.id == id).ok_or_else(|| AppError::new(ErrorCode::Invalid, format!("Unknown source {id}.")))
}

/// Why a store could not do what was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreError {
    /// There is no keychain to talk to: on Linux, no Secret Service is running (SET-02).
    Unavailable(String),
    Other(String),
}

/// Somewhere keys can be kept. The OS keychain is one; tests supply others (a seam so the Linux
/// "no Secret Service" path can be tested on any machine).
pub trait KeyStore: Send + Sync {
    fn get(&self, id: &str) -> Result<Option<String>, StoreError>;
    fn set(&self, id: &str, value: &str) -> Result<(), StoreError>;
    fn delete(&self, id: &str) -> Result<(), StoreError>;
}

/// Windows Credential Manager, macOS Keychain, or the Secret Service on Linux.
struct OsKeychain;

fn entry(id: &str) -> Result<keyring::Entry, StoreError> {
    keyring::Entry::new(SERVICE, &format!("apikey:{id}")).map_err(store_error)
}

fn store_error(e: keyring::Error) -> StoreError {
    match e {
        // These two mean there is no usable keychain, not that one key is wrong.
        keyring::Error::NoStorageAccess(_) | keyring::Error::PlatformFailure(_) => StoreError::Unavailable(e.to_string()),
        e => StoreError::Other(e.to_string()),
    }
}

impl KeyStore for OsKeychain {
    fn get(&self, id: &str) -> Result<Option<String>, StoreError> {
        match entry(id)?.get_password() {
            Ok(k) => Ok(Some(k)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(store_error(e)),
        }
    }
    fn set(&self, id: &str, value: &str) -> Result<(), StoreError> {
        entry(id)?.set_password(value).map_err(store_error)
    }
    fn delete(&self, id: &str) -> Result<(), StoreError> {
        match entry(id)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(store_error(e)),
        }
    }
}

#[cfg(target_os = "windows")]
const OS_NAME: &str = "Windows Credential Manager";
#[cfg(target_os = "macos")]
const OS_NAME: &str = "the macOS Keychain";
#[cfg(target_os = "linux")]
const OS_NAME: &str = "the Secret Service keyring";
#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
const OS_NAME: &str = "the OS keychain";

/// Session-only keys are offered only on Linux, where a desktop may have no keyring (SET-02).
/// Windows and macOS always have one.
const SESSION_OFFERED: bool = cfg!(target_os = "linux");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum StorageKind {
    /// Keys are in the OS keychain.
    OsKeychain,
    /// The user chose to keep keys in memory for this session only.
    SessionOnly,
    /// There is no keychain and the user has not chosen session-only keys: keys cannot be saved.
    Unavailable,
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct KeyStorage {
    pub kind: StorageKind,
    /// The keychain's name, for example `Windows Credential Manager`.
    pub os_name: String,
    /// Session-only keys can be chosen now.
    pub can_use_session_only: bool,
    /// What to tell the user, in UI words.
    pub message: String,
}

/// Where keys go. Keys are never written anywhere but the keychain or this process's memory:
/// when no keychain exists, nothing is saved until the user chooses session-only keys.
pub struct Keys {
    os: Box<dyn KeyStore>,
    session: std::sync::Mutex<std::collections::HashMap<String, String>>,
    session_only: std::sync::atomic::AtomicBool,
    session_offered: bool,
}

fn unavailable_message(os_name: &str, offered: bool) -> String {
    if offered {
        format!(
            "{os_name} is not available, so Reconio cannot save keys. Reconio never stores keys in plain text. Start a keyring such as GNOME Keyring or KWallet and reopen Reconio, or keep keys for this session only: they are held in memory and are gone when you close Reconio."
        )
    } else {
        format!("{os_name} is not available, so Reconio cannot save keys. Reconio never stores keys in plain text.")
    }
}

impl Keys {
    pub fn new(os: Box<dyn KeyStore>, session_offered: bool) -> Keys {
        Keys { os, session: Default::default(), session_only: Default::default(), session_offered }
    }

    fn session(&self) -> std::sync::MutexGuard<'_, std::collections::HashMap<String, String>> {
        self.session.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn in_session(&self) -> bool {
        self.session_only.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// True unless the keychain reports that it is not there. A key that is merely unset is fine.
    fn os_available(&self) -> bool {
        !matches!(self.os.get("probe"), Err(StoreError::Unavailable(_)))
    }

    fn os_error(&self, e: StoreError) -> AppError {
        match e {
            StoreError::Unavailable(_) => AppError::new(ErrorCode::Io, unavailable_message(OS_NAME, self.session_offered)),
            StoreError::Other(m) => {
                AppError::new(ErrorCode::Io, format!("The OS keychain refused ({m}). Reconio never stores keys in plain text, so the key was not saved."))
            }
        }
    }

    pub fn storage(&self) -> KeyStorage {
        let os_name = OS_NAME.to_string();
        if self.in_session() {
            return KeyStorage {
                kind: StorageKind::SessionOnly,
                os_name,
                can_use_session_only: false,
                message: "Keys are held in memory for this session only. They are gone when you close Reconio, and Reconio never writes them to disk.".into(),
            };
        }
        if self.os_available() {
            return KeyStorage {
                kind: StorageKind::OsKeychain,
                message: format!("Keys are saved in {OS_NAME}. They never reach the engagement database, logs, exports or crash reports."),
                os_name,
                can_use_session_only: false,
            };
        }
        KeyStorage {
            kind: StorageKind::Unavailable,
            message: unavailable_message(OS_NAME, self.session_offered),
            os_name,
            can_use_session_only: self.session_offered,
        }
    }

    /// SET-02: the user's choice to keep keys in memory because no keychain exists. Refused while a
    /// keychain works, and on systems where it is not offered.
    pub fn use_session_only(&self) -> AppResult<KeyStorage> {
        if !self.session_offered || self.os_available() {
            return Err(AppError::new(
                ErrorCode::Invalid,
                format!("Keys are saved in {OS_NAME}. Session-only keys are offered only when no keychain is available."),
            ));
        }
        self.session_only.store(true, std::sync::atomic::Ordering::Relaxed);
        Ok(self.storage())
    }

    pub fn get(&self, id: &str) -> AppResult<Option<String>> {
        if self.in_session() {
            return Ok(self.session().get(id).cloned());
        }
        self.os.get(id).map_err(|e| self.os_error(e))
    }

    pub fn list(&self) -> AppResult<Vec<KeyStatus>> {
        // With no keychain nothing can be saved, so every source shows as not set; the screen
        // explains why through `storage`.
        let none_saved = !self.in_session() && !self.os_available();
        SOURCES
            .iter()
            .map(|s| {
                let masked = if none_saved { None } else { self.get(s.id)?.map(|k| mask(&k)) };
                Ok(KeyStatus { source: s.id.into(), label: s.label.into(), placeholder: s.placeholder.into(), masked })
            })
            .collect()
    }

    pub fn set(&self, id: &str, value: &str) -> AppResult<KeyStatus> {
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
        if self.in_session() {
            self.session().insert(id.to_string(), v.to_string());
        } else {
            self.os.set(id, v).map_err(|e| self.os_error(e))?;
        }
        Ok(KeyStatus { source: s.id.into(), label: s.label.into(), placeholder: s.placeholder.into(), masked: Some(mask(v)) })
    }

    pub fn delete(&self, id: &str) -> AppResult<()> {
        source(id)?;
        if self.in_session() {
            self.session().remove(id);
            return Ok(());
        }
        self.os.delete(id).map_err(|e| self.os_error(e))
    }
}

fn keys() -> &'static Keys {
    static KEYS: std::sync::OnceLock<Keys> = std::sync::OnceLock::new();
    KEYS.get_or_init(|| Keys::new(Box::new(OsKeychain), SESSION_OFFERED))
}

/// The key itself, for building subfinder's provider config at run time.
pub fn get(id: &str) -> AppResult<Option<String>> {
    keys().get(id)
}

pub fn list() -> AppResult<Vec<KeyStatus>> {
    keys().list()
}

pub fn set(id: &str, value: &str) -> AppResult<KeyStatus> {
    keys().set(id, value)
}

pub fn delete(id: &str) -> AppResult<()> {
    keys().delete(id)
}

pub fn storage() -> KeyStorage {
    keys().storage()
}

pub fn use_session_only() -> AppResult<KeyStorage> {
    keys().use_session_only()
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

    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A keychain double: either there (an in-memory map that counts writes) or not there at all.
    #[derive(Default)]
    struct Fake {
        gone: bool,
        map: std::sync::Mutex<std::collections::HashMap<String, String>>,
        writes: Arc<AtomicUsize>,
    }

    impl KeyStore for Fake {
        fn get(&self, id: &str) -> Result<Option<String>, StoreError> {
            if self.gone {
                return Err(StoreError::Unavailable("no secret service".into()));
            }
            Ok(self.map.lock().unwrap().get(id).cloned())
        }
        fn set(&self, id: &str, v: &str) -> Result<(), StoreError> {
            if self.gone {
                return Err(StoreError::Unavailable("no secret service".into()));
            }
            self.writes.fetch_add(1, Ordering::Relaxed);
            self.map.lock().unwrap().insert(id.into(), v.into());
            Ok(())
        }
        fn delete(&self, id: &str) -> Result<(), StoreError> {
            if self.gone {
                return Err(StoreError::Unavailable("no secret service".into()));
            }
            self.map.lock().unwrap().remove(id);
            Ok(())
        }
    }

    fn no_keyring(offered: bool) -> (Keys, Arc<AtomicUsize>) {
        let fake = Fake { gone: true, ..Default::default() };
        let writes = fake.writes.clone();
        (Keys::new(Box::new(fake), offered), writes)
    }

    #[test]
    fn with_no_keyring_nothing_is_saved_and_session_only_is_offered() {
        let (k, writes) = no_keyring(true);
        let st = k.storage();
        assert_eq!(st.kind, StorageKind::Unavailable);
        assert!(st.can_use_session_only);
        assert!(st.message.contains("never stores keys in plain text") && st.message.contains("this session only"), "{}", st.message);
        // Saving is refused and says why; the list shows every source as not set instead of failing.
        let e = k.set("github", "ghp_abcdefghijklmnop3f2a").unwrap_err();
        assert!(e.message.contains("session only"), "{}", e.message);
        assert_eq!(writes.load(Ordering::Relaxed), 0);
        assert!(k.list().unwrap().iter().all(|s| s.masked.is_none()));
        assert!(k.get("github").is_err());
    }

    #[test]
    fn session_only_keys_live_in_memory_and_never_reach_the_keychain() {
        let (k, writes) = no_keyring(true);
        let st = k.use_session_only().unwrap();
        assert_eq!(st.kind, StorageKind::SessionOnly);
        assert!(!st.can_use_session_only);
        let saved = k.set("github", "ghp_abcdefghijklmnop3f2a").unwrap();
        assert_eq!(saved.masked.as_deref(), Some("ghp_••••••••3f2a"));
        assert_eq!(k.get("github").unwrap().as_deref(), Some("ghp_abcdefghijklmnop3f2a"));
        assert_eq!(k.list().unwrap().iter().filter(|s| s.masked.is_some()).count(), 1);
        k.delete("github").unwrap();
        assert_eq!(k.get("github").unwrap(), None);
        // The same checks apply as for saved keys.
        assert_eq!(k.set("github", "a b").unwrap_err().code, ErrorCode::Invalid);
        assert_eq!(writes.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn session_only_is_not_offered_where_a_keychain_always_exists_or_works() {
        // Windows and macOS: not offered even if the keychain misbehaves.
        let (k, _) = no_keyring(false);
        assert!(!k.storage().can_use_session_only);
        assert!(k.use_session_only().is_err());
        assert!(!k.storage().message.contains("this session only"));
        // A working keychain: session-only is refused and keys go to it.
        let ok = Keys::new(Box::new(Fake::default()), true);
        assert_eq!(ok.storage().kind, StorageKind::OsKeychain);
        assert!(ok.use_session_only().is_err());
        ok.set("shodan", "0123456789abcdefABCD").unwrap();
        assert_eq!(ok.get("shodan").unwrap().as_deref(), Some("0123456789abcdefABCD"));
        ok.delete("shodan").unwrap();
        assert_eq!(ok.get("shodan").unwrap(), None);
    }

    #[test]
    fn session_only_ends_with_the_process() {
        // The choice is a flag in memory, not a saved setting: a new Keys starts asking again.
        let (a, _) = no_keyring(true);
        a.use_session_only().unwrap();
        let (b, _) = no_keyring(true);
        assert_eq!(b.storage().kind, StorageKind::Unavailable);
    }

    #[test]
    fn only_a_missing_keychain_counts_as_unavailable() {
        assert!(matches!(store_error(keyring::Error::NoStorageAccess("x".into())), StoreError::Unavailable(_)));
        assert!(matches!(store_error(keyring::Error::PlatformFailure("x".into())), StoreError::Unavailable(_)));
        assert!(matches!(store_error(keyring::Error::TooLong("k".into(), 1)), StoreError::Other(_)));
    }

    /// On Linux the keychain is the Secret Service, through keyring's `secret_service` store. Its
    /// `decode_error` wraps a locked collection, no result and a dismissed prompt as `NoStorageAccess`,
    /// and every other failure (no D-Bus session bus, no service on the bus, a broken reply) as
    /// `PlatformFailure`, each holding a boxed error of its own. Both must read as "no keychain", whatever
    /// the box holds, so the session-only choice is offered instead of a failed save. The real store only
    /// builds on Linux, so this feeds the same variants in through `store_error`.
    #[test]
    fn secret_service_failures_read_as_no_keychain() {
        #[derive(Debug)]
        struct Boxed(&'static str);
        impl std::fmt::Display for Boxed {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.0)
            }
        }
        impl std::error::Error for Boxed {}
        let wrap = |m: &'static str| -> Box<dyn std::error::Error + Send + Sync> { Box::new(Boxed(m)) };
        for m in ["Secret Service: collection is locked", "Secret Service: no result", "Secret Service: prompt dismissed"] {
            assert!(matches!(store_error(keyring::Error::NoStorageAccess(wrap(m))), StoreError::Unavailable(_)), "{m}");
        }
        for m in [
            "D-Bus: Failed to connect to socket /run/user/1000/bus: No such file or directory",
            "D-Bus: org.freedesktop.DBus.Error.ServiceUnknown: The name org.freedesktop.secrets was not provided by any .service files",
        ] {
            assert!(matches!(store_error(keyring::Error::PlatformFailure(wrap(m))), StoreError::Unavailable(_)), "{m}");
        }
        // A key that is wrong for the store is the user's to fix, not a missing keychain.
        assert!(matches!(store_error(keyring::Error::Invalid("service".into(), "empty".into())), StoreError::Other(_)));
        assert!(matches!(store_error(keyring::Error::BadEncoding(vec![0xff])), StoreError::Other(_)));
    }

    /// The Linux build must use the Secret Service and not the kernel keyutils store, which forgets keys at
    /// logout. Cargo.toml selects the feature per target; this fails if `linux-native` comes back.
    #[test]
    fn linux_uses_the_secret_service_not_keyutils() {
        let manifest = include_str!("../Cargo.toml");
        assert!(!manifest.contains("linux-native"), "linux-native is the session-scoped keyutils store");
        let linux = manifest.split_once("[target.'cfg(target_os = \"linux\")'.dependencies]").map(|(_, rest)| rest).unwrap_or_default();
        assert!(linux.contains("sync-secret-service") && linux.contains("crypto-rust"), "{linux}");
        assert!(manifest.contains("windows-native") && manifest.contains("apple-native"));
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
