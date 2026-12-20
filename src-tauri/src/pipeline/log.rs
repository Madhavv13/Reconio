//! The run log (RUN-10): every line goes to `logs/<run_id>.log` as NDJSON (rotated at 50 MB,
//! §10.1) and to the UI in batches. Lines never carry API keys: keys only ever reach subfinder
//! through the temporary provider config file, and any saved key that a tool still echoes in its
//! own output (an error message, a debug line) is replaced before the line is stored or shown.

use super::private;
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use ts_rs::TS;

pub const ROTATE_AT: u64 = 50 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum Level {
    Info,
    Ok,
    Warn,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct LogLine {
    /// Unix time in milliseconds.
    #[ts(type = "number")]
    pub t: i64,
    /// `reconio` or the tool name.
    pub tool: String,
    pub level: Level,
    pub msg: String,
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

pub fn path(engagement_folder: &Path, run_id: i64) -> PathBuf {
    engagement_folder.join("logs").join(format!("{run_id}.log"))
}

struct Sink {
    file: Option<BufWriter<File>>,
    bytes: u64,
    /// Lines not yet sent to the UI.
    pending: Vec<LogLine>,
}

pub struct RunLog {
    path: PathBuf,
    sink: Mutex<Sink>,
    /// Saved key values to hide from every line.
    secrets: Mutex<Vec<String>>,
}

/// Keys shorter than this are not hidden: they would also match ordinary words in a log line.
const MIN_SECRET: usize = 6;

/// What replaces a hidden key.
pub const REDACTED: &str = "••••";

/// The strings to hide for a key: the key, and for `id:secret` pairs each part.
pub fn secrets_of(keys: &[(String, String)]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (_, k) in keys {
        for part in std::iter::once(k.as_str()).chain(k.split(':')) {
            if part.chars().count() >= MIN_SECRET && !out.iter().any(|o| o == part) {
                out.push(part.to_string());
            }
        }
    }
    // Longest first, so a pair is hidden whole before its parts.
    out.sort_by_key(|s| std::cmp::Reverse(s.len()));
    out
}

/// Replaces every one of `secrets` (from `secrets_of`) in `msg`. The run log and Test key (SET-01)
/// both scrub tool output with this, so there is one rule for what counts as a key.
pub fn redact_with(secrets: &[String], msg: String) -> String {
    secrets.iter().fold(msg, |m, s| if m.contains(s.as_str()) { m.replace(s.as_str(), REDACTED) } else { m })
}

impl RunLog {
    /// Opens the run's log file. If `logs/` or the file is a link, nothing is written there: the
    /// log stays on screen only, with a line that says why.
    pub fn open(engagement_folder: &Path, run_id: i64) -> RunLog {
        let path = path(engagement_folder, run_id);
        let dir = path.parent().unwrap_or(engagement_folder);
        let (file, problem) = match private::refuse_link(dir)
            .and_then(|_| std::fs::create_dir_all(dir))
            .and_then(|_| private::refuse_link(dir))
            .and_then(|_| private::refuse_link(&path))
        {
            Ok(()) => (OpenOptions::new().create(true).append(true).open(&path).ok(), None),
            Err(e) => (None, Some(format!("The log is not written to disk: {e}"))),
        };
        let bytes = file.as_ref().and_then(|f| f.metadata().ok()).map(|m| m.len()).unwrap_or(0);
        let log = RunLog { path, sink: Mutex::new(Sink { file: file.map(BufWriter::new), bytes, pending: Vec::new() }), secrets: Mutex::new(Vec::new()) };
        if let Some(p) = problem {
            log.push("reconio", Level::Error, p);
        }
        log
    }

    /// Hides these keys in every line from now on.
    pub fn hide_keys(&self, keys: &[(String, String)]) {
        *self.secrets.lock().unwrap_or_else(|p| p.into_inner()) = secrets_of(keys);
    }

    fn redact(&self, msg: String) -> String {
        redact_with(&self.secrets.lock().unwrap_or_else(|p| p.into_inner()), msg)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn push(&self, tool: &str, level: Level, msg: impl Into<String>) {
        let line = LogLine { t: now_ms(), tool: tool.to_string(), level, msg: self.redact(msg.into()) };
        let mut s = self.sink.lock().unwrap_or_else(|p| p.into_inner());
        if let Ok(json) = serde_json::to_string(&line) {
            if s.bytes + json.len() as u64 > ROTATE_AT {
                if let Some(mut f) = s.file.take() {
                    let _ = f.flush();
                }
                let _ = std::fs::rename(&self.path, self.path.with_extension("log.1"));
                s.file = File::create(&self.path).ok().map(BufWriter::new);
                s.bytes = 0;
            }
            if let Some(f) = s.file.as_mut() {
                let _ = writeln!(f, "{json}");
                s.bytes += json.len() as u64 + 1;
            }
        }
        s.pending.push(line);
    }

    /// Lines for the UI since the last call; also flushes the file.
    pub fn take(&self) -> Vec<LogLine> {
        let mut s = self.sink.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(f) = s.file.as_mut() {
            let _ = f.flush();
        }
        std::mem::take(&mut s.pending)
    }
}

/// The last `limit` lines of a run's log file, for a Pipeline screen opened mid-run.
pub fn tail(engagement_folder: &Path, run_id: i64, limit: usize) -> Vec<LogLine> {
    let p = path(engagement_folder, run_id);
    // A log reached through a link is not read: it may be any file.
    if p.parent().is_some_and(|d| private::refuse_link(d).is_err()) || private::refuse_link(&p).is_err() {
        return Vec::new();
    }
    let Ok(f) = File::open(&p) else { return Vec::new() };
    let mut out: std::collections::VecDeque<LogLine> = std::collections::VecDeque::with_capacity(limit);
    for line in BufReader::new(f).lines().map_while(Result::ok) {
        if let Ok(l) = serde_json::from_str::<LogLine>(&line) {
            if out.len() == limit {
                out.pop_front();
            }
            out.push_back(l);
        }
    }
    out.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_ndjson_and_reads_the_tail() {
        let dir = tempfile::tempdir().unwrap();
        let log = RunLog::open(dir.path(), 7);
        for i in 0..5 {
            log.push("dnsx", Level::Info, format!("line {i}"));
        }
        assert_eq!(log.take().len(), 5);
        assert!(log.take().is_empty());
        let t = tail(dir.path(), 7, 2);
        assert_eq!(t.iter().map(|l| l.msg.as_str()).collect::<Vec<_>>(), vec!["line 3", "line 4"]);
    }

    #[test]
    fn saved_keys_never_reach_the_file_or_the_screen() {
        let dir = tempfile::tempdir().unwrap();
        let log = RunLog::open(dir.path(), 1);
        let keys = vec![
            ("github".to_string(), "ghp_abcdefghijklmnop3f2a".to_string()),
            ("censys".to_string(), "idid1234:secretsecret5678".to_string()),
            ("short".to_string(), "abc".to_string()),
        ];
        log.hide_keys(&keys);
        log.push("subfinder", Level::Warn, "github: 401 for token ghp_abcdefghijklmnop3f2a, retry");
        log.push("subfinder", Level::Warn, "censys auth idid1234:secretsecret5678 failed; id idid1234 secret secretsecret5678");
        log.push("subfinder", Level::Info, "abc stays: too short to hide without hiding words");
        let shown = log.take();
        let file = std::fs::read_to_string(path(dir.path(), 1)).unwrap();
        for text in shown.iter().map(|l| l.msg.clone()).chain(std::iter::once(file)) {
            for k in ["ghp_abcdefghijklmnop3f2a", "idid1234", "secretsecret5678"] {
                assert!(!text.contains(k), "{k} leaked: {text}");
            }
        }
        assert_eq!(shown[0].msg, "github: 401 for token ••••, retry");
        assert_eq!(shown[1].msg, "censys auth •••• failed; id •••• secret ••••");
        assert!(shown[2].msg.starts_with("abc stays"));
    }

    #[test]
    fn a_log_folder_that_is_a_link_is_not_written_to_or_read() {
        let dir = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        std::fs::write(elsewhere.path().join("5.log"), "{\"t\":1,\"tool\":\"x\",\"level\":\"info\",\"msg\":\"not a log of this run\"}\n").unwrap();
        private::make_dir_link(&dir.path().join("logs"), elsewhere.path());
        let log = RunLog::open(dir.path(), 5);
        log.push("dnsx", Level::Info, "a line");
        let shown = log.take();
        assert!(shown.iter().any(|l| l.level == Level::Error && l.msg.contains("not written to disk")), "the screen says why: {shown:?}");
        assert!(shown.iter().any(|l| l.msg == "a line"), "the log is still shown");
        assert_eq!(std::fs::read_dir(elsewhere.path()).unwrap().count(), 1, "nothing was added to the folder the link points to");
        assert!(!std::fs::read_to_string(elsewhere.path().join("5.log")).unwrap().contains("a line"));
        assert!(tail(dir.path(), 5, 10).is_empty(), "a file behind a link is not read as this run's log");
    }
}
