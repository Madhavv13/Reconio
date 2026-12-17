//! Process supervisor (PRD §9.3). The only place in Reconio that starts a tool process.
//!
//! Every invocation:
//! - always gets `-duc` (no update check) and `-nc` (no colour), §11.2;
//! - never gets a self-update or proxy flag (RUN-14);
//! - starts with the proxy environment variables removed, because httpx >= 1.10 follows them;
//! - runs with its home and config folders pointed at an empty folder of Reconio's own, so a
//!   config file in the user's profile (`%APPDATA%\httpx\config.yaml`, `~/.config/dnsx/...`),
//!   which the tools read on their own, cannot add a proxy, a header or an upload;
//! - is tied to Reconio's lifetime: a Windows Job Object with KILL_ON_JOB_CLOSE, or a process
//!   group (plus PR_SET_PDEATHSIG on Linux), so no tool outlives Reconio (NFR-R2).

use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, watch};
use ts_rs::TS;

#[cfg(windows)]
mod job;

pub const PROXY_ENV: [&str; 8] = [
    "HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY",
    "http_proxy", "https_proxy", "all_proxy", "no_proxy",
];
/// ProjectDiscovery cloud settings. Nothing here is needed, and a key in the environment would make
/// httpx upload results if a dashboard flag ever slipped in.
pub const PDCP_ENV: [&str; 2] = ["PDCP_API_KEY", "PDCP_API_SERVER"];
pub const ALWAYS_ARGS: [&str; 2] = ["-duc", "-nc"];
/// Flags no run may pass (RUN-14): self-update, proxies, and the ProjectDiscovery cloud (sign-in,
/// dashboard upload, result databases). Checked in `-flag`, `--flag` and `-flag=value` forms.
pub const FORBIDDEN_ARGS: [&str; 21] = [
    "-up", "-update", "-proxy", "-http-proxy", "-socks-proxy",
    "-auth", "-ac", "-auth-config", "-pd", "-dashboard", "-pdu", "-dashboard-upload",
    "-aid", "-asset-id",
    "-rdb", "-result-db", "-rdbc", "-result-db-config", "-rdbt", "-rdbcs", "-result-db-conn",
];

static TOOL_HOME: OnceLock<PathBuf> = OnceLock::new();

/// Where the tools think their home and config folders are: an empty folder inside Reconio's data
/// folder. Call once at start-up. Without it, a folder under the system temp folder is used.
pub fn set_tool_home(dir: &Path) {
    let _ = TOOL_HOME.set(dir.to_path_buf());
}

fn tool_home() -> &'static Path {
    TOOL_HOME.get_or_init(|| std::env::temp_dir().join("reconio-tool-home"))
}

/// Creates the empty home and the folder subfinder looks for first.
fn prepare_home(home: &Path) {
    let _ = std::fs::create_dir_all(home.join("AppData").join("Roaming").join("subfinder"));
    let _ = std::fs::create_dir_all(home.join("AppData").join("Local"));
    let _ = std::fs::create_dir_all(home.join(".config"));
    let _ = std::fs::create_dir_all(home.join(".cache"));
    let _ = std::fs::create_dir_all(home.join(".local").join("share"));
}

/// The environment that points a tool's home and config lookups at `home`. Go's
/// `os.UserConfigDir` and `os.UserHomeDir` read exactly these.
fn home_env(home: &Path) -> Vec<(&'static str, PathBuf)> {
    vec![
        ("HOME", home.to_path_buf()),
        ("USERPROFILE", home.to_path_buf()),
        ("APPDATA", home.join("AppData").join("Roaming")),
        ("LOCALAPPDATA", home.join("AppData").join("Local")),
        ("XDG_CONFIG_HOME", home.join(".config")),
        ("XDG_CACHE_HOME", home.join(".cache")),
        ("XDG_DATA_HOME", home.join(".local").join("share")),
    ]
}

/// Batching for UI events: at most one message every 50 ms or 500 lines (NFR-P4).
pub const BATCH_INTERVAL: Duration = Duration::from_millis(50);
pub const BATCH_MAX: usize = 500;

