//! Test key (SET-01): asks one passive source whether a saved key is accepted, by running the
//! pinned, bundled subfinder through the supervisor with only that source and a provider config that
//! holds only that key. Reconio makes no request of its own: the connection is subfinder's, to the
//! key's own provider, as in a run, and only when the user presses Test.
//!
//! The verdict comes from what subfinder 2.17.0 does, which was observed with deliberately wrong
//! keys (fixtures in `tests/fixtures/subfinder/keytest-*.txt`):
//! - `-silent` hides every source error and the exit code is 0 whatever happened, so the test runs with
//!   `-v`, which prints one `[WRN] Encountered an error with source <id>: ...` line per failing source;
//! - a rejected key shows as `unexpected status code 401 received from <url>` (SecurityTrails, GitHub,
//!   Censys, VirusTotal), or as a 400 or 401 with a message about the token (Chaos);
//! - a request that hangs shows as `context deadline exceeded (Client.Timeout exceeded ...)`;
//! - a source with no key is skipped with a debug line and no error;
//! - Shodan returns results for a key that does not exist, so for it a result proves nothing.
//!
//! Nothing the tool prints is shown to the user: the result is a verdict plus a reason written here,
//! and every line is scrubbed of the key before it is looked at.

use crate::error::{AppError, AppResult, ErrorCode};
use crate::keys::{self, Source};
use crate::limits;
use crate::pipeline::log::{redact_with, secrets_of};
use crate::pipeline::provider_config;
use crate::supervisor::{self, Stream};
use crate::tools::{self, Tool, ToolState};
use serde::Serialize;
use std::future::Future;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;
use ts_rs::TS;

/// Reserved for documentation (RFC 2606), so asking a source about it is harmless.
pub const TEST_DOMAIN: &str = "example.com";
/// subfinder's per-request timeout, in seconds.
const REQUEST_TIMEOUT_SECS: u32 = 10;
/// The whole test is stopped after this long, whatever subfinder is doing.
const HARD_CAP: Duration = Duration::from_secs(25);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum KeyVerdict {
    /// The source accepted the key.
    Works,
    /// The source answered that the key is not valid.
    Rejected,
    /// No answer that settles it: network trouble, a timeout, a rate limit, or a source that does not check.
    CouldNotCheck,
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct KeyTestResult {
    pub source: String,
    pub label: String,
    pub verdict: KeyVerdict,
    /// Why the key could not be checked, as a clause that follows "Couldn't check:". Never holds the key
    /// or text from the tool.
    pub reason: Option<String>,
}

/// What subfinder printed and how it ended.
#[derive(Debug, Clone, Default)]
pub struct Output {
    pub lines: Vec<(Stream, String)>,
    pub exit: Option<i32>,
    /// The test was stopped at the time limit.
    pub timed_out: bool,
}

/// `subfinder`'s arguments for one test. `-v` is needed to see a source's error (see the module notes);
/// `-duc` and `-nc` are added by the supervisor. No key appears here: it is in the provider config.
pub fn args(source: &str, config: &Path, provider_config: &Path) -> Vec<String> {
    let mut a: Vec<String> = ["-s", source, "-d", TEST_DOMAIN, "-v"].iter().map(|s| s.to_string()).collect();
    a.extend(["-config".into(), config.display().to_string(), "-pc".into(), provider_config.display().to_string()]);
    a.extend(["-timeout".into(), REQUEST_TIMEOUT_SECS.to_string(), "-max-time".into(), "1".into()]);
    a
}

const ERROR_PREFIX: &str = "[WRN] Encountered an error with source ";

/// Phrases a source uses when it turns a key down, as seen in 2.17.0 plus the obvious variants.
const AUTH_PHRASES: &[&str] = &[
    "unauthorized",
    "unauthorised",
    "not authorized",
    "forbidden",
    "bad credentials",
    "invalid credentials",
    "credentials are invalid",
    "wrong api key",
    "invalid api key",
    "invalid key",
    "invalid token",
    "api_token",
    "access token",
    "authentication",
];

/// Go's wording for a connection that could not be made or was cut.
const NETWORK_PHRASES: &[&str] =
    &["no such host", "dial tcp", "connection refused", "connection reset", "network is unreachable", "i/o timeout", "tls:", "x509", "eof"];

/// The error subfinder gave for `id`, if it gave one.
fn source_error<'a>(lines: &'a [(Stream, String)], id: &str) -> Option<&'a str> {
    let prefix = format!("{ERROR_PREFIX}{id}:");
    lines.iter().filter(|(s, _)| *s == Stream::Stderr).find_map(|(_, t)| t.trim().strip_prefix(prefix.as_str()).map(str::trim))
}

