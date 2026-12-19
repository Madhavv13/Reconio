//! Tool packs (UPD-06, PRD 9.6): groundwork only.
//!
//! A tool pack is a newer build of subfinder, dnsx or httpx that Reconio has tested and signed,
//! delivered without a full app update. This module defines the signed manifest format and the
//! checks that decide whether an installed pack may be used. It contains **no download code**: there
//! is no tool-pack service yet (`privacy::TOOLPACK_ENDPOINT` is None) and the public key below is
//! empty, so in this build verification always refuses and the bundled sidecars are always used.
//!
//! Layout under `<app data>/Reconio/tools/`:
//! - `manifest.json`: a [`SignedManifest`].
//! - `<tool>/<version>/<tool>[.exe]`: the binary.
//!
//! A pack is used only if its manifest signature verifies against the build's public key, the
//! manifest has an entry for this tool and this platform, the running app is new enough
//! (`min_app`), and the binary's SHA-256 equals the entry's.

use super::{Tool, sha256_file};
use crate::error::{AppError, AppResult, ErrorCode};
use crate::privacy::{self, Toggle};
use crate::settings::Privacy;
use base64::Engine as _;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The manifest schema this build understands.
pub const SCHEMA: u32 = 1;

/// One tool build in the manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackEntry {
    /// `subfinder`, `dnsx` or `httpx`.
    pub tool: String,
    pub version: String,
    /// A Rust target triple, for example `x86_64-pc-windows-msvc`.
    pub platform: String,
    pub url: String,
    /// SHA-256 of the binary, 64 lowercase hex characters.
    pub sha256: String,
    /// The oldest Reconio version that may use this pack (SemVer).
    pub min_app: String,
}

/// What is signed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackManifest {
    pub schema: u32,
    /// Seconds since 1970, when the manifest was signed.
    pub issued_at: i64,
    pub tools: Vec<PackEntry>,
}

/// The file on disk and on the wire. `payload` is the manifest's JSON text exactly as it was signed,
/// so the signature never depends on how JSON is re-serialized. `signature` is the Ed25519
/// signature of those bytes, base64.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedManifest {
    pub payload: String,
    pub signature: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackError {
    /// The build has no public key, so nothing can be verified.
    NoKey,
    BadKey,
    BadSignature,
    Malformed,
    UnsupportedSchema(u32),
}

impl std::fmt::Display for PackError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            PackError::NoKey => "This build has no tool-pack public key, so no tool pack can be verified.",
            PackError::BadKey => "The tool-pack public key in this build is not valid.",
            PackError::BadSignature => "The tool manifest's signature does not verify.",
            PackError::Malformed => "The tool manifest is not valid.",
            PackError::UnsupportedSchema(_) => "The tool manifest is from a newer format than this Reconio understands.",
        })
    }
}

/// Verifies `signed` against an Ed25519 public key (64 hex characters) and returns the manifest.
/// An empty key refuses everything.
pub fn verify(signed: &SignedManifest, public_key_hex: &str) -> Result<PackManifest, PackError> {
    let key = public_key_hex.trim();
    if key.is_empty() {
        return Err(PackError::NoKey);
    }
    let bytes: [u8; 32] = hex::decode(key).ok().and_then(|b| b.try_into().ok()).ok_or(PackError::BadKey)?;
    let key = VerifyingKey::from_bytes(&bytes).map_err(|_| PackError::BadKey)?;
    let sig = base64::engine::general_purpose::STANDARD
        .decode(signed.signature.trim())
        .ok()
        .and_then(|b| Signature::from_slice(&b).ok())
        .ok_or(PackError::BadSignature)?;
    key.verify(signed.payload.as_bytes(), &sig).map_err(|_| PackError::BadSignature)?;
    let m: PackManifest = serde_json::from_str(&signed.payload).map_err(|_| PackError::Malformed)?;
    if m.schema != SCHEMA {
        return Err(PackError::UnsupportedSchema(m.schema));
    }
    Ok(m)
}