#[derive(Debug, thiserror::Error)]
pub enum SupervisorError {
    #[error("flag {0} is not allowed")]
    ForbiddenFlag(String),
    #[error("could not start the tool: {0}")]
    Spawn(#[from] std::io::Error),
    #[error("the tool did not finish within {0:?}")]
    Timeout(Duration),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum Stream {
    Stdout,
    Stderr,
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct ToolLine {
    pub stream: Stream,
    pub text: String,
}

/// The final argument list: caller arguments, minus nothing, plus `ALWAYS_ARGS`.
/// Fails if a forbidden flag is present (in `-flag` or `-flag=value` form, one or two dashes).
pub fn final_args(args: &[String]) -> Result<Vec<String>, SupervisorError> {
    for a in args {
        let flag = a.split('=').next().unwrap_or(a);
        let single = format!("-{}", flag.trim_start_matches('-'));
        if FORBIDDEN_ARGS.contains(&single.as_str()) {
            return Err(SupervisorError::ForbiddenFlag(a.clone()));
        }
    }
    let mut out = args.to_vec();
    for always in ALWAYS_ARGS {
        if !out.iter().any(|a| a == always) {
            out.push(always.to_string());
        }
    }
    Ok(out)
}

pub fn build_command(path: &Path, args: &[String]) -> Result<Command, SupervisorError> {
    command(path, args, false)
}

/// Like `build_command`, with stdin piped when `piped_stdin` is set (tool input lists, §11.2).
pub fn command(path: &Path, args: &[String], piped_stdin: bool) -> Result<Command, SupervisorError> {
    let mut cmd = Command::new(path);
    cmd.args(final_args(args)?)
        .stdin(if piped_stdin { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for var in PROXY_ENV.iter().chain(PDCP_ENV.iter()) {
        cmd.env_remove(var);
    }
    let home = tool_home();
    prepare_home(home);
    for (k, v) in home_env(home) {
        cmd.env(k, v);
    }
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(unix)]
    {
        cmd.process_group(0);
    }
    #[cfg(target_os = "linux")]
    unsafe {
        cmd.pre_exec(|| {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok(cmd)
}

/// Starts a tool and ties it to Reconio's lifetime.
pub fn spawn(mut cmd: Command) -> Result<Child, SupervisorError> {
    let child = cmd.spawn()?;
    #[cfg(windows)]
    job::assign(&child)?;
    Ok(child)
}

/// Runs a short command and returns stdout and stderr together (used for `-version`).
pub async fn output(path: &Path, args: &[String]) -> Result<String, SupervisorError> {
    const LIMIT: Duration = Duration::from_secs(15);
    let child = spawn(build_command(path, args)?)?;
    let out = tokio::time::timeout(LIMIT, child.wait_with_output())
        .await
        .map_err(|_| SupervisorError::Timeout(LIMIT))??;
    let mut s = String::from_utf8_lossy(&out.stdout).into_owned();
    s.push_str(&String::from_utf8_lossy(&out.stderr));
    Ok(s)
}

/// Reads lines until the stream ends. A line that is not valid UTF-8 is kept with the bad bytes
/// replaced: stopping there would lose the rest of the output, and a tool that can no longer
/// write to a full pipe would hang its chunk (NFR-R4).
async fn pump(reader: impl AsyncRead + Unpin, stream: Stream, tx: mpsc::Sender<ToolLine>) {
    let mut r = BufReader::new(reader);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match r.read_until(b'\n', &mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let raw = String::from_utf8_lossy(&buf);
                // Some tools ignore -nc on some paths (subfinder -version), so clean every line.
                let text = crate::tools::strip_ansi(raw.trim_end_matches(['\n', '\r']));
                if tx.send(ToolLine { stream, text }).await.is_err() {
                    break;
                }
            }
        }
    }
}

/// Collects lines and hands them to `emit` in batches.
pub async fn batch_lines(
    mut rx: mpsc::Receiver<ToolLine>,
    interval: Duration,
    max: usize,
    mut emit: impl FnMut(Vec<ToolLine>),
) {
    let mut buf = Vec::new();
    // First tick after one interval, not immediately, so a flush never fires at time zero.
    let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            // Drain waiting lines before checking the timer.
            biased;
            line = rx.recv() => match line {
                Some(l) => {
                    buf.push(l);
                    if buf.len() >= max {
                        emit(std::mem::take(&mut buf));
                    }
                }
                None => {
                    if !buf.is_empty() {
                        emit(buf);
                    }
                    return;
                }
            },
            _ = tick.tick() => {
                if !buf.is_empty() {
                    emit(std::mem::take(&mut buf));
                }
            }
        }
    }
}

/// How a job ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobEnd {
    pub code: Option<i32>,
    /// The job was ended by `cancel` (Stop or Pause), not by the tool.
    pub cancelled: bool,
}

/// Resolves when `rx` turns true; never, if its sender is gone.
pub async fn cancelled(rx: &mut watch::Receiver<bool>) {
    loop {
        if *rx.borrow_and_update() {
            return;
        }
        if rx.changed().await.is_err() {
            // The sender is gone, so nothing can cancel this job any more.
            std::future::pending::<()>().await;
        }
    }
}

/// Runs a tool with `stdin` as its input, streaming output lines to `emit` in batches.
/// When `cancel` turns true the tool is killed at once (RUN-05: children exit within 3 s);
/// every line it printed before that still reaches `emit`.
pub async fn run_job(
    path: &Path,
    args: &[String],
    stdin: Option<String>,
    mut cancel: watch::Receiver<bool>,
    emit: impl FnMut(Vec<ToolLine>) + Send + 'static,
) -> Result<JobEnd, SupervisorError> {
    if *cancel.borrow() {
        return Ok(JobEnd { code: None, cancelled: true });
    }
    let mut child = spawn(command(path, args, stdin.is_some())?)?;
    let writer = match (stdin, child.stdin.take()) {
        (Some(input), Some(mut w)) => Some(tokio::spawn(async move {
            let _ = w.write_all(input.as_bytes()).await;
            let _ = w.shutdown().await;
        })),
        _ => None,
    };
    let (tx, rx) = mpsc::channel(4096);
    let out = child.stdout.take().map(|r| tokio::spawn(pump(r, Stream::Stdout, tx.clone())));
    let err = child.stderr.take().map(|r| tokio::spawn(pump(r, Stream::Stderr, tx.clone())));
    drop(tx);
    let batcher = tokio::spawn(batch_lines(rx, BATCH_INTERVAL, BATCH_MAX, emit));
    let (status, was_cancelled) = tokio::select! {
        s = child.wait() => (s?, false),
        _ = cancelled(&mut cancel) => {
            let _ = child.start_kill();
            (child.wait().await?, true)
        }
    };
    if let Some(w) = writer {
        w.abort();
    }
    for h in [out, err].into_iter().flatten() {
        let _ = h.await;
    }
    let _ = batcher.await;
    Ok(JobEnd { code: status.code(), cancelled: was_cancelled })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::{resolve_path, Tool};

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn always_adds_duc_and_nc_once() {
        assert_eq!(final_args(&s(&["-silent"])).unwrap(), s(&["-silent", "-duc", "-nc"]));
        assert_eq!(final_args(&s(&["-duc", "-silent"])).unwrap(), s(&["-duc", "-silent", "-nc"]));
    }

    #[test]
    fn rejects_update_and_proxy_flags() {
        for bad in ["-up", "--update", "-proxy=http://x", "-http-proxy", "--socks-proxy=x"] {
            assert!(matches!(final_args(&s(&[bad])), Err(SupervisorError::ForbiddenFlag(_))), "{bad}");
        }
        assert!(final_args(&s(&["-upload-x"])).is_ok());
    }

    /// Every way to write a forbidden flag is refused: one or two dashes, with a value after `=`, any
    /// of the long and short names. Go's flag package is case sensitive and has no abbreviations,
    /// so `-Proxy` and `-prox` are not the flag; they are unknown flags that the tool rejects.
    #[test]
    fn forbidden_flags_are_refused_in_every_form() {
        for name in FORBIDDEN_ARGS {
            let bare = name.trim_start_matches('-');
            for form in [format!("-{bare}"), format!("--{bare}"), format!("-{bare}=x"), format!("--{bare}=http://p:1"), format!("-{bare}="), format!("---{bare}")] {
                assert!(matches!(final_args(&s(&["-silent", &form])), Err(SupervisorError::ForbiddenFlag(_))), "{form}");
            }
        }
        // A flag that only looks similar is allowed.
        for ok in ["-proxy-ish", "-pdx", "-updates", "-authors", "-rl", "-r", "-config", "-pc", "8.8.8.8,1.1.1.1", "-upload"] {
            assert!(final_args(&s(&[ok])).is_ok(), "{ok}");
        }
    }

    #[test]
    fn the_tools_get_an_empty_home_and_no_cloud_settings() {
        let cmd = build_command(Path::new("tool"), &[]).unwrap();
        let envs: std::collections::HashMap<String, Option<String>> = cmd
            .as_std()
            .get_envs()
            .map(|(k, v)| (k.to_string_lossy().into_owned(), v.map(|v| v.to_string_lossy().into_owned())))
            .collect();
        let home = tool_home().to_string_lossy().into_owned();
        for var in ["HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "XDG_DATA_HOME"] {
            let v = envs.get(var).cloned().flatten().unwrap_or_else(|| panic!("{var} not set"));
            assert!(v.starts_with(&home), "{var} = {v}");
        }
        for var in PDCP_ENV {
            assert_eq!(envs.get(var), Some(&None), "{var} must be removed");
        }
    }

    /// The tools see the private folder, whatever the user's own profile says.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_child_sees_the_private_home() {
        let out = output(Path::new("cmd.exe"), &s(&["/C", "echo", "%APPDATA%;%USERPROFILE%;%HTTP_PROXY%;%PDCP_API_KEY%"])).await.unwrap();
        let home = tool_home().to_string_lossy().into_owned();
        assert!(out.contains(&format!("{home}\\AppData\\Roaming;{home};")), "{out}");
        // An unset variable is echoed as written, so neither proxy nor key is set.
        assert!(out.contains(";%HTTP_PROXY%;%PDCP_API_KEY%"), "{out}");
    }

    #[test]
    fn removes_proxy_environment() {
        let cmd = build_command(Path::new("tool"), &[]).unwrap();
        let removed: Vec<_> = cmd
            .as_std()
            .get_envs()
            .filter(|(_, v)| v.is_none())
            .map(|(k, _)| k.to_string_lossy().into_owned())
            .collect();
        // Windows environment keys are case-insensitive, so HTTP_PROXY also covers http_proxy.
        let same = |a: &str, b: &str| if cfg!(windows) { a.eq_ignore_ascii_case(b) } else { a == b };
        for var in PROXY_ENV {
            assert!(removed.iter().any(|k| same(k, var)), "{var} not removed");
        }
    }

    #[tokio::test]
    async fn invalid_utf8_does_not_stop_the_stream() {
        let (tx, mut rx) = mpsc::channel(16);
        pump(&b"first\r\nbad \xff\xfe line\nlast"[..], Stream::Stdout, tx).await;
        let mut got = Vec::new();
        while let Ok(l) = rx.try_recv() {
            got.push(l.text);
        }
        assert_eq!(got, vec!["first", "bad \u{fffd}\u{fffd} line", "last"]);
    }

    #[tokio::test(start_paused = true)]
    async fn batches_by_size_and_time() {
        let (tx, rx) = mpsc::channel(2000);
        for i in 0..1200 {
            tx.send(ToolLine { stream: Stream::Stdout, text: i.to_string() }).await.unwrap();
        }
        drop(tx);
        let mut sizes = Vec::new();
        batch_lines(rx, BATCH_INTERVAL, BATCH_MAX, |b| sizes.push(b.len())).await;
        assert_eq!(sizes, vec![500, 500, 200]);
    }

    #[tokio::test]
    async fn streams_a_real_tool() {
        let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = lines.clone();
        let (_keep, cancel) = watch::channel(false);
        let end = run_job(&resolve_path(Tool::Subfinder), &s(&["-version"]), None, cancel, move |b| sink.lock().unwrap().extend(b))
            .await
            .unwrap();
        assert_eq!(end, JobEnd { code: Some(0), cancelled: false });
        let all = lines.lock().unwrap();
        assert!(all.iter().any(|l| l.text.contains("Current Version")), "{all:?}");
        assert!(all.iter().all(|l| !l.text.contains('\u{1b}')), "lines must be free of colour codes");
    }
}