/// The message without its URLs: a path or query could hold words that look like a verdict.
fn without_urls(text: &str) -> String {
    text.split_whitespace().filter(|t| !t.contains("://")).collect::<Vec<_>>().join(" ")
}

/// Three-digit numbers standing alone in the text, such as the 401 in `status code 401 received`.
fn status_codes(text: &str) -> Vec<u16> {
    text.split_whitespace()
        .filter_map(|t| {
            let digits = t.trim_matches(|c: char| !c.is_ascii_digit());
            if digits.len() == 3 && digits.len() == t.trim_matches(|c: char| !c.is_ascii_alphanumeric()).len() { digits.parse().ok() } else { None }
        })
        .collect()
}

fn could_not(reason: impl Into<String>) -> (KeyVerdict, Option<String>) {
    (KeyVerdict::CouldNotCheck, Some(reason.into()))
}

/// The verdict for one source from what subfinder printed. The lines must already be free of the key.
pub fn classify(src: &Source, out: &Output) -> (KeyVerdict, Option<String>) {
    let label = src.label;
    if out.timed_out {
        return could_not(format!("{label} did not answer within {} seconds", HARD_CAP.as_secs()));
    }
    if let Some(err) = source_error(&out.lines, src.id) {
        let text = without_urls(err).to_lowercase();
        let codes = status_codes(&text);
        if codes.contains(&429) || text.contains("rate limit") || text.contains("too many requests") {
            return could_not(format!("{label} is limiting requests right now, so try again in a minute"));
        }
        if codes.iter().any(|c| matches!(c, 401 | 403)) || AUTH_PHRASES.iter().any(|p| text.contains(p)) {
            return (KeyVerdict::Rejected, None);
        }
        if text.contains("deadline exceeded") || text.contains("timeout") || text.contains("timed out") {
            return could_not(format!("{label} did not answer in time"));
        }
        if NETWORK_PHRASES.iter().any(|p| text.contains(p)) {
            return could_not(format!("Reconio could not reach {label}, so check your internet connection"));
        }
        if codes.iter().any(|c| (500..600).contains(c)) {
            return could_not(format!("{label} reported a server error"));
        }
        return could_not(format!("{label} returned an error that Reconio does not recognise"));
    }
    let any = |needle: &str| out.lines.iter().any(|(_, t)| t.contains(needle));
    if any(&format!("Cannot use the {} source", src.id)) {
        return could_not(format!("subfinder skipped {label} and did not use the saved key"));
    }
    if any("[FTL]") || any("[ERR]") {
        return could_not("subfinder could not read the saved key or stopped early");
    }
    if let Some(code) = out.exit.filter(|c| *c != 0) {
        return could_not(format!("subfinder stopped with an error (exit code {code})"));
    }
    if out.exit.is_none() {
        return could_not("subfinder ended without an exit code");
    }
    if !src.verifiable {
        return could_not(format!("{label} answers this test even for a wrong key, so it cannot confirm yours"));
    }
    (KeyVerdict::Works, None)
}

/// One test at a time: two would share the provider's rate limit, and a 429 on one would read as a
/// verdict on the other.
pub struct Gate(AtomicBool);

pub struct Claim<'a>(&'a Gate);

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        self.0.0.store(false, Ordering::Release);
    }
}

impl Gate {
    pub const fn new() -> Gate {
        Gate(AtomicBool::new(false))
    }

    pub fn claim(&self) -> AppResult<Claim<'_>> {
        match self.0.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => Ok(Claim(self)),
            Err(_) => Err(AppError::new(ErrorCode::Busy, "A key is already being tested. Wait for it to finish, then test this one.")),
        }
    }
}

impl Default for Gate {
    fn default() -> Self {
        Gate::new()
    }
}

static GATE: Gate = Gate::new();

