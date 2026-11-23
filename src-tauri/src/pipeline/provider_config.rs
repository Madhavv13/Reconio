//! subfinder's provider config (§9.6): API keys from the OS keychain go to subfinder in a
//! short-lived temporary file, never in arguments or logs (RUN-11). The file lives in the
//! engagement's `tmp/` folder, is readable by the OS user only, and is deleted when the chunk
//! ends and again when the next run starts (§19).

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
    // On Windows the file inherits the per-user ACL of the app data folder.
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
        .collect()
}

pub fn write(engagement_folder: &Path, keys: &[(String, String)]) -> std::io::Result<TempConfig> {
    let dir = tmp_dir(engagement_folder);
    std::fs::create_dir_all(&dir)?;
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
}
