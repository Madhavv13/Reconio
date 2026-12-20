//! Pipeline integration tests (PRD §17) against `examples/faketool.rs`: a full run, the scope
//! checks between stages (SCOPE-04, SCOPE-05, SCOPE-10), and Stop (RUN-05).

use reconio_lib::engagements::{NewEngagement, Store};
use reconio_lib::error::ErrorCode;
use reconio_lib::pipeline::log::LogLine;
use reconio_lib::pipeline::manager::{StartRequest, TermsAccepted};
use reconio_lib::pipeline::orchestrator::ToolSet;
use reconio_lib::pipeline::{Events, ProfileName, RunManager, RunState, RunView, Stage};
use reconio_lib::program::{self, Header, ProgramProfile, RateUnit};
use reconio_lib::settings::Settings;
use reconio_lib::tools::Tool;
use rusqlite::Connection;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Collect {
    states: Mutex<Vec<RunView>>,
    lines: Mutex<Vec<LogLine>>,
}

impl Events for Collect {
    fn state(&self, v: &RunView) {
        self.states.lock().unwrap().push(v.clone());
    }
    fn log(&self, _: &str, _: i64, lines: &[LogLine]) {
        self.lines.lock().unwrap().extend_from_slice(lines);
    }
}

/// `cargo test` builds the examples next to the test binaries: target/<profile>/examples.
fn fake_tool() -> PathBuf {
    let deps = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
    let p = deps.parent().unwrap().join("examples").join(format!("faketool{}", std::env::consts::EXE_SUFFIX));
    assert!(p.is_file(), "build the fake tool first: cargo build --example faketool ({})", p.display());
    p
}

fn tools() -> ToolSet {
    let p = fake_tool();
    ToolSet {
        paths: [Tool::Subfinder, Tool::Dnsx, Tool::Httpx].into_iter().map(|t| (t, p.clone())).collect(),
        versions: HashMap::from([(Tool::Subfinder, "2.17.0".into()), (Tool::Dnsx, "1.3.1".into()), (Tool::Httpx, "1.12.0".into())]),
    }
}

/// The proof of accepted terms every start needs (PRD 15.3): a store of its own that accepted them.
fn terms() -> TermsAccepted {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    reconio_lib::terms::accept(&store, reconio_lib::terms::TERMS_VERSION).unwrap();
    TermsAccepted::check(&store).unwrap()
}

struct Eng {
    _dir: tempfile::TempDir,
    id: String,
    folder: PathBuf,
}

fn engagement(in_text: &str, out_text: &str) -> Eng {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let e = store
        .create(NewEngagement { name: "t".into(), client: None, notes: None, in_text: in_text.into(), out_text: out_text.into(), authorized: true })
        .unwrap();
    let folder = store.folder(&e.id);
    Eng { _dir: dir, id: e.id, folder }
}

fn settings() -> Settings {
    let mut s = Settings::default();
    s.performance.chunks_per_stage = 2;
    s
}

fn one_at_a_time() -> Settings {
    let mut s = Settings::default();
    s.performance.chunks_per_stage = 1;
    s.performance.runs_at_once = 1;
    s
}

fn state_of(c: &Connection) -> String {
    c.query_row("SELECT state FROM run ORDER BY id DESC LIMIT 1", [], |r| r.get(0)).unwrap()
}