/// A line cut to `KEYTEST_LINE_MAX` characters.
fn cut(mut s: String) -> String {
    if s.len() > limits::KEYTEST_LINE_MAX
        && let Some((i, _)) = s.char_indices().nth(limits::KEYTEST_LINE_MAX)
    {
        s.truncate(i);
    }
    s
}

/// Runs the bundled subfinder and collects what it prints, up to `KEYTEST_LINES_MAX` lines, stopping it
/// at `HARD_CAP`.
async fn run_subfinder(path: &Path, args: Vec<String>) -> AppResult<Output> {
    let lines = Arc::new(Mutex::new(Vec::<(Stream, String)>::new()));
    let sink = lines.clone();
    let (stop, cancel) = watch::channel(false);
    let job = supervisor::run_job(path, &args, None, cancel, move |batch| {
        let mut l = sink.lock().unwrap_or_else(|p| p.into_inner());
        for t in batch {
            if l.len() < limits::KEYTEST_LINES_MAX {
                l.push((t.stream, cut(t.text)));
            }
        }
    });
    tokio::pin!(job);
    let mut timed_out = false;
    let end = tokio::select! {
        r = &mut job => r,
        _ = tokio::time::sleep(HARD_CAP) => {
            timed_out = true;
            let _ = stop.send(true);
            job.await
        }
    };
    let end = end.map_err(|e| AppError::new(ErrorCode::Io, format!("Could not run subfinder: {e}.")))?;
    let lines = std::mem::take(&mut *lines.lock().unwrap_or_else(|p| p.into_inner()));
    Ok(Output { lines, exit: end.code, timed_out })
}

