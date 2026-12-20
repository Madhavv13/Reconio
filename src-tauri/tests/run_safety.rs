//! Run safety regression suite (PRD §11.3, §12). RELEASE BLOCKER, like the scope suite: these
//! tests are about what Reconio sends to a tool and what it does with what comes back.
//!
//! They run the real orchestrator against `examples/faketool.rs`. A run whose resolver is in
//! 198.18.0.0/15 gets an input log from the fake tool (`<temp dir>/reconio-faketool-<resolver>.log`,
//! one `role<TAB>input` line per input), so a test can state exactly which hosts reached dnsx
//! and httpx. Every test uses a resolver of its own.

use reconio_lib::engagements::{NewEngagement, Store};
use reconio_lib::error::ErrorCode;
use reconio_lib::pipeline::log::LogLine;
use reconio_lib::pipeline::manager::{StartRequest, TermsAccepted};
use reconio_lib::pipeline::orchestrator::{Intent, ToolSet, final_state};
use reconio_lib::pipeline::store::RunDb;
use reconio_lib::pipeline::{Events, Profile, ProfileName, RunManager, RunState, RunView, Stage};
use reconio_lib::scope::{Effect, Rule};
use reconio_lib::settings::Settings;
use reconio_lib::tools::Tool;
use rusqlite::Connection;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The proof of accepted terms every start needs (PRD 15.3): a store of its own that accepted them.
fn terms() -> TermsAccepted {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    reconio_lib::terms::accept(&store, reconio_lib::terms::TERMS_VERSION).unwrap();
    TermsAccepted::check(&store).unwrap()
}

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

/// Settings whose resolver asks the fake tool for an input log, two chunks at a time.
fn settings(resolver: &str) -> Settings {
    let mut s = Settings::default();
    s.performance.chunks_per_stage = 2;
    s.resolvers = vec![resolver.to_string()];
    let _ = std::fs::remove_file(log_path(resolver));
    s
}

fn log_path(resolver: &str) -> PathBuf {
    std::env::temp_dir().join(format!("reconio-faketool-{resolver}.log"))
}

/// What the fake tool was sent as `role` (`dnsx`, `httpx`), wildcard probe names left out.
fn sent(resolver: &str, role: &str) -> Vec<String> {
    let text = std::fs::read_to_string(log_path(resolver)).unwrap_or_default();
    text.lines().filter_map(|l| l.split_once('\t')).filter(|(r, h)| *r == role && !h.starts_with("rw-")).map(|(_, h)| h.to_string()).collect()
}

fn db(eng: &Eng) -> Connection {
    Connection::open(eng.folder.join("engagement.db")).unwrap()
}

fn count(c: &Connection, sql: &str) -> i64 {
    c.query_row(sql, [], |r| r.get(0)).unwrap()
}

fn state_of(c: &Connection) -> String {
    c.query_row("SELECT state FROM run ORDER BY id DESC LIMIT 1", [], |r| r.get(0)).unwrap()
}

