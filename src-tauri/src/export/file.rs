//! The file an export is saved to: its default name and an atomic write (EXP-01, EXP-05).

use super::Spec;
use crate::error::AppResult;
use std::io::{BufWriter, Write};
use std::path::Path;

/// The longest engagement name used in a file name, in characters.
const MAX_NAME: usize = 80;
/// Names Windows won't create, with or without an extension.
const RESERVED: [&str; 22] = [
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7",
    "lpt8", "lpt9",
];

/// An engagement name made safe for a file name on Windows, macOS and Linux: path separators,
/// reserved characters and control characters become `-`, and a name Windows reserves gets a
/// leading `_`.
pub fn sanitize(name: &str) -> String {
    let cleaned: String = name.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '-' } else { c }).take(MAX_NAME).collect();
    let cleaned = cleaned.trim_matches(|c: char| c == '.' || c.is_whitespace()).to_string();
    if cleaned.is_empty() {
        return "engagement".into();
    }
    // Windows reserves a name whatever follows its first dot: `con.acme` is `con`.
    let stem = cleaned.split('.').next().unwrap_or_default().trim_end().to_ascii_lowercase();
    if RESERVED.contains(&stem.as_str()) { format!("_{cleaned}") } else { cleaned }
}

/// `<engagement>-<view>-<preset>.<format>`, such as `acme.example-live-urls.txt` (EXP-01).
pub fn default_name(engagement: &str, spec: &Spec) -> String {
    format!("{}-{}-{}.{}", sanitize(engagement), spec.view.as_str(), spec.preset.slug(), spec.format.ext())
}

/// The temporary file. A plain temporary file is private to its owner (0600), and the rename would
/// carry that over to the export, which people open from other accounts and tools. An export is an
/// ordinary document: 0644 narrowed by the umask, the same as a file any program creates (the
/// kernel applies the umask when the file is made, so no process-wide state is touched).
fn temp_in(dir: &Path) -> std::io::Result<tempfile::NamedTempFile> {
    let mut b = tempfile::Builder::new();
    b.prefix(".reconio-export-").suffix(".tmp");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        b.permissions(std::fs::Permissions::from_mode(0o644));
    }
    b.tempfile_in(dir)
}

/// Writes to a temporary file in the target folder and renames it over `path` when the write
/// has finished, so a failed or interrupted export never leaves a half-written file behind and
/// never damages one that was already there.
pub fn write_atomic<T>(path: &Path, write: impl FnOnce(&mut dyn Write) -> AppResult<T>) -> AppResult<T> {
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let mut tmp = temp_in(dir)?;
    let result = {
        let mut out = BufWriter::with_capacity(64 * 1024, tmp.as_file_mut());
        let result = write(&mut out)?;
        out.flush()?;
        result
    };
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(result)
}
