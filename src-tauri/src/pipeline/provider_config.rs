//! subfinder's provider config (§9.6): API keys from the OS keychain go to subfinder in a
//! short-lived temporary file, never in arguments or logs (RUN-11). The file lives in the
//! engagement's `tmp/` folder, which only the current OS user can use (`private`), and is deleted
//! when the chunk ends, when the next run starts, when crash recovery finds an interrupted run,
//! and for every engagement when Reconio starts (§19).

use crate::keys;
use std::io::Write;
use std::path::{Path, PathBuf};

/// The two temporary files one subfinder invocation needs. Deleted on drop.
pub struct TempConfig {
    pub config: PathBuf,
    pub provider_config: PathBuf,
}

impl Drop for TempConfig {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.config);
        let _ = std::fs::remove_file(&self.provider_config);
    }
}

pub fn tmp_dir(engagement_folder: &Path) -> PathBuf {
    engagement_folder.join("tmp")
}

/// Removes anything a crashed run left behind.
pub fn clean(engagement_folder: &Path) {
    let _ = std::fs::remove_dir_all(tmp_dir(engagement_folder));
}

/// Removes the temporary files of every engagement. At start-up no run exists yet, so anything
/// found is left over from a crash or a forced kill, and holds keys that should not stay on disk.
pub fn clean_all(data_root: &Path) {
    // A key test that was cut short leaves its file here (keytest.rs).
    clean(&data_root.join("keytest"));
    let Ok(entries) = std::fs::read_dir(data_root.join("engagements")) else { return };
    for e in entries.flatten() {
        clean(&e.path());
    }
}

/// One YAML entry: `source:\n  - 'key'\n`, with `'` doubled as YAML requires.
pub fn yaml(keys: &[(String, String)]) -> String {
    let mut out = String::new();
    for (source, key) in keys {
        out.push_str(&format!("{source}:\n  - '{}'\n", key.replace('\'', "''")));
    }
    out
}

fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    // On Windows the file inherits the single-user DACL of the folder (`private::create_dir`).
    let mut f = opts.open(path)?;
    f.write_all(text.as_bytes())?;
    f.sync_all()
}

/// Keys saved in the keychain, by source id. A keychain that cannot be read gives no keys:
/// the run continues with the free sources.
pub fn saved_keys() -> Vec<(String, String)> {
    keys::SOURCES
        .iter()
        .filter_map(|s| keys::get(s.id).ok().flatten().map(|k| (s.id.to_string(), k)))
        // A key with a control character was not saved by Reconio; it is not put in a YAML file.
        .filter(|(_, k)| !k.is_empty() && !k.chars().any(char::is_control))
        .collect()
}

pub fn write(engagement_folder: &Path, keys: &[(String, String)]) -> std::io::Result<TempConfig> {
    let dir = tmp_dir(engagement_folder);
    if keys.is_empty() {
        std::fs::create_dir_all(&dir)?;
    } else {
        // Fail closed: keys are never written where other accounts could read them.
        super::private::create_dir(&dir).map_err(|e| std::io::Error::new(e.kind(), format!("could not restrict the temporary folder to your account: {e}")))?;
    }
    let id = uuid::Uuid::new_v4().simple().to_string();
    let t = TempConfig { config: dir.join(format!("sf-{id}.yaml")), provider_config: dir.join(format!("sf-pc-{id}.yaml")) };
    write_private(&t.config, "")?;
    write_private(&t.provider_config, &yaml(keys))?;
    Ok(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_and_deletes() {
        let dir = tempfile::tempdir().unwrap();
        let keys = vec![("github".to_string(), "ghp_a'b".to_string())];
        let t = write(dir.path(), &keys).unwrap();
        let text = std::fs::read_to_string(&t.provider_config).unwrap();
        assert_eq!(text, "github:\n  - 'ghp_a''b'\n");
        let (a, b) = (t.config.clone(), t.provider_config.clone());
        drop(t);
        assert!(!a.exists() && !b.exists(), "temp files are deleted when the chunk ends");
        clean(dir.path());
        assert!(!tmp_dir(dir.path()).exists());
    }

    #[test]
    fn a_crash_leaves_nothing_after_the_next_start() {
        let root = tempfile::tempdir().unwrap();
        let folders: Vec<_> = ["a", "b"].iter().map(|n| root.path().join("engagements").join(n)).collect();
        let mut left = Vec::new();
        for f in &folders {
            std::fs::create_dir_all(f).unwrap();
            // A run that died: the guard never ran its Drop.
            let t = write(f, &[("github".to_string(), "ghp_secretsecretsecret".to_string())]).unwrap();
            left.push((t.config.clone(), t.provider_config.clone()));
            std::mem::forget(t);
            assert!(left.last().unwrap().1.is_file());
        }
        // A key test that was cut short leaves its file in a folder of its own.
        let keytest = root.path().join("keytest");
        let t = write(&keytest, &[("github".to_string(), "ghp_secretsecretsecret".to_string())]).unwrap();
        let stale = t.provider_config.clone();
        std::mem::forget(t);
        clean_all(root.path());
        assert!(!stale.exists() && !tmp_dir(&keytest).exists());
        for (c, p) in left {
            assert!(!c.exists() && !p.exists());
        }
        for f in &folders {
            assert!(f.is_dir() && !tmp_dir(f).exists(), "only the temporary folder goes");
        }
        // Nothing to clean is not an error.
        clean_all(&root.path().join("missing"));
    }

    #[test]
    fn the_key_file_is_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let t = write(dir.path(), &[("github".to_string(), "k".to_string())]).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&t.provider_config), 0o600);
            assert_eq!(mode(&tmp_dir(dir.path())), 0o700);
        }
        #[cfg(windows)]
        {
            // The DACL itself is checked in `private::tests`; here, that the file made through
            // `write` sits in a folder that was restricted, and is still ours to read and delete.
            assert!(std::fs::read_to_string(&t.provider_config).unwrap().contains("github"));
        }
        let p = t.provider_config.clone();
        drop(t);
        assert!(!p.exists());
    }
}