async fn wait_done(m: &RunManager, id: &str, limit: Duration) {
    let t = Instant::now();
    while m.is_active(id) {
        assert!(t.elapsed() < limit, "run did not end within {limit:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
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

async fn start(eng: &Eng, s: Settings) -> (Arc<RunManager>, Arc<Collect>) {
    let m = RunManager::new();
    let ev = Arc::new(Collect::default());
    let req = StartRequest {
        engagement_id: eng.id.clone(),
        folder: eng.folder.clone(),
        settings: s,
        profile: ProfileName::Default,
        tools: Some(tools()),
        terms: terms(),
    };
    m.start(req, ev.clone()).await.unwrap();
    (m, ev)
}

/// A run that is paused in the middle, as the database of a real one would show it: the roots
/// are enumerated, and `build` adds the hosts, chunks and addresses the test needs.
fn paused_run(eng: &Eng, s: &Settings, roots: &[&str], build: impl FnOnce(&RunDb, i64)) -> i64 {
    let db = RunDb::open(&eng.folder).unwrap();
    let profile = serde_json::to_string(&Profile::build(ProfileName::Default, s)).unwrap();
    let run = db.create_run(&profile, RunState::Paused).unwrap();
    for (i, r) in roots.iter().enumerate() {
        let id = db.insert_chunk(run, Stage::Enumerate, i as u32 + 1, &[r.to_string()]).unwrap();
        db.chunk_state(id, "done", 1, None).unwrap();
    }
    build(&db, run);
    run
}

fn found(db: &RunDb, run: i64, host: &str, root: &str) {
    RunDb::upsert_subdomain(&db.conn, run, host, root, &["fake".to_string()], false).unwrap();
}

fn resolved(db: &RunDb, run: i64, host: &str, root: &str, ip: &str) {
    RunDb::set_resolved(&db.conn, run, host, root, &[ip.parse().unwrap()], &[], &[], false).unwrap();
}

fn chunk(db: &RunDb, run: i64, stage: Stage, seq: u32, hosts: &[&str]) {
    chunk_in_state(db, run, stage, seq, hosts, "pending");
}

fn chunk_in_state(db: &RunDb, run: i64, stage: Stage, seq: u32, hosts: &[&str], state: &str) {
    let inputs: Vec<String> = hosts.iter().map(|h| h.to_string()).collect();
    let id = db.insert_chunk(run, stage, seq, &inputs).unwrap();
    db.chunk_state(id, "pending", 0, None).unwrap();
    db.chunk_state(id, state, 1, None).unwrap();
}

/// What the user does in the Scope screen while a run is paused: adds rules.
fn add_rule(eng: &Eng, text: &str, effect: Effect) {
    let r = Rule::from_input(text, effect).unwrap();
    db(eng)
        .execute(
            "INSERT INTO scope_rule (kind, effect, pattern, normalized, created_at) VALUES (?1, ?2, ?3, ?4, 1)",
            rusqlite::params![r.kind.as_str(), r.effect.as_str(), r.pattern, r.normalized],
        )
        .unwrap();
}

fn drops(c: &Connection, stage: &str) -> Vec<(String, String)> {
    let mut st = c.prepare("SELECT value, reason FROM scope_drop WHERE stage = ?1 ORDER BY value").unwrap();
    st.query_map([stage], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(|r| r.unwrap()).collect()
}

/// SCOPE-08, the launch-time check. A run is paused; the user adds out-of-scope rules; the run is
/// resumed. Not one host that the rules now rule out may reach dnsx or httpx, whichever way it
/// was waiting: in a chunk, or found and never chunked.
#[tokio::test(flavor = "multi_thread")]
async fn a_rule_added_while_a_run_is_paused_keeps_its_hosts_from_every_tool() {
    let resolver = "198.18.101.1";
    let eng = engagement("*.acme.example", "");
    let s = settings(resolver);
    let run = paused_run(&eng, &s, &["acme.example"], |db, run| {
        // Resolve: one chunk, and two hosts that were found but never put in a chunk.
        for h in ["r-ok", "r-bad", "f-ok", "f-bad"] {
            found(db, run, &format!("{h}.acme.example"), "acme.example");
        }
        chunk(db, run, Stage::Resolve, 1, &["r-ok.acme.example", "r-bad.acme.example"]);
        // Probe: one chunk, and two hosts that were resolved but never put in a chunk. `p-ip` is
        // fine by name; its recorded address is what a new CIDR rule rules out.
        for (h, ip) in [("p-ok", "192.0.2.10"), ("p-bad", "192.0.2.11"), ("p-ip", "198.51.100.9"), ("q-ok", "192.0.2.12"), ("q-bad", "192.0.2.13")] {
            resolved(db, run, &format!("{h}.acme.example"), "acme.example", ip);
        }
        chunk(db, run, Stage::Probe, 1, &["p-ok.acme.example", "p-bad.acme.example", "p-ip.acme.example"]);
        // The resolved hosts were resolved by a chunk that ended before the pause.
        let all = ["p-ok", "p-bad", "p-ip", "q-ok", "q-bad"].map(|h| format!("{h}.acme.example"));
        chunk_in_state(db, run, Stage::Resolve, 2, &all.iter().map(String::as_str).collect::<Vec<_>>(), "done");
    });
    for bad in ["r-bad", "f-bad", "p-bad", "q-bad"] {
        add_rule(&eng, &format!("{bad}.acme.example"), Effect::Out);
    }
    add_rule(&eng, "198.51.100.0/24", Effect::Out);

    let m = RunManager::new();
    let ev = Arc::new(Collect::default());
    m.resume(eng.id.clone(), eng.folder.clone(), s, Some(tools()), run, ev.clone(), terms()).await.unwrap();
    wait_done(&m, &eng.id, Duration::from_secs(60)).await;

    let c = db(&eng);
    assert_eq!(state_of(&c), "completed");
    let (dnsx, httpx) = (sent(resolver, "dnsx"), sent(resolver, "httpx"));
    for bad in ["r-bad", "f-bad", "p-bad", "q-bad", "p-ip"] {
        let host = format!("{bad}.acme.example");
        assert!(!dnsx.contains(&host) && !httpx.contains(&host), "{host} reached a tool: dnsx {dnsx:?}, httpx {httpx:?}");
    }
    for ok in ["r-ok", "f-ok"] {
        assert!(dnsx.contains(&format!("{ok}.acme.example")), "{ok} still goes to dnsx: {dnsx:?}");
    }
    for ok in ["p-ok", "q-ok", "r-ok", "f-ok"] {
        assert!(httpx.contains(&format!("{ok}.acme.example")), "{ok} still goes to httpx: {httpx:?}");
    }
    // Every one is a recorded scope drop with the reason that applies.
    let resolve = drops(&c, "resolve");
    assert!(resolve.contains(&("r-bad.acme.example".into(), "out_rule".into())), "{resolve:?}");
    assert!(resolve.contains(&("f-bad.acme.example".into(), "out_rule".into())), "{resolve:?}");
    let probe = drops(&c, "probe");
    assert!(probe.contains(&("p-bad.acme.example".into(), "out_rule".into())), "{probe:?}");
    assert!(probe.contains(&("q-bad.acme.example".into(), "out_rule".into())), "{probe:?}");
    assert!(probe.contains(&("p-ip.acme.example → 198.51.100.9".into(), "ip_out_rule".into())), "{probe:?}");
    assert!(ev.lines.lock().unwrap().iter().any(|l| l.msg.contains("fail the scope rules as they are now")), "the log says why");
    // No chunk is left waiting for work that will never run.
    assert_eq!(count(&c, "SELECT COUNT(*) FROM run_chunk WHERE state IN ('pending', 'running')"), 0);
}

/// A host name that carries a newline cannot put a second host on the tool's stdin. Nothing in
/// Reconio writes such a name, so the row is made by hand here: what is in the database is judged
/// like anything else before it is sent.
#[tokio::test(flavor = "multi_thread")]
async fn a_stored_host_cannot_smuggle_another_through_a_line_break() {
    let resolver = "198.18.101.2";
    let eng = engagement("*.acme.example", "");
    let s = settings(resolver);
    let run = paused_run(&eng, &s, &["acme.example"], |db, run| {
        for h in ["ok.acme.example", "evil.example\nsmuggled.acme.example", "smuggled2.acme.example\nevil.example"] {
            found(db, run, h, "acme.example");
        }
    });
    let m = RunManager::new();
    m.resume(eng.id.clone(), eng.folder.clone(), s, Some(tools()), run, Arc::new(Collect::default()), terms()).await.unwrap();
    wait_done(&m, &eng.id, Duration::from_secs(60)).await;
    let dnsx = sent(resolver, "dnsx");
    assert!(dnsx.contains(&"ok.acme.example".to_string()), "{dnsx:?}");
    assert!(!dnsx.iter().any(|h| h.contains("evil") || h.contains("smuggled")), "{dnsx:?}");
    let resolve = drops(&db(&eng), "resolve");
    assert_eq!(resolve.len(), 2, "{resolve:?}");
    assert!(resolve.iter().all(|(v, _)| !v.contains('\n')), "a drop value is one line: {resolve:?}");
}

/// Check 4, httpx's own lookup: an address dnsx did not record for the host is a DNS mismatch, so
/// the row is dropped and logged even though the address itself is in scope.
#[tokio::test(flavor = "multi_thread")]
async fn a_response_from_an_address_dnsx_did_not_record_is_dropped() {
    let resolver = "198.18.101.3";
    let eng = engagement("*.drift.example", "");
    let (m, ev) = start(&eng, settings(resolver)).await;
    wait_done(&m, &eng.id, Duration::from_secs(60)).await;
    let c = db(&eng);
    assert_eq!(state_of(&c), "completed");
    assert_eq!(
        count(&c, "SELECT COUNT(*) FROM http_service WHERE url LIKE '%//drift.drift.example%'"),
        0,
        "no row for the host that answered from another address"
    );
    assert!(count(&c, "SELECT COUNT(*) FROM http_service WHERE url LIKE '%//www.drift.%'") == 1, "the others are kept");
    let probe: Vec<_> = drops(&c, "probe").into_iter().filter(|(_, r)| r == "dns_mismatch").collect();
    assert_eq!(probe.len(), 1, "{probe:?}");
    assert!(probe[0].0.starts_with("https://drift.drift.example") && probe[0].0.ends_with("→ 192.0.2.251"), "{probe:?}");
    assert_eq!(probe[0].1, "dns_mismatch");
    assert!(ev.lines.lock().unwrap().iter().any(|l| l.msg.contains("dropped") && l.msg.contains("address differs from the DNS answer")));
}

/// Finding: two resolve chunks at once. The wildcard detection runs once and both wait for it, so
/// a host that answers with the wildcard address is marked wildcard whichever chunk has it.
#[tokio::test(flavor = "multi_thread")]
async fn parallel_resolve_chunks_both_wait_for_the_wildcard_detection() {
    let resolver = "198.18.101.4";
    let eng = engagement("*.lagwild.example", "");
    let s = settings(resolver);
    let run = paused_run(&eng, &s, &["lagwild.example"], |db, run| {
        for h in ["www", "a", "b"] {
            found(db, run, &format!("{h}.lagwild.example"), "lagwild.example");
        }
        // The same wildcard host in both chunks: whichever chunk does not run the detection is
        // the one that would be ahead of it.
        chunk(db, run, Stage::Resolve, 1, &["www.lagwild.example", "a.lagwild.example"]);
        chunk(db, run, Stage::Resolve, 2, &["www.lagwild.example", "b.lagwild.example"]);
    });
    let m = RunManager::new();
    m.resume(eng.id.clone(), eng.folder.clone(), s, Some(tools()), run, Arc::new(Collect::default()), terms()).await.unwrap();
    wait_done(&m, &eng.id, Duration::from_secs(60)).await;
    let c = db(&eng);
    assert_eq!(state_of(&c), "completed");
    assert!(!sent(resolver, "httpx").contains(&"www.lagwild.example".to_string()), "a wildcard answer was probed: {:?}", sent(resolver, "httpx"));
    assert_eq!(count(&c, "SELECT COUNT(*) FROM subdomain WHERE host = 'www.lagwild.example' AND wildcard = 1"), 1);
    assert_eq!(count(&c, "SELECT COUNT(*) FROM http_service WHERE url LIKE '%//www.lagwild.example%'"), 0);
    assert_eq!(count(&c, "SELECT COUNT(*) FROM http_service WHERE url LIKE '%//a.lagwild.example%'"), 1);
    assert_eq!(count(&c, "SELECT COUNT(*) FROM http_service WHERE url LIKE '%//b.lagwild.example%'"), 1);
    let detections = std::fs::read_to_string(log_path(resolver)).unwrap().lines().filter(|l| l.starts_with("dnsx\trw-")).count();
    assert!(detections > 0 && detections <= 6, "the detection ran once ({detections} names)");
}

/// NFR-R1: a batch that cannot be saved is not acted on. The database refuses the second DNS
/// record; the hosts of that batch must not reach httpx, and the chunk fails instead of ending
/// as if its results were kept.
#[tokio::test(flavor = "multi_thread")]
async fn a_batch_that_cannot_be_saved_is_not_sent_on() {
    let resolver = "198.18.101.5";
    let eng = engagement("*.acme.example", "");
    db(&eng).execute_batch("CREATE TRIGGER refuse_second_record BEFORE INSERT ON dns_record WHEN (SELECT COUNT(*) FROM dns_record) >= 1 BEGIN SELECT RAISE(ABORT, 'disk full'); END;").unwrap();
    let (m, ev) = start(&eng, settings(resolver)).await;
    wait_done(&m, &eng.id, Duration::from_secs(90)).await;
    let c = db(&eng);
    // Every host that httpx was sent has its DNS record in the database.
    let mut st = c.prepare("SELECT s.host FROM subdomain s JOIN dns_record d ON d.subdomain_id = s.id").unwrap();
    let saved: Vec<String> = st.query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect();
    for h in sent(resolver, "httpx") {
        assert!(saved.contains(&h), "{h} was probed but its DNS record was never saved");
    }
    assert!(count(&c, "SELECT COUNT(*) FROM run_chunk WHERE stage = 'resolve' AND state = 'failed'") >= 1, "the chunk failed");
    assert!(ev.lines.lock().unwrap().iter().any(|l| l.msg.contains("could not be saved")), "the log says so");
}

/// RUN-05, RUN-06: the run ends the way the user last asked. Pause and then Stop is a Stop.
#[tokio::test(flavor = "multi_thread")]
async fn stop_after_pause_ends_stopped() {
    let eng = engagement("*.big.example", "");
    let mut s = Settings::default();
    s.performance.chunks_per_stage = 1;
    s.performance.runs_at_once = 1;
    let (m, ev) = start(&eng, s).await;
    wait_for(&ev, Duration::from_secs(30), |v| v.stage(Stage::Probe).chunks_done >= 1).await;
    m.pause(&eng.id).unwrap();
    m.stop(&eng.id, &eng.folder).unwrap();
    wait_done(&m, &eng.id, Duration::from_secs(10)).await;
    assert_eq!(state_of(&db(&eng)), "stopped");
    // And a Pause that comes after a Stop is refused.
    let eng = engagement("*.big.example", "");
    let mut s = Settings::default();
    s.performance.chunks_per_stage = 1;
    let (m, ev) = start(&eng, s).await;
    wait_for(&ev, Duration::from_secs(30), |v| v.stage(Stage::Probe).chunks_done >= 1).await;
    m.stop(&eng.id, &eng.folder).unwrap();
    assert_eq!(m.pause(&eng.id).unwrap_err().code, ErrorCode::Invalid);
    wait_done(&m, &eng.id, Duration::from_secs(10)).await;
    assert_eq!(state_of(&db(&eng)), "stopped");
}

#[test]
fn the_final_state_follows_the_last_request() {
    // Nobody asked for anything: the run finished.
    assert_eq!(final_state(false, Intent::None, || unreachable!()), RunState::Completed);
    // A Pause with work left waits for Resume; a Pause that arrives with nothing left does not.
    assert_eq!(final_state(true, Intent::Pause, || true), RunState::Paused);
    assert_eq!(final_state(true, Intent::Pause, || false), RunState::Completed);
    // A Stop is a Stop, even when the work was done or a Pause came first.
    assert_eq!(final_state(true, Intent::Stop, || unreachable!()), RunState::Stopped);
}

fn request(eng: &Eng, s: Settings) -> StartRequest {
    StartRequest { engagement_id: eng.id.clone(), folder: eng.folder.clone(), settings: s, profile: ProfileName::Default, tools: Some(tools()), terms: terms() }
}

/// SCOPE-11, fail closed: when the third-party policy cannot be read the run does not start, and
/// the run that was created for it ends as stopped with the reason, not as "queued" for ever.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_does_not_start_when_the_third_party_policy_cannot_be_read() {
    let resolver = "198.18.101.6";
    let eng = engagement("*.acme.example", "");
    db(&eng).execute_batch("DROP TABLE third_party_decision").unwrap();
    let m = RunManager::new();
    let e = m.start(request(&eng, settings(resolver)), Arc::new(Collect::default())).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::RunBlocked);
    assert!(e.message.contains("third-party policy") && e.message.contains("Nothing was sent"), "{}", e.message);
    assert!(!m.is_active(&eng.id), "the engagement's slot is free again");
    let c = db(&eng);
    assert_eq!(state_of(&c), "stopped");
    let why: String = c.query_row("SELECT error FROM run", [], |r| r.get(0)).unwrap();
    assert!(why.contains("third-party policy"), "{why}");
    assert!(sent(resolver, "dnsx").is_empty() && sent(resolver, "httpx").is_empty(), "no tool was started");
}

/// RUN-01: two starts at once in one engagement make one run. The second is refused before it
/// creates anything.
#[tokio::test(flavor = "multi_thread")]
async fn two_starts_at_once_make_one_run() {
    let eng = engagement("*.acme.example", "");
    let m = RunManager::new();
    let ev = Arc::new(Collect::default());
    let (a, b) = tokio::join!(m.start(request(&eng, settings("198.18.101.7")), ev.clone()), m.start(request(&eng, settings("198.18.101.7")), ev.clone()));
    assert!(a.is_ok() != b.is_ok(), "exactly one start goes through: {:?} / {:?}", a.as_ref().err(), b.as_ref().err());
    let e = a.err().or(b.err()).unwrap();
    assert_eq!(e.code, ErrorCode::RunBlocked);
    assert!(e.message.contains("already active"), "{}", e.message);
    wait_done(&m, &eng.id, Duration::from_secs(60)).await;
    let c = db(&eng);
    assert_eq!(count(&c, "SELECT COUNT(*) FROM run"), 1, "one run row, no orphan");
    assert_eq!(state_of(&c), "completed");
}

/// RUN-08: the queue count and the insert are one step, so runs in different engagements that
/// start at once cannot both take the last free place.
#[tokio::test(flavor = "multi_thread")]
async fn starts_at_once_in_different_engagements_respect_the_limit() {
    let engs: Vec<Eng> = (0..3).map(|_| engagement("*.big.example", "")).collect();
    let m = RunManager::new();
    let ev = Arc::new(Collect::default());
    let mut s = settings("198.18.101.8");
    s.performance.runs_at_once = 1;
    let results = futures_join(&m, &engs, &s, &ev).await;
    assert!(results.iter().all(|r| r.is_ok()));
    let queued = results.iter().filter(|r| r.as_ref().unwrap().state == RunState::Queued).count();
    assert_eq!(queued, 2, "one runs, the other two wait: {:?}", results.iter().map(|r| r.as_ref().unwrap().state).collect::<Vec<_>>());
    for e in &engs {
        let _ = m.stop(&e.id, &e.folder);
    }
    for e in &engs {
        wait_done(&m, &e.id, Duration::from_secs(30)).await;
    }
}

async fn futures_join(m: &Arc<RunManager>, engs: &[Eng], s: &Settings, ev: &Arc<Collect>) -> Vec<reconio_lib::error::AppResult<RunView>> {
    let mut set = tokio::task::JoinSet::new();
    for (i, e) in engs.iter().enumerate() {
        let (m, ev, req) = (m.clone(), ev.clone(), request(e, s.clone()));
        set.spawn(async move { (i, m.start(req, ev).await) });
    }
    let mut out: Vec<Option<_>> = engs.iter().map(|_| None).collect();
    while let Some(r) = set.join_next().await {
        let (i, v) = r.unwrap();
        out[i] = Some(v);
    }
    out.into_iter().map(|v| v.unwrap()).collect()
}

/// PRD 15.3: the token every start needs is only given for accepted terms.
#[test]
fn a_start_needs_accepted_terms() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    assert_eq!(TermsAccepted::check(&store).unwrap_err().code, ErrorCode::TermsNotAccepted);
    reconio_lib::terms::accept(&store, reconio_lib::terms::TERMS_VERSION).unwrap();
    assert!(TermsAccepted::check(&store).is_ok());
}

/// A damaged saved profile refuses the resume. It is not replaced by a default one, and the run
/// stays as it was.
#[tokio::test(flavor = "multi_thread")]
async fn a_damaged_profile_refuses_the_resume() {
    let resolver = "198.18.101.9";
    let eng = engagement("*.acme.example", "");
    let s = settings(resolver);
    let run = paused_run(&eng, &s, &["acme.example"], |db, run| {
        found(db, run, "a.acme.example", "acme.example");
        chunk(db, run, Stage::Resolve, 1, &["a.acme.example"]);
    });
    let m = RunManager::new();
    for damaged in ["{ not json", r#"{"name":"default"}"#] {
        db(&eng).execute("UPDATE run SET profile = ?1", [damaged]).unwrap();
        let e = m.resume(eng.id.clone(), eng.folder.clone(), s.clone(), Some(tools()), run, Arc::new(Collect::default()), terms()).await.unwrap_err();
        assert_eq!(e.code, ErrorCode::RunBlocked);
        assert!(e.message.contains("damaged"), "{}", e.message);
        assert!(!m.is_active(&eng.id));
        assert_eq!(state_of(&db(&eng)), "paused", "the run is left as it was");
    }
    // What a stored run looks like on screen: shown, with the reason.
    let v = RunDb::open(&eng.folder).unwrap().run_view(&eng.id, run, vec![]).unwrap().unwrap();
    assert!(v.error.is_some_and(|m| m.contains("damaged")));
    assert!(sent(resolver, "dnsx").is_empty(), "nothing was sent");
}