/// The same, against this build's key (empty in this build, so it always refuses).
pub fn verify_with_build_key(signed: &SignedManifest) -> Result<PackManifest, PackError> {
    verify(signed, privacy::TOOLPACK_PUBKEY)
}

/// A pack that passed every check and may be used instead of the bundled sidecar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verified {
    pub path: PathBuf,
    pub version: String,
    pub sha256: String,
}

fn safe_component(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s != "." && s != ".." && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+' | '_'))
}

/// True when `min_app` (SemVer) is not newer than `app`. An unreadable version refuses.
fn app_is_new_enough(app: &str, min_app: &str) -> bool {
    match (semver::Version::parse(app), semver::Version::parse(min_app)) {
        (Ok(a), Ok(m)) => a >= m,
        _ => false,
    }
}

/// The installed pack for `tool` under `root` (the app data folder), if one passes every check.
/// Reads nothing when `public_key_hex` is empty.
pub fn installed(root: &Path, tool: Tool, public_key_hex: &str, app_version: &str, platform: &str) -> Option<Verified> {
    if public_key_hex.trim().is_empty() {
        return None;
    }
    let dir = root.join("tools");
    // The manifest is small; a huge file is not one.
    let text = std::fs::read_to_string(dir.join("manifest.json")).ok().filter(|t| t.len() <= 1024 * 1024)?;
    let signed: SignedManifest = serde_json::from_str(&text).ok()?;
    let manifest = verify(&signed, public_key_hex).ok()?;
    let entry = manifest.tools.iter().find(|e| e.tool == tool.name() && e.platform == platform && app_is_new_enough(app_version, &e.min_app))?;
    if !safe_component(&entry.version) {
        return None;
    }
    let path = dir.join(tool.name()).join(&entry.version).join(format!("{}{}", tool.name(), std::env::consts::EXE_SUFFIX));
    if !path.is_file() || !sha256_file(&path).is_ok_and(|h| h.eq_ignore_ascii_case(&entry.sha256)) {
        return None;
    }
    Some(Verified { path, version: entry.version.clone(), sha256: entry.sha256.to_lowercase() })
}