async fn wait_for(ev: &Collect, limit: Duration, f: impl Fn(&RunView) -> bool) {
    let t = Instant::now();
    loop {
        if ev.states.lock().unwrap().last().is_some_and(&f) {
            return;
        }
        assert!(t.elapsed() < limit, "condition not reached within {limit:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn run(eng: &Eng, profile: ProfileName) -> (Arc<RunManager>, Arc<Collect>, RunView) {
    let m = RunManager::new();
    let ev = Arc::new(Collect::default());
    let req = StartRequest { engagement_id: eng.id.clone(), folder: eng.folder.clone(), settings: settings(), profile, tools: Some(tools()), terms: terms() };
    let v = m.start(req, ev.clone()).await.unwrap();
    (m, ev, v)
}

async fn wait_done(m: &RunManager, id: &str, limit: Duration) {
    let t = Instant::now();
    while m.is_active(id) {
        assert!(t.elapsed() < limit, "run did not end within {limit:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn db(eng: &Eng) -> Connection {
    Connection::open(eng.folder.join("engagement.db")).unwrap()
}

fn count(c: &Connection, sql: &str) -> i64 {
    c.query_row(sql, [], |r| r.get(0)).unwrap()
}

fn hosts(c: &Connection) -> Vec<String> {
    let mut st = c.prepare("SELECT host FROM subdomain ORDER BY host").unwrap();
    st.query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect()
}

/// SET-04: a run cannot start with an empty resolver list.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_cannot_start_with_no_resolvers() {
    let eng = engagement("acme.example", "");
    let m = RunManager::new();
    let mut s = settings();
    s.resolvers.clear();
    let req = StartRequest {
        engagement_id: eng.id.clone(),
        folder: eng.folder.clone(),
        settings: s,
        profile: ProfileName::Default,
        tools: Some(tools()),
        terms: terms(),
    };
    let e = m.start(req, Arc::new(Collect::default())).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::RunBlocked);
    assert!(e.message.contains("resolver"), "{}", e.message);
    assert!(!m.is_active(&eng.id));
    // Saved settings never reach a run in that state either: the store refuses to save them.
    let mut empty = Settings::default();
    empty.resolvers.clear();
    assert!(Store::open(eng._dir.path()).unwrap().save_settings(empty).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn full_run_applies_every_scope_check() {
    let eng = engagement("acme.example\n*.acme.example", "*.legacy.acme.example\nstatus.acme.example");
    let (m, ev, _) = run(&eng, ProfileName::Default).await;
    wait_done(&m, &eng.id, Duration::from_secs(30)).await;
    let c = db(&eng);

    let state: String = c.query_row("SELECT state FROM run", [], |r| r.get(0)).unwrap();
    assert_eq!(state, "completed");
    // Check 2: out-of-scope names are dropped with their rule and never stored or resolved.
    let h = hosts(&c);
    assert!(!h.iter().any(|x| x.contains("legacy") || x.starts_with("status.")), "{h:?}");
    assert_eq!(count(&c, "SELECT COUNT(*) FROM scope_drop WHERE stage = 'enumerate' AND reason = 'out_rule' AND rule_id IS NOT NULL"), 2);
    // nx did not resolve: kept as a subdomain, not resolved.
    assert_eq!(count(&c, "SELECT resolved FROM subdomain WHERE host = 'nx.acme.example'"), 0);
    // The root itself is resolved and probed.
    assert_eq!(count(&c, "SELECT COUNT(*) FROM http_service WHERE url = 'https://acme.example'"), 1);
    // Full CNAME chain stored.
    assert_eq!(
        count(&c, "SELECT COUNT(*) FROM dns_record d JOIN subdomain s ON s.id = d.subdomain_id WHERE s.host = 'shop.acme.example' AND d.type = 'CNAME'"),
        2
    );
    // Check 4: the redirect to an out-of-scope host is recorded as a drop, never followed.
    assert_eq!(count(&c, "SELECT COUNT(*) FROM scope_drop WHERE stage = 'probe' AND value LIKE 'login.partner.example%'"), 1);
    assert_eq!(count(&c, "SELECT COUNT(*) FROM http_service WHERE url LIKE '%partner%'"), 0);
    // A host with a response on one port keeps no error row for the other.
    assert_eq!(count(&c, "SELECT COUNT(*) FROM http_service WHERE error IS NOT NULL"), 0);
    // Every chunk finished and every stage reports counts.
    assert_eq!(count(&c, "SELECT COUNT(*) FROM run_chunk WHERE state <> 'done'"), 0);
    let last = ev.states.lock().unwrap().last().unwrap().clone();
    assert_eq!(last.state, RunState::Completed);
    assert_eq!(last.stage(Stage::Enumerate).out_count, 8, "root + 7 names that passed check 2");
    assert_eq!(last.stage(Stage::Resolve).out_count, 7, "nx does not resolve");
    assert_eq!(last.stage(Stage::Probe).out_count, 6, "shop.acme.example points to Shopify and is held");
    assert_eq!(last.held, 1);
    assert_eq!(last.stage(Stage::Bruteforce).state, reconio_lib::pipeline::StageState::Skipped);
    assert_eq!(last.classes.s2xx + last.classes.s3xx, 6);
    // Arguments are recorded without temporary paths or keys (RUN-11).
    let args: String = c.query_row("SELECT args FROM run_stage WHERE stage = 'enumerate'", [], |r| r.get(0)).unwrap();
    assert!(args.contains("<temp provider config>") && args.contains("-duc"), "{args}");
    // The log reached the UI and the file.
    assert!(ev.lines.lock().unwrap().iter().any(|l| l.msg.contains("completed")));
    assert!(eng.folder.join("logs").read_dir().unwrap().count() >= 1);
    assert!(!eng.folder.join("tmp").exists(), "temporary provider configs are removed");
}

/// SCOPE-10: scope `acme.example` + `203.0.113.0/24`, no wildcard.
#[tokio::test(flavor = "multi_thread")]
async fn pending_hosts_are_decided_by_their_ips() {
    let eng = engagement("acme.example\n203.0.113.0/24", "");
    let (m, _, _) = run(&eng, ProfileName::Passive).await;
    wait_done(&m, &eng.id, Duration::from_secs(30)).await;
    let c = db(&eng);
    let h = hosts(&c);
    assert!(h.contains(&"vpn.acme.example".to_string()), "{h:?}");
    assert!(!h.contains(&"mail.acme.example".to_string()), "{h:?}");
    assert_eq!(count(&c, "SELECT COUNT(*) FROM scope_drop WHERE stage = 'resolve' AND value = 'mail.acme.example' AND reason = 'no_in_scope_match'"), 1);
    assert_eq!(count(&c, "SELECT COUNT(*) FROM subdomain WHERE scope_state = 'pending'"), 0, "every pending host is decided at check 3");
    assert_eq!(count(&c, "SELECT COUNT(*) FROM http_service"), 0, "Passive only sends no HTTP request");
}

#[tokio::test(flavor = "multi_thread")]
async fn wildcard_answers_are_kept_and_not_probed() {
    let eng = engagement("*.wild.example", "");
    let (m, _, _) = run(&eng, ProfileName::Default).await;
    wait_done(&m, &eng.id, Duration::from_secs(30)).await;
    let c = db(&eng);
    // `*.wild.example` does not put wild.example itself in scope: dropped at check 2.
    assert_eq!(count(&c, "SELECT COUNT(*) FROM scope_drop WHERE stage = 'enumerate' AND value = 'wild.example'"), 1);
    assert_eq!(count(&c, "SELECT COUNT(*) FROM subdomain WHERE host = 'wild.example'"), 0);
    // Wildcard probe names answer 192.0.2.250, and so does www: a wildcard answer.
    assert_eq!(count(&c, "SELECT COUNT(*) FROM subdomain WHERE wildcard = 1 AND host = 'www.wild.example'"), 1);
    assert_eq!(count(&c, "SELECT COUNT(*) FROM http_service WHERE url LIKE '%www.wild.example%'"), 0, "wildcard answers are not probed");
    assert!(count(&c, "SELECT COUNT(*) FROM http_service WHERE url = 'https://api.wild.example'") == 1, "hosts with their own address are probed");
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_ends_the_run_quickly_and_keeps_results() {
    let eng = engagement("slow.example\nacme.example", "");
    let (m, ev, _) = run(&eng, ProfileName::Default).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let t = Instant::now();
    let v = m.stop(&eng.id, &eng.folder).unwrap().unwrap();
    assert_eq!(v.state, RunState::Stopping);
    wait_done(&m, &eng.id, Duration::from_secs(3)).await;
    assert!(t.elapsed() < Duration::from_secs(3), "RUN-05: children exit within 3 s");
    let c = db(&eng);
    let state: String = c.query_row("SELECT state FROM run", [], |r| r.get(0)).unwrap();
    assert_eq!(state, "stopped");
    assert_eq!(count(&c, "SELECT COUNT(*) FROM run_chunk WHERE stage = 'enumerate' AND seq > 0 AND state = 'pending'"), 1, "the killed chunk is pending again");
    assert!(count(&c, "SELECT COUNT(*) FROM subdomain") > 0, "results found before Stop are kept");
    assert_eq!(ev.states.lock().unwrap().last().unwrap().state, RunState::Stopped);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failing_chunk_is_retried_then_listed_and_the_run_goes_on() {
    let eng = engagement("fail.example\n*.acme.example", "");
    let (m, ev, _) = run(&eng, ProfileName::Passive).await;
    wait_done(&m, &eng.id, Duration::from_secs(30)).await;
    let c = db(&eng);
    assert_eq!(count(&c, "SELECT attempts FROM run_chunk WHERE stage = 'enumerate' AND inputs = 'fail.example'"), 3);
    assert_eq!(count(&c, "SELECT COUNT(*) FROM run_chunk WHERE state = 'failed'"), 1);
    assert!(count(&c, "SELECT COUNT(*) FROM subdomain WHERE host LIKE '%.acme.example'") > 0, "the other root still ran");
    let last = ev.states.lock().unwrap().last().unwrap().clone();
    assert_eq!(last.state, RunState::Completed);
    assert_eq!(last.stage(Stage::Enumerate).error_count, 1);
    assert!(ev.lines.lock().unwrap().iter().any(|l| l.msg.contains("retry 1 of 2")));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_cannot_start_without_a_root_domain() {
    let eng = engagement("203.0.113.0/24", "");
    let m = RunManager::new();
    let req = StartRequest {
        engagement_id: eng.id.clone(),
        folder: eng.folder.clone(),
        settings: settings(),
        profile: ProfileName::Default,
        tools: Some(tools()),
        terms: terms(),
    };
    let e = m.start(req, Arc::new(Collect::default())).await.unwrap_err();
    assert!(e.message.contains("No root domain"), "{}", e.message);
}

fn set_program(eng: &Eng, p: &ProgramProfile) {
    let saved = program::set(&mut db(eng), p).unwrap();
    assert!(saved.issues.is_empty(), "{:?}", saved.issues);
}

fn header(name: &str, value: &str) -> Header {
    Header { name: name.into(), value: value.into() }
}

fn run_db(eng: &Eng) -> reconio_lib::pipeline::store::RunDb {
    reconio_lib::pipeline::store::RunDb::open(&eng.folder).unwrap()
}

/// ENG-10: a header with `{handle}` and no handle blocks the run, and it says which header.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_is_blocked_when_a_program_header_needs_a_handle() {
    let eng = engagement("acme.example", "");
    set_program(&eng, &ProgramProfile { headers: vec![header("X-Bug-Bounty", "{handle}")], ..Default::default() });
    let m = RunManager::new();
    let req = StartRequest {
        engagement_id: eng.id.clone(),
        folder: eng.folder.clone(),
        settings: settings(),
        profile: ProfileName::Default,
        tools: Some(tools()),
        terms: terms(),
    };
    let e = m.start(req, Arc::new(Collect::default())).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::RunBlocked);
    assert!(e.message.contains("X-Bug-Bounty") && e.message.contains("handle"), "{}", e.message);
    assert_eq!(count(&db(&eng), "SELECT COUNT(*) FROM run"), 0, "no run was created");
}

/// ENG-10 and RUN-11: the cap and headers reach the saved arguments, the run view and the run details.
#[tokio::test(flavor = "multi_thread")]
async fn program_caps_and_headers_are_applied_and_listed() {
    let eng = engagement("acme.example", "");
    set_program(
        &eng,
        &ProgramProfile {
            handle: Some("h1-pentester".into()),
            rate_cap: Some(10),
            rate_unit: RateUnit::Second,
            headers: vec![header("X-Bug-Bounty", "{handle}")],
            ..Default::default()
        },
    );
    let (m, ev, started) = run(&eng, ProfileName::Default).await;
    assert_eq!(started.caps.as_ref().unwrap().line, "httpx 10/s \u{b7} 1 header");
    wait_done(&m, &eng.id, Duration::from_secs(30)).await;
    let c = db(&eng);
    assert_eq!(state_of(&c), "completed");

    let args: String = c.query_row("SELECT args FROM run_stage WHERE stage = 'probe'", [], |r| r.get(0)).unwrap();
    let args: Vec<String> = serde_json::from_str(&args).unwrap();
    let at = args.iter().position(|a| a == "-rl").expect("-rl");
    assert_eq!(args[at + 1], "10", "the cap is lower than the profile rate");
    let h = args.iter().position(|a| a == "-H").expect("-H");
    assert_eq!(args[h + 1], "X-Bug-Bounty: h1-pentester");
    assert!(ev.lines.lock().unwrap().iter().any(|l| l.msg.contains("Program caps applied: httpx 10/s")));
    assert_eq!(ev.states.lock().unwrap().last().unwrap().caps.as_ref().unwrap().line, "httpx 10/s \u{b7} 1 header");

    let d = run_db(&eng).details(started.run_id).unwrap().unwrap();
    let caps = d.caps.unwrap();
    assert_eq!(caps.rate, "10/s");
    assert_eq!(caps.headers, vec![header("X-Bug-Bounty", "h1-pentester")]);
    assert!(d.args.iter().any(|a| a.command.contains("-H \"X-Bug-Bounty: h1-pentester\"")), "{:?}", d.args);
    // A later change to the program does not alter this run's record.
    set_program(&eng, &ProgramProfile::default());
    let again = run_db(&eng).details(started.run_id).unwrap().unwrap();
    assert_eq!(again.caps.unwrap().line, "httpx 10/s \u{b7} 1 header");
}

/// Without program data nothing is added and no caps line is shown.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_without_a_program_has_no_caps() {
    let eng = engagement("acme.example", "");
    let (m, _, started) = run(&eng, ProfileName::Default).await;
    assert!(started.caps.is_none());
    wait_done(&m, &eng.id, Duration::from_secs(30)).await;
    let args: String = db(&eng).query_row("SELECT args FROM run_stage WHERE stage = 'probe'", [], |r| r.get(0)).unwrap();
    assert!(!args.contains("\"-H\""), "{args}");
    assert!(run_db(&eng).details(started.run_id).unwrap().unwrap().caps.is_none());
}

/// Runs the real pinned tools with the exact arguments Reconio builds. Opt-in, because it uses
/// the network: passive sources for example.com (the IANA documentation domain), one DNS lookup
/// and one probe of example.com on ports 80 and 443. Scope is `example.com` as a domain rule,
/// so every enumerated name is dropped at check 2 and only the root is resolved and probed.
/// Run with: cargo test --test pipeline real_tools -- --ignored
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn real_tools_smoke() {
    let eng = engagement("example.com", "");
    let m = RunManager::new();
    let ev = Arc::new(Collect::default());
    let req = StartRequest {
        engagement_id: eng.id.clone(),
        folder: eng.folder.clone(),
        settings: settings(),
        profile: ProfileName::Default,
        tools: None,
        terms: terms(),
    };
    m.start(req, ev.clone()).await.unwrap();
    wait_done(&m, &eng.id, Duration::from_secs(15 * 60)).await;
    let c = db(&eng);
    let last = ev.states.lock().unwrap().last().unwrap().clone();
    for l in ev.lines.lock().unwrap().iter().filter(|l| l.tool != "httpx" || l.level != reconio_lib::pipeline::Level::Ok) {
        println!("{} {:?} {}", l.tool, l.level, l.msg);
    }
    assert_eq!(last.state, RunState::Completed);
    assert_eq!(count(&c, "SELECT COUNT(*) FROM run_chunk WHERE state <> 'done'"), 0, "every real chunk succeeded");
    assert_eq!(count(&c, "SELECT resolved FROM subdomain WHERE host = 'example.com'"), 1);
    assert!(count(&c, "SELECT COUNT(*) FROM http_service WHERE url IN ('http://example.com', 'https://example.com')") >= 1);
    assert_eq!(count(&c, "SELECT COUNT(*) FROM run_chunk WHERE parse_errors > 0 OR unknown_fields IS NOT NULL"), 0, "no output drift");
}

/// RUN-06: Pause ends the tools after their output is flushed; Resume runs only the unfinished
/// chunks, and nothing is lost or duplicated.
#[tokio::test(flavor = "multi_thread")]
async fn pause_and_resume_lose_and_duplicate_nothing() {
    let eng = engagement("*.big.example", "");
    let m = RunManager::new();
    let ev = Arc::new(Collect::default());
    let req = StartRequest {
        engagement_id: eng.id.clone(),
        folder: eng.folder.clone(),
        settings: one_at_a_time(),
        profile: ProfileName::Default,
        tools: Some(tools()),
        terms: terms(),
    };
    m.start(req, ev.clone()).await.unwrap();
    wait_for(&ev, Duration::from_secs(30), |v| v.stage(Stage::Probe).chunks_done >= 1).await;
    let v = m.pause(&eng.id).unwrap();
    assert_eq!(v.state, RunState::Pausing);
    wait_done(&m, &eng.id, Duration::from_secs(5)).await;
    let c = db(&eng);
    assert_eq!(state_of(&c), "paused");
    assert!(count(&c, "SELECT COUNT(*) FROM http_service") > 0, "results before Pause are kept");
    let run: i64 = c.query_row("SELECT id FROM run", [], |r| r.get(0)).unwrap();

    // A new run cannot start while this one is paused.
    let req = StartRequest {
        engagement_id: eng.id.clone(),
        folder: eng.folder.clone(),
        settings: one_at_a_time(),
        profile: ProfileName::Default,
        tools: Some(tools()),
        terms: terms(),
    };
    assert!(m.start(req, ev.clone()).await.unwrap_err().message.contains("paused"));

    m.resume(eng.id.clone(), eng.folder.clone(), one_at_a_time(), Some(tools()), run, ev.clone(), terms()).await.unwrap();
    wait_done(&m, &eng.id, Duration::from_secs(60)).await;
    assert_eq!(state_of(&c), "completed");
    assert_eq!(count(&c, "SELECT COUNT(*) FROM run_chunk WHERE state <> 'done'"), 0);
    let resolved = count(&c, "SELECT COUNT(*) FROM subdomain WHERE resolved = 1 AND wildcard = 0 AND probe_decision IS NULL");
    assert_eq!(count(&c, "SELECT COUNT(*) FROM http_service"), resolved, "every resolved host probed exactly once");
    assert_eq!(count(&c, "SELECT COUNT(*) FROM run"), 1, "Resume continues the same run");
    let last = ev.states.lock().unwrap().last().unwrap().clone();
    assert_eq!(last.stage(Stage::Probe).out_count as i64, resolved);
    assert!(ev.lines.lock().unwrap().iter().any(|l| l.msg.contains("resumed")));
}

/// RUN-07: a run left running by a crash is marked interrupted on the next look, its running
/// chunks go back to pending, and Resume finishes it.
#[tokio::test(flavor = "multi_thread")]
async fn a_crashed_run_is_interrupted_and_resumes() {
    let eng = engagement("*.big.example", "");
    let m = RunManager::new();
    let ev = Arc::new(Collect::default());
    let req = StartRequest {
        engagement_id: eng.id.clone(),
        folder: eng.folder.clone(),
        settings: one_at_a_time(),
        profile: ProfileName::Default,
        tools: Some(tools()),
        terms: terms(),
    };
    m.start(req, ev.clone()).await.unwrap();
    wait_for(&ev, Duration::from_secs(30), |v| v.stage(Stage::Probe).chunks_done >= 1).await;
    m.pause(&eng.id).unwrap();
    wait_done(&m, &eng.id, Duration::from_secs(5)).await;
    // What a crash leaves behind: the run and one chunk still marked running.
    let c = db(&eng);
    c.execute("UPDATE run SET state = 'running'", []).unwrap();
    c.execute("UPDATE run_chunk SET state = 'running' WHERE id = (SELECT MIN(id) FROM run_chunk WHERE state = 'pending')", []).unwrap();

    let fresh = RunManager::new(); // a new app session
    let run = fresh.recover_once(&eng.id, &eng.folder).unwrap().expect("the run is recovered");
    assert_eq!(state_of(&c), "interrupted");
    assert_eq!(count(&c, "SELECT COUNT(*) FROM run_chunk WHERE state = 'running'"), 0);
    assert!(fresh.recover_once(&eng.id, &eng.folder).unwrap().is_none(), "once per session");

    fresh.resume(eng.id.clone(), eng.folder.clone(), one_at_a_time(), Some(tools()), run, ev.clone(), terms()).await.unwrap();
    wait_done(&fresh, &eng.id, Duration::from_secs(60)).await;
    assert_eq!(state_of(&c), "completed");
    let resolved = count(&c, "SELECT COUNT(*) FROM subdomain WHERE resolved = 1 AND wildcard = 0 AND probe_decision IS NULL");
    assert_eq!(count(&c, "SELECT COUNT(*) FROM http_service"), resolved);
}

/// RUN-09: Retry runs a failed chunk again (here it fails again), Skip leaves it out.
#[tokio::test(flavor = "multi_thread")]
async fn retry_and_skip_a_failed_chunk() {
    let eng = engagement("fail.example\n*.acme.example", "");
    let m = RunManager::new();
    let ev = Arc::new(Collect::default());
    let req = StartRequest {
        engagement_id: eng.id.clone(),
        folder: eng.folder.clone(),
        settings: settings(),
        profile: ProfileName::Passive,
        tools: Some(tools()),
        terms: terms(),
    };
    m.start(req, ev.clone()).await.unwrap();
    wait_done(&m, &eng.id, Duration::from_secs(30)).await;
    let c = db(&eng);
    let seq: u32 = c.query_row("SELECT seq FROM run_chunk WHERE inputs = 'fail.example'", [], |r| r.get(0)).unwrap();
    let chunks = count(&c, "SELECT COUNT(*) FROM run_chunk");
    let last = ev.states.lock().unwrap().last().unwrap().clone();
    assert_eq!(last.failed_chunks.len(), 1);
    assert_eq!(last.failed_chunks[0].seq, seq);

    // Retry on a finished run resumes it with that one chunk.
    let v = m.retry_chunk(eng.id.clone(), eng.folder.clone(), settings(), Some(tools()), Stage::Enumerate, seq, ev.clone(), terms()).await.unwrap().unwrap();
    assert_eq!(v.state, RunState::Running);
    wait_done(&m, &eng.id, Duration::from_secs(30)).await;
    assert_eq!(state_of(&c), "completed");
    assert_eq!(count(&c, "SELECT COUNT(*) FROM run_chunk WHERE state = 'failed'"), 1, "it failed again");
    assert_eq!(count(&c, "SELECT COUNT(*) FROM run_chunk"), chunks, "no chunk was added");

    let v = m.skip_chunk(&eng.id, &eng.folder, Stage::Enumerate, seq).unwrap().unwrap();
    assert!(v.failed_chunks.is_empty());
    assert_eq!(count(&c, "SELECT COUNT(*) FROM run_chunk WHERE state = 'skipped'"), 1);
}

/// RUN-08: beyond the limit a run waits in the queue with its position, and starts when a slot frees.
#[tokio::test(flavor = "multi_thread")]
async fn runs_beyond_the_limit_wait_in_a_queue() {
    let a = engagement("slow.example", "");
    let b = engagement("*.acme.example", "");
    let m = RunManager::new();
    let ev = Arc::new(Collect::default());
    let req = |e: &Eng| StartRequest {
        engagement_id: e.id.clone(),
        folder: e.folder.clone(),
        settings: one_at_a_time(),
        profile: ProfileName::Passive,
        tools: Some(tools()),
        terms: terms(),
    };
    let va = m.start(req(&a), ev.clone()).await.unwrap();
    assert_eq!(va.state, RunState::Running);
    let vb = m.start(req(&b), ev.clone()).await.unwrap();
    assert_eq!(vb.state, RunState::Queued);
    assert_eq!(vb.queue_position, Some(1));
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(state_of(&db(&b)), "queued", "it waits while the slot is taken");
    m.stop(&a.id, &a.folder).unwrap();
    wait_done(&m, &b.id, Duration::from_secs(30)).await;
    assert_eq!(state_of(&db(&a)), "stopped");
    assert_eq!(state_of(&db(&b)), "completed");
}

/// SCOPE-11 / J6: a host whose CNAME points to a hosted service is held and never sent to httpx
/// before the user chooses Probe. Probe on a finished run probes only that host, in the same run;
/// remembered, the decision applies in the next run without asking.
#[tokio::test(flavor = "multi_thread")]
async fn third_party_hosts_are_held_until_the_user_chooses() {
    use reconio_lib::pipeline::thirdparty::{ProviderChoice, TpDecision as Decision};
    let eng = engagement("*.acme.example", "");
    let (m, ev, _) = run(&eng, ProfileName::Default).await;
    wait_done(&m, &eng.id, Duration::from_secs(30)).await;
    let c = db(&eng);
    assert_eq!(count(&c, "SELECT COUNT(*) FROM subdomain WHERE host = 'shop.acme.example' AND third_party = 'Shopify' AND probe_decision = 'held'"), 1);
    assert_eq!(count(&c, "SELECT COUNT(*) FROM run_chunk WHERE stage = 'probe' AND inputs LIKE '%shop.acme.example%'"), 0, "never sent to httpx");
    assert_eq!(count(&c, "SELECT COUNT(*) FROM http_service WHERE url LIKE '%shop.acme.example%'"), 0);
    let last = ev.states.lock().unwrap().last().unwrap().clone();
    assert_eq!(last.held, 1);
    assert!(ev.lines.lock().unwrap().iter().any(|l| l.msg.contains("held for review") && l.msg.contains("Shopify")));

    // The review list groups it under Shopify with its full chain.
    let rdb = reconio_lib::pipeline::store::RunDb::open(&eng.folder).unwrap();
    let v = rdb.third_party_view(Some(last.run_id)).unwrap();
    assert_eq!(v.groups.len(), 1);
    assert_eq!(v.groups[0].provider, "Shopify");
    assert_eq!(v.groups[0].hosts[0].chain, vec!["acme-shop.myshopify.com", "shops.myshopify.com"]);
    drop(rdb);

    // Probe for the provider, remembered: the finished run reopens and probes only that host.
    let live_before = count(&c, "SELECT COUNT(*) FROM http_service");
    let probe = m
        .decide(
            eng.id.clone(),
            eng.folder.clone(),
            settings(),
            Some(tools()),
            vec![],
            vec![ProviderChoice { provider: "Shopify".into(), decision: Decision::Probe }],
            true,
            ev.clone(),
            terms(),
        )
        .await
        .unwrap();
    assert_eq!(probe, vec!["shop.acme.example"]);
    wait_done(&m, &eng.id, Duration::from_secs(30)).await;
    assert_eq!(state_of(&c), "completed");
    assert_eq!(count(&c, "SELECT COUNT(*) FROM run"), 1, "probed as part of the same run");
    assert_eq!(count(&c, "SELECT COUNT(*) FROM http_service"), live_before + 1);
    assert_eq!(
        count(&c, "SELECT COUNT(*) FROM third_party_decision WHERE match_kind = 'provider' AND value = 'Shopify' AND decision = 'probe' AND decided_by <> ''"),
        1
    );

    // Next run: the remembered decision applies without asking.
    let ev2 = Arc::new(Collect::default());
    let req = StartRequest {
        engagement_id: eng.id.clone(),
        folder: eng.folder.clone(),
        settings: settings(),
        profile: ProfileName::Default,
        tools: Some(tools()),
        terms: terms(),
    };
    m.start(req, ev2.clone()).await.unwrap();
    wait_done(&m, &eng.id, Duration::from_secs(30)).await;
    assert_eq!(
        count(&c, "SELECT COUNT(*) FROM subdomain WHERE host = 'shop.acme.example' AND probe_decision = 'probe' AND decided_how = 'remembered_provider'"),
        1
    );
    assert_eq!(ev2.states.lock().unwrap().last().unwrap().held, 0);
}

/// The engagement policy Skip decides without asking; such hosts stay in scope and are not probed.
#[tokio::test(flavor = "multi_thread")]
async fn policy_skip_never_probes_third_party_hosts() {
    use reconio_lib::pipeline::thirdparty::{Policy, TpPolicy};
    let eng = engagement("*.acme.example", "");
    reconio_lib::pipeline::store::RunDb::open(&eng.folder).unwrap().set_tp_policy(TpPolicy { policy: Policy::Skip, cdn_as_third_party: false }).unwrap();
    let (m, ev, _) = run(&eng, ProfileName::Default).await;
    wait_done(&m, &eng.id, Duration::from_secs(30)).await;
    let c = db(&eng);
    assert_eq!(count(&c, "SELECT COUNT(*) FROM subdomain WHERE host = 'shop.acme.example' AND probe_decision = 'skip' AND scope_state = 'in'"), 1);
    assert_eq!(count(&c, "SELECT COUNT(*) FROM http_service WHERE url LIKE '%shop.acme.example%'"), 0);
    assert_eq!(ev.states.lock().unwrap().last().unwrap().held, 0);
}
