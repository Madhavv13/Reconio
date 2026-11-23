//! The run log (RUN-10): every line goes to `logs/<run_id>.log` as NDJSON (rotated at 50 MB,
//! §10.1) and to the UI in batches. Lines never carry API keys: keys only ever reach subfinder
//! through the temporary provider config file.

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
}

impl RunLog {
    pub fn open(engagement_folder: &Path, run_id: i64) -> RunLog {
        let path = path(engagement_folder, run_id);
        let _ = std::fs::create_dir_all(path.parent().unwrap_or(engagement_folder));
        let file = OpenOptions::new().create(true).append(true).open(&path).ok();
        let bytes = file.as_ref().and_then(|f| f.metadata().ok()).map(|m| m.len()).unwrap_or(0);
        RunLog { path, sink: Mutex::new(Sink { file: file.map(BufWriter::new), bytes, pending: Vec::new() }) }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn push(&self, tool: &str, level: Level, msg: impl Into<String>) {
        let line = LogLine { t: now_ms(), tool: tool.to_string(), level, msg: msg.into() };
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
    let Ok(f) = File::open(path(engagement_folder, run_id)) else { return Vec::new() };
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
}