/// The tool-pack check (SET-08, UPD-06). It runs only when Check for updates is on, and only when
/// this build has a tool-pack service. In this build it has none, so after the switch it refuses
/// with `NotConfigured` and makes no connection. The download is not written: it is added together
/// with the service and its endpoint, and no code path reaches the network before then.
pub fn check_for_packs(p: &Privacy) -> AppResult<()> {
    privacy::allow(p, Toggle::Updates)?;
    if privacy::TOOLPACK_ENDPOINT.is_none_or(str::is_empty) || privacy::TOOLPACK_PUBKEY.is_empty() {
        return Err(AppError::new(ErrorCode::NotConfigured, "Tool packs are not set up in this build. Reconio uses the tools bundled with it."));
    }
    Err(AppError::new(ErrorCode::NotConfigured, "Tool-pack downloads are not built yet."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use sha2::{Digest, Sha256};

    /// A key pair made for the test: the seed is 32 random bytes.
    fn keypair() -> (SigningKey, String) {
        let mut seed = [0u8; 32];
        seed[..16].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
        seed[16..].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
        let sk = SigningKey::from_bytes(&seed);
        let hex_pub = hex::encode(sk.verifying_key().to_bytes());
        (sk, hex_pub)
    }

    fn sign(sk: &SigningKey, m: &PackManifest) -> SignedManifest {
        let payload = serde_json::to_string(m).unwrap();
        let signature = base64::engine::general_purpose::STANDARD.encode(sk.sign(payload.as_bytes()).to_bytes());
        SignedManifest { payload, signature }
    }

    fn entry(tool: &str, version: &str, bytes: &[u8]) -> PackEntry {
        PackEntry {
            tool: tool.into(),
            version: version.into(),
            platform: "x86_64-pc-windows-msvc".into(),
            url: "https://tools.example.invalid/dnsx".into(),
            sha256: hex::encode(Sha256::digest(bytes)),
            min_app: "0.1.0".into(),
        }
    }

    fn manifest(tools: Vec<PackEntry>) -> PackManifest {
        PackManifest { schema: SCHEMA, issued_at: 1_760_000_000, tools }
    }

    #[test]
    fn a_signed_manifest_verifies_and_round_trips() {
        let (sk, pk) = keypair();
        let m = manifest(vec![entry("dnsx", "1.4.0", b"x")]);
        let signed = sign(&sk, &m);
        assert_eq!(verify(&signed, &pk), Ok(m.clone()));
        // The wire form is plain JSON with the fields the format names.
        let json = serde_json::to_value(&m.tools[0]).unwrap();
        for f in ["tool", "version", "platform", "url", "sha256", "min_app"] {
            assert!(json.get(f).is_some(), "{f}");
        }
        let again: SignedManifest = serde_json::from_str(&serde_json::to_string(&signed).unwrap()).unwrap();
        assert_eq!(verify(&again, &pk), Ok(m));
    }

    #[test]
    fn this_build_has_no_key_so_it_refuses_even_a_valid_signature() {
        assert_eq!(privacy::TOOLPACK_PUBKEY, "", "the key is the founder's to supply");
        let (sk, _) = keypair();
        let signed = sign(&sk, &manifest(vec![]));
        assert_eq!(verify_with_build_key(&signed), Err(PackError::NoKey));
        assert_eq!(verify(&signed, ""), Err(PackError::NoKey));
        assert_eq!(verify(&signed, "   "), Err(PackError::NoKey));
    }

    #[test]
    fn a_changed_payload_a_wrong_key_or_a_bad_signature_is_refused() {
        let (sk, pk) = keypair();
        let signed = sign(&sk, &manifest(vec![entry("dnsx", "1.4.0", b"x")]));
        let tampered = SignedManifest { payload: signed.payload.replace("1.4.0", "9.9.9"), signature: signed.signature.clone() };
        assert_eq!(verify(&tampered, &pk), Err(PackError::BadSignature));
        let (_, other) = keypair();
        assert_eq!(verify(&signed, &other), Err(PackError::BadSignature));
        assert_eq!(verify(&SignedManifest { signature: "!!!".into(), ..signed.clone() }, &pk), Err(PackError::BadSignature));
        assert_eq!(verify(&SignedManifest { signature: String::new(), ..signed.clone() }, &pk), Err(PackError::BadSignature));
        assert_eq!(verify(&signed, "zz"), Err(PackError::BadKey));
        assert_eq!(verify(&signed, &pk[..62]), Err(PackError::BadKey));
    }

    #[test]
    fn a_signed_but_unreadable_or_newer_manifest_is_refused() {
        let (sk, pk) = keypair();
        let payload = "{\"not\":\"a manifest\"}".to_string();
        let signature = base64::engine::general_purpose::STANDARD.encode(sk.sign(payload.as_bytes()).to_bytes());
        assert_eq!(verify(&SignedManifest { payload, signature }, &pk), Err(PackError::Malformed));
        let newer = PackManifest { schema: SCHEMA + 1, ..manifest(vec![]) };
        assert_eq!(verify(&sign(&sk, &newer), &pk), Err(PackError::UnsupportedSchema(SCHEMA + 1)));
    }

    /// Lays out `<root>/tools/` as an installed pack would be.
    fn install(root: &Path, sk: &SigningKey, e: PackEntry, bytes: &[u8]) {
        let dir = root.join("tools").join(&e.tool).join(&e.version);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{}{}", e.tool, std::env::consts::EXE_SUFFIX)), bytes).unwrap();
        std::fs::write(root.join("tools").join("manifest.json"), serde_json::to_string(&sign(sk, &manifest(vec![e]))).unwrap()).unwrap();
    }

    const PLATFORM: &str = "x86_64-pc-windows-msvc";

    #[test]
    fn a_verified_pack_with_a_matching_hash_is_found() {
        let (sk, pk) = keypair();
        let dir = tempfile::tempdir().unwrap();
        install(dir.path(), &sk, entry("dnsx", "1.4.0", b"new dnsx"), b"new dnsx");
        let v = installed(dir.path(), Tool::Dnsx, &pk, "0.1.0", PLATFORM).unwrap();
        assert_eq!(v.version, "1.4.0");
        assert!(v.path.ends_with(format!("dnsx{}", std::env::consts::EXE_SUFFIX)));
        // Another tool, and another platform, have no entry.
        assert!(installed(dir.path(), Tool::Httpx, &pk, "0.1.0", PLATFORM).is_none());
        assert!(installed(dir.path(), Tool::Dnsx, &pk, "0.1.0", "aarch64-apple-darwin").is_none());
    }

    #[test]
    fn a_pack_is_not_used_when_any_check_fails() {
        let (sk, pk) = keypair();
        let dir = tempfile::tempdir().unwrap();
        install(dir.path(), &sk, entry("dnsx", "1.4.0", b"new dnsx"), b"new dnsx");
        // The build has no key: the same files are ignored.
        assert!(installed(dir.path(), Tool::Dnsx, "", "0.1.0", PLATFORM).is_none());
        // Signed by someone else.
        assert!(installed(dir.path(), Tool::Dnsx, &keypair().1, "0.1.0", PLATFORM).is_none());
        // The binary was replaced after install: the SHA-256 differs.
        std::fs::write(dir.path().join("tools/dnsx/1.4.0").join(format!("dnsx{}", std::env::consts::EXE_SUFFIX)), b"evil").unwrap();
        assert!(installed(dir.path(), Tool::Dnsx, &pk, "0.1.0", PLATFORM).is_none());
        // The binary is gone.
        std::fs::remove_dir_all(dir.path().join("tools/dnsx")).unwrap();
        assert!(installed(dir.path(), Tool::Dnsx, &pk, "0.1.0", PLATFORM).is_none());
        // No tools folder at all.
        assert!(installed(tempfile::tempdir().unwrap().path(), Tool::Dnsx, &pk, "0.1.0", PLATFORM).is_none());
    }

    #[test]
    fn a_pack_for_a_newer_app_is_not_used() {
        let (sk, pk) = keypair();
        let dir = tempfile::tempdir().unwrap();
        let mut e = entry("dnsx", "1.4.0", b"x");
        e.min_app = "0.2.0".into();
        install(dir.path(), &sk, e, b"x");
        assert!(installed(dir.path(), Tool::Dnsx, &pk, "0.1.0", PLATFORM).is_none());
        assert!(installed(dir.path(), Tool::Dnsx, &pk, "0.2.0", PLATFORM).is_some());
        assert!(installed(dir.path(), Tool::Dnsx, &pk, "not a version", PLATFORM).is_none());
    }

    #[test]
    fn a_version_cannot_point_outside_the_tools_folder() {
        let (sk, pk) = keypair();
        let dir = tempfile::tempdir().unwrap();
        for bad in ["../x", "..", "a/b", "a\\b", ""] {
            install(dir.path(), &sk, entry("dnsx", "1.4.0", b"x"), b"x");
            let signed = sign(&sk, &manifest(vec![entry("dnsx", bad, b"x")]));
            std::fs::write(dir.path().join("tools/manifest.json"), serde_json::to_string(&signed).unwrap()).unwrap();
            assert!(installed(dir.path(), Tool::Dnsx, &pk, "0.1.0", PLATFORM).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn the_tool_pack_check_makes_no_connection_when_off_or_not_set_up() {
        let off = Privacy { check_for_updates: false, send_crash_reports: false, send_usage_statistics: false };
        assert_eq!(check_for_packs(&off).unwrap_err().code, ErrorCode::PrivacyOff);
        let on = Privacy { check_for_updates: true, ..off };
        assert_eq!(check_for_packs(&on).unwrap_err().code, ErrorCode::NotConfigured);
    }
}