/// The test itself, with the way subfinder is run passed in so that the flow can be tested without it.
/// Writes the provider config in the private temporary folder under `root`, hands the arguments to
/// `exec`, deletes the config whatever happens, hides the key in what came back and classifies it.
pub async fn test_with<E, F>(root: &Path, src: &'static Source, key: &str, exec: E) -> AppResult<KeyTestResult>
where
    E: FnOnce(Vec<String>) -> F,
    F: Future<Output = AppResult<Output>>,
{
    if key.is_empty() || key.chars().any(char::is_control) {
        return Err(AppError::new(ErrorCode::Invalid, format!("The saved {} key has a character that cannot be used. Replace the key.", src.label)));
    }
    let pairs = [(src.id.to_string(), key.to_string())];
    // The same private folder and the same cleanup as a run, in a folder of its own so that a run's
    // cleanup cannot remove it and a test's cannot remove a run's.
    let folder = root.join("keytest");
    // The key goes into a file below this folder: a link here would send it elsewhere. `write`
    // refuses a linked `tmp`, this covers the folder above it.
    crate::pipeline::private::refuse_link(&folder).map_err(|e| AppError::new(ErrorCode::Io, format!("Could not prepare the test: {e}")))?;
    let temp = provider_config::write(&folder, &pairs).map_err(|e| AppError::new(ErrorCode::Io, format!("Could not prepare the test: {e}.")))?;
    let result = exec(args(src.id, &temp.config, &temp.provider_config)).await;
    drop(temp);
    provider_config::clean(&folder);
    let mut out = result?;
    let secrets = secrets_of(&pairs);
    for (_, text) in &mut out.lines {
        *text = redact_with(&secrets, std::mem::take(text));
    }
    let (verdict, reason) = classify(src, &out);
    Ok(KeyTestResult { source: src.id.into(), label: src.label.into(), verdict, reason })
}

/// SET-01: tests the saved key for `id`.
pub async fn run(root: &Path, id: &str) -> AppResult<KeyTestResult> {
    let src = keys::source(id)?;
    let _claim = GATE.claim()?;
    let key = keys::get(id)?.ok_or_else(|| AppError::new(ErrorCode::NotFound, format!("No {} key is saved. Save one first.", src.label)))?;
    let status = tools::check(Tool::Subfinder).await;
    if status.state != ToolState::Ok {
        let why = status.problem.unwrap_or_else(|| "subfinder is not ready.".into());
        return Err(AppError::new(ErrorCode::RunBlocked, format!("The tool check failed: {why} Open Settings → Tools for details.")));
    }
    let path = std::path::PathBuf::from(&status.path);
    test_with(root, src, &key, |a| async move { run_subfinder(&path, a).await }).await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A capture from `tests/fixtures/subfinder`: `O|` lines are stdout, `E|` lines stderr.
    fn fixture(text: &str) -> Output {
        let mut out = Output { exit: Some(0), ..Default::default() };
        for l in text.lines() {
            if let Some(t) = l.strip_prefix("O|") {
                out.lines.push((Stream::Stdout, t.into()));
            } else if let Some(t) = l.strip_prefix("E|") {
                out.lines.push((Stream::Stderr, t.into()));
            }
        }
        out
    }

    fn src(id: &str) -> &'static Source {
        keys::source(id).unwrap()
    }

    fn verdict(id: &str, text: &str) -> (KeyVerdict, Option<String>) {
        classify(src(id), &fixture(text))
    }

    // What subfinder 2.17.0 printed for a key that does not exist, one capture per source.
    const SECURITYTRAILS_401: &str = include_str!("../tests/fixtures/subfinder/keytest-securitytrails-401.txt");
    const GITHUB_401: &str = include_str!("../tests/fixtures/subfinder/keytest-github-401.txt");
    const CENSYS_401: &str = include_str!("../tests/fixtures/subfinder/keytest-censys-401.txt");
    const VIRUSTOTAL_401: &str = include_str!("../tests/fixtures/subfinder/keytest-virustotal-401.txt");
    const CHAOS_401: &str = include_str!("../tests/fixtures/subfinder/keytest-chaos-401.txt");
    const CHAOS_400: &str = include_str!("../tests/fixtures/subfinder/keytest-chaos-400.txt");
    const SHODAN_RESULTS: &str = include_str!("../tests/fixtures/subfinder/keytest-shodan-results-with-bad-key.txt");
    const TIMEOUT: &str = include_str!("../tests/fixtures/subfinder/keytest-securitytrails-timeout.txt");
    const NO_KEY: &str = include_str!("../tests/fixtures/subfinder/keytest-securitytrails-no-key.txt");

    #[test]
    fn a_wrong_key_is_rejected_for_every_source_that_checks() {
        for (id, text) in [
            ("securitytrails", SECURITYTRAILS_401),
            ("github", GITHUB_401),
            ("censys", CENSYS_401),
            ("virustotal", VIRUSTOTAL_401),
            ("chaos", CHAOS_401),
            ("chaos", CHAOS_400),
        ] {
            assert_eq!(verdict(id, text), (KeyVerdict::Rejected, None), "{id}");
        }
    }

    #[test]
    fn a_timeout_is_could_not_check_not_rejected() {
        let (v, why) = verdict("securitytrails", TIMEOUT);
        assert_eq!(v, KeyVerdict::CouldNotCheck);
        assert!(why.unwrap().contains("did not answer in time"));
    }

    #[test]
    fn a_source_that_skips_the_key_is_could_not_check() {
        let (v, why) = verdict("securitytrails", NO_KEY);
        assert_eq!(v, KeyVerdict::CouldNotCheck);
        assert!(why.unwrap().contains("did not use the saved key"));
    }

    /// Shodan returned three hosts for a key that does not exist, so results are not proof for it.
    #[test]
    fn shodan_cannot_confirm_a_key_but_a_checking_source_with_results_works() {
        let (v, why) = verdict("shodan", SHODAN_RESULTS);
        assert_eq!(v, KeyVerdict::CouldNotCheck);
        assert!(why.unwrap().contains("cannot confirm yours"));
        // The same output from a source that does check the key is a pass.
        let checking = Source { id: "shodan", label: "Shodan", placeholder: "", verifiable: true };
        assert_eq!(classify(&checking, &fixture(SHODAN_RESULTS)), (KeyVerdict::Works, None));
    }

    /// The failures below were not seen in 2.17.0: they use Go's usual wording and subfinder's observed
    /// `[WRN] Encountered an error` frame, so a different message is still a "could not check", never a pass.
    #[test]
    fn other_errors_are_could_not_check() {
        let warn = |m: &str| format!("E|[WRN] Encountered an error with source virustotal: {m}\nE|[INF] Found 0 subdomains for example.com in 1 second\n");
        let cases = [
            ("unexpected status code 429 received from https://www.virustotal.com/api/v3/x", "limiting requests"),
            ("Get \"https://www.virustotal.com/x\": dial tcp: lookup www.virustotal.com: no such host", "could not reach"),
            ("Get \"https://www.virustotal.com/x\": EOF", "could not reach"),
            ("unexpected status code 503 received from https://www.virustotal.com/x", "server error"),
            ("something nobody has seen before", "does not recognise"),
        ];
        for (m, expect) in cases {
            let (v, why) = verdict("virustotal", &warn(m));
            assert_eq!(v, KeyVerdict::CouldNotCheck, "{m}");
            assert!(why.as_deref().unwrap().contains(expect), "{m}: {why:?}");
        }
        // A 403 that is a rate limit is not a bad key.
        let (v, _) = verdict("github", "E|[WRN] Encountered an error with source github: unexpected status code 403 received: API rate limit exceeded\n");
        assert_eq!(v, KeyVerdict::CouldNotCheck);
        // A verdict word inside a URL does not count.
        let (v, _) = verdict("virustotal", &warn("Get \"https://x.example/unauthorized/401\": EOF"));
        assert_eq!(v, KeyVerdict::CouldNotCheck);
    }

    #[test]
    fn the_run_ending_badly_is_could_not_check() {
        let ok = fixture("E|[INF] Found 0 subdomains for example.com in 1 second\n");
        assert_eq!(classify(src("virustotal"), &ok), (KeyVerdict::Works, None));
        let timed = Output { timed_out: true, ..ok.clone() };
        assert!(classify(src("virustotal"), &timed).1.unwrap().contains("did not answer within 25 seconds"));
        let failed = Output { exit: Some(2), ..ok.clone() };
        assert!(classify(src("virustotal"), &failed).1.unwrap().contains("exit code 2"));
        let killed = Output { exit: None, ..ok };
        assert_eq!(classify(src("virustotal"), &killed).0, KeyVerdict::CouldNotCheck);
        for line in ["E|[FTL] Program exiting: boom", "E|[ERR] Could not read providers from x.yaml: bad yaml"] {
            assert_eq!(verdict("virustotal", &format!("{line}\n")).0, KeyVerdict::CouldNotCheck, "{line}");
        }
    }

    #[test]
    fn status_codes_are_read_as_whole_numbers() {
        assert_eq!(status_codes("unexpected status code 401 received from"), vec![401]);
        assert_eq!(status_codes("invalid status code received: 400 - {\"valid\":false}"), vec![400]);
        assert!(status_codes("limit=40 per_page=1001 v4010 4012x").is_empty());
    }

    #[test]
    fn the_arguments_are_safe_and_carry_no_key() {
        let a = args("securitytrails", Path::new("c.yaml"), Path::new("p.yaml"));
        let line = a.join(" ");
        assert!(line.starts_with("-s securitytrails -d example.com -v -config c.yaml -pc p.yaml"), "{line}");
        assert!(line.contains("-timeout 10") && line.contains("-max-time 1"), "{line}");
        // -silent would hide the source's error, and -v refuses to run with it.
        assert!(!a.iter().any(|x| x == "-silent"));
        let fin = supervisor::final_args(&a).unwrap();
        assert!(fin.contains(&"-duc".to_string()) && fin.contains(&"-nc".to_string()));
    }

    #[test]
    fn only_one_test_runs_at_a_time() {
        let g = Gate::new();
        let first = g.claim().unwrap();
        let e = g.claim().err().unwrap();
        assert_eq!(e.code, ErrorCode::Busy);
        assert!(e.message.contains("already being tested"));
        drop(first);
        assert!(g.claim().is_ok(), "the next test can start once the first ends");
    }

    const KEY: &str = "sk_live_0123456789abcdef";

    /// The whole flow with a stand-in for subfinder: the key goes only into the private config file, the
    /// file is gone afterwards, and nothing the tool echoed reaches the result.
    #[tokio::test]
    async fn the_key_stays_in_the_private_file_and_out_of_the_result() {
        let root = tempfile::tempdir().unwrap();
        let seen = Arc::new(Mutex::new(None::<(Vec<String>, String)>));
        let probe = seen.clone();
        let r = test_with(root.path(), src("virustotal"), KEY, |a| async move {
            let pc = a.iter().position(|x| x == "-pc").map(|i| a[i + 1].clone()).unwrap();
            *probe.lock().unwrap() = Some((a.clone(), std::fs::read_to_string(&pc).unwrap()));
            // A tool that echoes the key into its error, which it does for some sources (Shodan puts it in the URL).
            let mut out = fixture(VIRUSTOTAL_401);
            out.lines.push((
                Stream::Stderr,
                format!("[WRN] Encountered an error with source virustotal: unexpected status code 401 received from https://x/?key={KEY}"),
            ));
            Ok(out)
        })
        .await
        .unwrap();
        let (a, file) = seen.lock().unwrap().take().unwrap();
        assert_eq!(file, format!("virustotal:\n  - '{KEY}'\n"), "the file holds only this one key");
        assert!(!a.iter().any(|x| x.contains(KEY)), "the key is never an argument");
        assert!(!root.path().join("keytest").join("tmp").exists(), "the temporary folder is cleaned up");
        assert_eq!((r.verdict, r.source.as_str(), r.label.as_str()), (KeyVerdict::Rejected, "virustotal", "VirusTotal"));
        assert!(!serde_json::to_string(&r).unwrap().contains(KEY));
    }

    #[tokio::test]
    async fn the_key_is_not_written_through_a_link() {
        let root = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        // `keytest` itself, and `keytest/tmp`, as a link: the key file is not made in either case.
        crate::pipeline::private::make_dir_link(&root.path().join("keytest"), elsewhere.path());
        let called = Arc::new(Mutex::new(false));
        let c = called.clone();
        let e = test_with(root.path(), src("github"), KEY, |_| async move {
            *c.lock().unwrap() = true;
            Ok(Output::default())
        })
        .await
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::Io);
        assert!(!*called.lock().unwrap(), "subfinder was not started");
        assert_eq!(std::fs::read_dir(elsewhere.path()).unwrap().count(), 0, "nothing reached the folder the link points to");
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("keytest")).unwrap();
        crate::pipeline::private::make_dir_link(&root.path().join("keytest").join("tmp"), elsewhere.path());
        assert!(test_with(root.path(), src("github"), KEY, |_| async { Ok(Output::default()) }).await.is_err());
        assert_eq!(std::fs::read_dir(elsewhere.path()).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn the_file_is_removed_when_the_tool_cannot_run() {
        let root = tempfile::tempdir().unwrap();
        let e =
            test_with(root.path(), src("github"), KEY, |_| async { Err(AppError::new(ErrorCode::Io, "Could not run subfinder: boom.")) }).await.unwrap_err();
        assert_eq!(e.code, ErrorCode::Io);
        assert!(!root.path().join("keytest").join("tmp").exists());
    }

    #[tokio::test]
    async fn a_key_that_cannot_go_in_the_file_is_refused() {
        let root = tempfile::tempdir().unwrap();
        for bad in ["", "ab\ncd"] {
            let e = test_with(root.path(), src("github"), bad, |_| async { Ok(Output::default()) }).await.unwrap_err();
            assert_eq!(e.code, ErrorCode::Invalid, "{bad:?}");
        }
    }

    #[test]
    fn long_lines_are_cut_on_a_character_boundary() {
        let s = "é".repeat(limits::KEYTEST_LINE_MAX + 10);
        assert_eq!(cut(s).chars().count(), limits::KEYTEST_LINE_MAX);
        assert_eq!(cut("short".into()), "short");
    }

    /// Runs the real bundled subfinder with a key that does not exist: `cargo test -- --ignored keytest`.
    /// It contacts SecurityTrails, so it is left out of the normal run and needs a network.
    #[tokio::test]
    #[ignore = "contacts SecurityTrails through the real subfinder"]
    async fn the_real_subfinder_turns_down_a_wrong_key() {
        let root = tempfile::tempdir().unwrap();
        let path = tools::resolve_path(Tool::Subfinder);
        let r = test_with(root.path(), src("securitytrails"), "reconio-test-not-a-real-key-0123456789", |a| async move { run_subfinder(&path, a).await })
            .await
            .unwrap();
        println!("{r:?}");
        assert_ne!(r.verdict, KeyVerdict::Works, "a wrong key must never pass: {r:?}");
        if r.verdict == KeyVerdict::CouldNotCheck {
            // Offline or slow network: the reason must say so, not blame the key.
            let why = r.reason.unwrap();
            assert!(why.contains("reach") || why.contains("in time") || why.contains("within"), "{why}");
        }
    }
}
