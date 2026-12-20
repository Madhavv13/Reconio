//! The orchestrator (§11). Stages run at the same time, joined by channels, so resolve starts on
//! the first chunk of subdomains before enumeration ends (RUN-03):
//!
//! ```text
//! roots ─ enumerate (subfinder, one chunk per root) ─ check 2 ─▶ chunk queue ─ resolve (dnsx)
//!       ─ check 3 + wildcard ─▶ chunk queue ─ probe (httpx) ─ check 4 ─▶ results
//! ```
//!
//! Every chunk is written to `run_chunk` before it starts and marked when it ends (§11.4).
//! A failed chunk is retried twice with backoff, then listed as failed; the stage goes on (RUN-09).
//! Results are committed as they stream in, batch by batch (NFR-R1). Pause and Stop end the tool
//! processes at once; their chunks go back to pending and Resume runs only those (RUN-05, RUN-06).

use super::adapters::{ParseStats, dnsx, httpx, subfinder};
use super::admit;
use super::log::Level;
use super::provider_config::{self, TempConfig};
use super::resume::{self, Plan};
use super::store::{HttpRow, RunDb};
use super::thirdparty;
use super::wildcard;
use super::{RunState, Stage, StageState};
use crate::db;
use crate::error::{AppError, AppResult, ErrorCode};
use crate::scope::{Decision, Reason, Verdict};
use crate::supervisor::{self, JobEnd, Stream, ToolLine};
use crate::tools::Tool;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::IpAddr;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::{Semaphore, watch};
use tokio::task::{JoinHandle, JoinSet};

pub const ATTEMPTS: u32 = 3;
/// Passes after the main one that pick up retried chunks and the hosts they produce.
const FINAL_PASSES: usize = 4;

mod ctx;

pub use ctx::{Ctx, Intent, Staged, ToolSet, final_state, fmt_n, reason_str};
use ctx::{fmt_dur, lock, stage_label};

/// Drop counts per deciding rule, for one summary log line per chunk.
#[derive(Default)]
struct DropTally(BTreeMap<String, u32>);

impl DropTally {
    fn add(&mut self, d: &Decision) {
        let label = match (&d.rule, d.reason) {
            (Some(r), _) => r.pattern.clone(),
            (None, Reason::PrivateAddress) => "private or local address".into(),
            (None, Reason::DnsMismatch) => "address differs from the DNS answer".into(),
            (None, _) => "no in-scope rule".into(),
        };
        *self.0.entry(label).or_default() += 1;
    }
    fn total(&self) -> u32 {
        self.0.values().sum()
    }
    fn rules(&self) -> String {
        self.0.keys().take(4).cloned().collect::<Vec<_>>().join(", ")
    }
    fn summary(&self, check: u8, what: &str) -> Option<String> {
        let n: u32 = self.0.values().sum();
        (n > 0).then(|| {
            let rules = self.0.keys().take(4).cloned().collect::<Vec<_>>().join(", ");
            format!("Check {check} dropped {} {what}{}: {rules}", fmt_n(n as u64), if n == 1 { "" } else { "s" })
        })
    }
}

// ---------- chunks ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChunkEnd {
    Done,
    Failed,
    Cancelled,
}

type Handler = Box<dyn FnMut(Vec<ToolLine>) + Send>;

/// Waits for the next chunk: `size` inputs, or what has arrived `wait` after the first one, or
/// what is left when the queue closes (§11.4). None when the queue is closed and empty, or on Stop.
async fn next_chunk(rx: &mut UnboundedReceiver<String>, size: usize, wait: Duration, cancel: &mut watch::Receiver<bool>) -> Option<Vec<String>> {
    let first = tokio::select! {
        x = rx.recv() => x?,
        _ = supervisor::cancelled(cancel) => return None,
    };
    let mut v = vec![first];
    let deadline = tokio::time::Instant::now() + wait;
    while v.len() < size {
        match tokio::time::timeout_at(deadline, rx.recv()).await {
            Ok(Some(x)) => v.push(x),
            _ => break,
        }
    }
    Some(v)
}

/// What a chunk really sends to its tool: the inputs that passed the scope rules as they are
/// now, at the moment the tool starts (`admit`, SCOPE-08). The handlers accept only output about
/// these hosts.
pub struct Sent {
    pub inputs: Vec<String>,
    pub set: Arc<HashSet<String>>,
}

/// Judges a chunk's inputs against the rules of now. A probe input is judged with the addresses
/// dnsx recorded for it in this run; an address that cannot be read fails the chunk, it does not
/// pass it.
fn admitted(ctx: &Ctx, stage: Stage, inputs: &[String]) -> AppResult<admit::Admit> {
    Ok(match stage {
        Stage::Enumerate => admit::enumerate(&ctx.roots, inputs),
        Stage::Resolve => admit::resolve(&ctx.matcher, inputs),
        Stage::Probe => {
            let recorded = lock(&ctx.db).host_ips(ctx.run_id, inputs)?;
            admit::probe(&ctx.matcher, inputs, &recorded)
        }
        Stage::Bruteforce => admit::Admit::default(),
    })
}

/// Records inputs a tool was not given as scope drops (once each, the same record and tally as
/// the checks) and says so in the log. `what` names the chunk or the plan they came from.
fn record_rejects(ctx: &Ctx, stage: Stage, rejects: &[admit::Rejected], what: &str) -> AppResult<()> {
    if rejects.is_empty() {
        return Ok(());
    }
    let tally = Mutex::new(DropTally::default());
    ctx.write("the scope drops", |c, fx| {
        for r in rejects {
            ctx.drop_item(c, fx, stage, &r.value, &r.decision, &tally)?;
            if stage == Stage::Resolve {
                let host = r.value.clone();
                fx.after(move || {
                    lock(&ctx.pending).remove(&host);
                });
            }
        }
        Ok(())
    })?;
    let (n, rules) = {
        let t = lock(&tally);
        (t.total(), t.rules())
    };
    if n > 0 {
        let bad = rejects.iter().filter(|r| r.malformed).count();
        let bad = if bad > 0 { format!("; {bad} not a valid host name") } else { String::new() };
        ctx.say(
            "reconio",
            Level::Warn,
            format!("{what}: {} not sent to {}, they fail the scope rules as they are now ({rules}{bad})", fmt_n(n as u64), stage.tool().name()),
        );
    }
    Ok(())
}

/// Runs one chunk with retries. `seq` reuses an existing chunk (Resume, Retry); None makes a new
/// one. The inputs are judged against the current scope first and only those that pass reach the
/// tool. `make` builds the arguments, any temporary files and a fresh output handler per attempt;
/// `finish` saves what only the end of a chunk knows (hosts that got no answer), and an error from
/// it, like a batch that was not saved, fails the attempt.
async fn exec_chunk(
    ctx: &Arc<Ctx>,
    stage: Stage,
    seq: Option<u32>,
    inputs: &[String],
    stats: &Arc<Mutex<ParseStats>>,
    mut finish: impl FnMut(&Sent) -> AppResult<()>,
    mut make: impl FnMut(&Sent) -> std::io::Result<(Vec<String>, Option<TempConfig>, Handler)>,
) -> (ChunkEnd, u32) {
    let tool = stage.tool();
    let prior = match seq {
        Some(s) => ctx.ok("the chunk state", lock(&ctx.db).chunk_by_seq(ctx.run_id, stage, s)).flatten().map(|(st, _)| st),
        None => None,
    };
    let seq = seq.unwrap_or_else(|| ctx.seq[stage as usize].fetch_add(1, Ordering::Relaxed) + 1);
    let label = format!("{} chunk {seq}", stage_label(stage));
    ctx.stage(stage, |s| {
        match prior.as_deref() {
            None => s.chunks_total += 1,
            Some("failed") => {
                s.chunks_done = s.chunks_done.saturating_sub(1);
                s.chunks_failed = s.chunks_failed.saturating_sub(1);
                s.error_count = s.error_count.saturating_sub(1);
            }
            Some("done") | Some("skipped") => s.chunks_done = s.chunks_done.saturating_sub(1),
            _ => {}
        }
        if matches!(s.state, StageState::Pending | StageState::Done | StageState::Failed | StageState::Paused) {
            s.state = StageState::Running;
            s.started_at.get_or_insert(db::now());
            s.ended_at = None;
        }
    });
    let fail_now = |why: String| {
        ctx.say(tool.name(), Level::Error, format!("{label} did not start: {why}. Nothing was sent to {}.", tool.name()));
        ctx.incomplete.store(true, Ordering::Relaxed);
        ctx.stage(stage, |s| {
            s.chunks_done += 1;
            s.chunks_failed += 1;
            s.error_count += 1;
        });
    };
    // A chunk that cannot be saved is not run: Resume would not know it, and its hosts would be
    // sent twice. They stay "found, never chunked" and the next pass plans them again.
    let id = match lock(&ctx.db).insert_chunk(ctx.run_id, stage, seq, inputs) {
        Ok(id) => id,
        Err(e) => {
            fail_now(format!("it could not be saved ({})", e.message));
            return (ChunkEnd::Failed, seq);
        }
    };
    // SCOPE-08: the rules as they are now, before any tool starts.
    let admit = match admitted(ctx, stage, inputs) {
        Ok(a) => a,
        Err(e) => {
            ctx.ok("the chunk state", lock(&ctx.db).chunk_state(id, "failed", 0, Some(&e.message)));
            fail_now(format!("its scope could not be checked ({})", e.message));
            return (ChunkEnd::Failed, seq);
        }
    };
    if let Err(e) = record_rejects(ctx, stage, &admit.rejected, &label) {
        ctx.ok("the chunk state", lock(&ctx.db).chunk_state(id, "failed", 0, Some(&e.message)));
        fail_now(format!("the hosts it must not send could not be recorded ({})", e.message));
        return (ChunkEnd::Failed, seq);
    }
    let sent = Sent { set: Arc::new(admit.ok.iter().cloned().collect()), inputs: admit.ok };
    if sent.inputs.is_empty() {
        ctx.ok("the chunk state", lock(&ctx.db).chunk_state(id, "done", 0, None));
        ctx.stage(stage, |s| s.chunks_done += 1);
        return (ChunkEnd::Done, seq);
    }
    let mut last_error = String::new();
    for attempt in 1..=ATTEMPTS {
        ctx.ok("the chunk state", lock(&ctx.db).chunk_state(id, "running", attempt, None));
        lock(stats).unsaved = 0;
        let end = match make(&sent) {
            Ok((args, temp, handler)) => {
                let r = supervisor::run_job(&ctx.tools.path(tool), &args, Some(sent.inputs.join("\n") + "\n"), ctx.cancel.clone(), handler).await;
                drop(temp);
                r
            }
            Err(e) => Err(supervisor::SupervisorError::Spawn(e)),
        };
        match end {
            Ok(JobEnd { cancelled: true, .. }) => {
                // Pause or Stop: the chunk goes back to pending; its output so far is kept (§11.4).
                ctx.ok("the chunk state", lock(&ctx.db).chunk_state(id, "pending", attempt, None));
                return (ChunkEnd::Cancelled, seq);
            }
            Ok(JobEnd { code: Some(0), .. }) => {
                let unsaved = lock(stats).unsaved;
                let ended = if unsaved > 0 {
                    Err(format!("{unsaved} batch{} of results could not be saved", if unsaved == 1 { "" } else { "es" }))
                } else {
                    finish(&sent).map_err(|e| e.message)
                };
                match ended {
                    Ok(()) => {
                        let st = lock(stats).clone();
                        {
                            let g = lock(&ctx.db);
                            ctx.ok("the chunk state", g.chunk_state(id, "done", attempt, None));
                            ctx.ok("the chunk counters", g.chunk_stats(id, st.failures, &st.unknown.iter().cloned().collect::<Vec<_>>()));
                        }
                        // RUN-16 counters: say what is unusual, and only that.
                        let fields = st.unknown.iter().cloned().collect::<Vec<_>>().join(", ");
                        let msg = match (st.failures, st.unknown.is_empty()) {
                            (0, true) => None,
                            (0, false) => Some(format!("{label}: {} output has fields Reconio does not know yet: {fields}", tool.name())),
                            (n, true) => Some(format!("{label}: {n} line{} could not be parsed", if n == 1 { "" } else { "s" })),
                            (n, false) => Some(format!("{label}: {n} line{} could not be parsed; new fields: {fields}", if n == 1 { "" } else { "s" })),
                        };
                        if let Some(m) = msg {
                            ctx.say("reconio", Level::Warn, m);
                        }
                        ctx.stage(stage, |s| s.chunks_done += 1);
                        return (ChunkEnd::Done, seq);
                    }
                    Err(m) => last_error = m,
                }
            }
            Ok(JobEnd { code, .. }) => last_error = format!("exit status {}", code.map(|c| c.to_string()).unwrap_or_else(|| "unknown".into())),
            Err(e) => last_error = e.to_string(),
        }
        if attempt < ATTEMPTS {
            let wait = 2u64.pow(attempt);
            ctx.say(tool.name(), Level::Error, format!("{label} failed: {last_error}, retry {attempt} of {} in {wait} s", ATTEMPTS - 1));
            let mut c = ctx.cancel.clone();
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(wait)) => {}
                _ = supervisor::cancelled(&mut c) => {
                    ctx.ok("the chunk state", lock(&ctx.db).chunk_state(id, "pending", attempt, None));
                    return (ChunkEnd::Cancelled, seq);
                }
            }
        }
    }
    ctx.ok("the chunk state", lock(&ctx.db).chunk_state(id, "failed", ATTEMPTS, Some(&last_error)));
    ctx.say(tool.name(), Level::Error, format!("{label} failed after {ATTEMPTS} tries: {last_error}. The run continues with the other chunks."));
    ctx.stage(stage, |s| {
        s.chunks_done += 1;
        s.chunks_failed += 1;
        s.error_count += 1;
    });
    (ChunkEnd::Failed, seq)
}

fn finish_stage(ctx: &Ctx, stage: Stage) {
    if ctx.cancelled() {
        return;
    }
    ctx.stage(stage, |s| {
        s.total_known = true;
        if s.state != StageState::Skipped {
            s.state = if s.chunks_total > 0 && s.chunks_failed == s.chunks_total { StageState::Failed } else { StageState::Done };
            s.ended_at = Some(db::now());
        }
    });
}

// ---------- enumerate ----------

/// Check 2 for hosts from enumeration (§11.3). Passing hosts are stored and queued for resolve,
/// once the batch is saved.
fn accept_found(ctx: &Ctx, root: &str, found: Vec<subfinder::Found>, to_resolve: &UnboundedSender<String>, tally: &Mutex<DropTally>) -> AppResult<()> {
    if found.is_empty() {
        return Ok(());
    }
    ctx.write("subdomains", |c, fx| {
        for f in found {
            if f.host != root && !f.host.ends_with(&format!(".{root}")) {
                continue;
            }
            let d = ctx.matcher.decide_host(&f.host);
            match d.verdict {
                Verdict::Out => ctx.drop_item(c, fx, Stage::Enumerate, &f.host, &d, tally)?,
                Verdict::In | Verdict::Pending => {
                    let pending = d.verdict == Verdict::Pending;
                    RunDb::upsert_subdomain(c, ctx.run_id, &f.host, root, &f.sources, pending)?;
                    let host = f.host;
                    fx.after(move || {
                        if pending {
                            lock(&ctx.pending).insert(host.clone());
                        }
                        if lock(&ctx.seen).insert(host.clone()) {
                            let _ = to_resolve.send(host);
                        }
                    });
                }
            }
        }
        Ok(())
    })?;
    let n = lock(&ctx.seen).len() as u32;
    ctx.stage(Stage::Enumerate, |s| s.out_count = n);
    Ok(())
}

async fn enumerate_root(ctx: Arc<Ctx>, seq: Option<u32>, root: String, to_resolve: UnboundedSender<String>) {
    let started = db::now();
    let stats = Arc::new(Mutex::new(ParseStats::default()));
    let tally = Arc::new(Mutex::new(DropTally::default()));
    let before = lock(&ctx.seen).len();
    let sources = if ctx.profile.enumerate.all { "all sources" } else { "default sources" };
    ctx.say("subfinder", Level::Info, format!("Enumerating {root} with {sources}"));
    let (end, seq) = exec_chunk(
        &ctx,
        Stage::Enumerate,
        seq,
        std::slice::from_ref(&root),
        &stats,
        |_| Ok(()),
        |_| {
            let temp = provider_config::write(&ctx.folder, &ctx.keys)?;
            let args = subfinder::args(&ctx.profile, &temp.config, &temp.provider_config);
            let (c, r, tx, st, ta) = (ctx.clone(), root.clone(), to_resolve.clone(), stats.clone(), tally.clone());
            let handler: Handler = Box::new(move |batch: Vec<ToolLine>| {
                let mut found = Vec::new();
                for l in batch {
                    match l.stream {
                        Stream::Stdout => {
                            if let Some(f) = subfinder::parse(&l.text, &mut lock(&st)) {
                                found.push(f);
                            }
                        }
                        Stream::Stderr => c.tool_stderr(Tool::Subfinder, &l.text),
                    }
                }
                if accept_found(&c, &r, found, &tx, &ta).is_err() {
                    lock(&st).unsaved += 1;
                }
            });
            Ok((args, Some(temp), handler))
        },
    )
    .await;
    if let Some(msg) = lock(&tally).summary(2, "host") {
        ctx.say("reconio", Level::Warn, msg);
    }
    if end == ChunkEnd::Done {
        let found = {
            let st = lock(&stats);
            st.lines - st.failures
        };
        let passed = lock(&ctx.seen).len() - before;
        ctx.ok("the chunk's result count", lock(&ctx.db).set_chunk_out(ctx.run_id, Stage::Enumerate, seq, found as u32));
        ctx.say(
            "subfinder",
            Level::Ok,
            format!("Found {} subdomains for {root} in {}, {} passed check 2", fmt_n(found), fmt_dur(db::now() - started), fmt_n(passed as u64)),
        );
    }
}

async fn enumerate(ctx: Arc<Ctx>, roots: Vec<(Option<u32>, String)>, send_roots: bool, to_resolve: UnboundedSender<String>) {
    if send_roots {
        ctx.stage(Stage::Enumerate, |s| {
            s.in_count = ctx.roots.len() as u32;
            s.state = StageState::Running;
            s.started_at = Some(db::now());
        });
        // The root domains themselves go through check 2 like any host: `*.acme.example` puts
        // the subdomains in scope, not `acme.example` itself.
        let tally = Mutex::new(DropTally::default());
        for r in ctx.roots.clone() {
            let found = vec![subfinder::Found { host: r.clone(), sources: vec!["scope".to_string()] }];
            // A root that could not be saved is not resolved: the log says so (write did) and the
            // run is marked incomplete.
            if accept_found(&ctx, &r, found, &to_resolve, &tally).is_err() {
                ctx.incomplete.store(true, Ordering::Relaxed);
            }
        }
    }
    let had_work = !roots.is_empty();
    let sem = Arc::new(Semaphore::new(ctx.profile.chunk.parallel.max(1) as usize));
    let mut set = JoinSet::new();
    for (seq, root) in roots {
        if ctx.cancelled() {
            break;
        }
        let Ok(permit) = sem.clone().acquire_owned().await else { break };
        let (c, tx) = (ctx.clone(), to_resolve.clone());
        set.spawn(async move {
            enumerate_root(c, seq, root, tx).await;
            drop(permit);
        });
    }
    while set.join_next().await.is_some() {}
    let n = lock(&ctx.seen).len() as u32;
    ctx.stage(Stage::Enumerate, |s| s.out_count = n);
    if had_work || send_roots {
        finish_stage(&ctx, Stage::Enumerate);
    }
}

// ---------- resolve ----------

/// Resolves random labels under every root to learn its wildcard answers (§11.2). Once per run
/// session; a resumed run checks again. Every resolve chunk calls this and waits for the one
/// detection in flight, so no chunk is judged before the wildcard answers are known. A detection
/// that failed or was cancelled is tried again by the next chunk.
async fn detect_wildcards(ctx: &Arc<Ctx>) {
    let _ = ctx.wild_once.get_or_try_init(|| detect_wildcards_once(ctx)).await;
}

async fn detect_wildcards_once(ctx: &Arc<Ctx>) -> Result<(), ()> {
    let names: Vec<String> = ctx.roots.iter().flat_map(|r| wildcard::probe_names(r)).collect();
    let found = Arc::new(Mutex::new(Vec::<dnsx::Answer>::new()));
    let sink = found.clone();
    let args = dnsx::args(&ctx.profile);
    let r = supervisor::run_job(&ctx.tools.path(Tool::Dnsx), &args, Some(names.join("\n") + "\n"), ctx.cancel.clone(), move |batch| {
        let mut st = ParseStats::default();
        let mut g = lock(&sink);
        for l in batch.iter().filter(|l| l.stream == Stream::Stdout) {
            if let Some(a) = dnsx::parse(&l.text, &mut st) {
                g.push(a);
            }
        }
    })
    .await;
    match r {
        Err(e) => {
            ctx.say("dnsx", Level::Warn, format!("Wildcard check failed ({e}). Wildcard answers are not marked in this run."));
            return Err(());
        }
        Ok(JobEnd { cancelled: true, .. }) => return Err(()),
        Ok(_) => {}
    }
    let mut w = lock(&ctx.wild);
    for a in lock(&found).iter() {
        if let Some(root) = wildcard::root_of_probe(&a.host) {
            w.add(root, &a.ips());
        }
    }
    for (root, ips) in w.roots() {
        ctx.say(
            "dnsx",
            Level::Info,
            format!("Wildcard DNS detected for *.{root} ({} addresses). Hosts that answer only with them are marked wildcard and not probed.", ips.len()),
        );
    }
    Ok(())
}

#[derive(Default)]
struct ResolveChunk {
    answered: HashSet<String>,
    resolved: u32,
    /// Third-party hosts held for review, and those decided without asking, by provider.
    held: BTreeMap<String, u32>,
    skipped: u32,
    /// Hosts not sent to probe because the third-party policy was not there to judge them.
    no_policy: u32,
}

/// Check 3 for dnsx answers (§11.3, §12.3): hostname plus every IP, pending hosts decided.
/// The results of the batch are saved together; what follows from them (the sets, the counters,
/// the probe queue) happens only once they are.
fn accept_answers(
    ctx: &Ctx,
    answers: Vec<dnsx::Answer>,
    to_probe: &Option<UnboundedSender<String>>,
    st: &Mutex<ResolveChunk>,
    tally: &Mutex<DropTally>,
) -> AppResult<()> {
    if answers.is_empty() {
        return Ok(());
    }
    // SCOPE-11: read once for the batch. Without it nothing is sent to probe (see below).
    let tp = lock(&ctx.tp).clone();
    ctx.write("DNS records", |c, fx| {
        for a in answers {
            let host = a.host.clone();
            fx.after(move || {
                lock(st).answered.insert(host);
            });
            let ips = a.ips();
            if ips.is_empty() {
                continue;
            }
            let d = ctx.matcher.decide(Some(&a.host), &ips);
            if d.verdict != Verdict::In {
                let value = match ctx.matcher.blamed_ip(&d, &ips) {
                    Some(ip) => format!("{} → {ip}", a.host),
                    None => a.host.clone(),
                };
                ctx.drop_item(c, fx, Stage::Resolve, &value, &d, tally)?;
                RunDb::delete_host(c, &a.host)?;
                let host = a.host.clone();
                fx.after(move || {
                    lock(&ctx.pending).remove(&host);
                });
                continue;
            }
            let root = ctx.root_of(&a.host);
            let wild = lock(&ctx.wild).is_wildcard(&root, &ips);
            RunDb::set_resolved(c, ctx.run_id, &a.host, &root, &a.a, &a.aaaa, &a.cname, wild)?;
            let host = a.host.clone();
            fx.after(move || {
                lock(&ctx.pending).remove(&host);
                if wild {
                    lock(&ctx.wild_hosts).insert(host);
                } else if lock(&ctx.resolved).insert(host) {
                    lock(st).resolved += 1;
                }
            });
            if wild {
                continue;
            }
            // SCOPE-11: a host whose CNAME chain leads to a third party is held, probed or skipped.
            // Without the policy (it could not be read) nothing is decided for the user, so nothing
            // is probed: fail closed.
            let mut probe = true;
            match &tp {
                None => {
                    probe = false;
                    fx.after(move || lock(st).no_policy += 1);
                }
                Some(cfg) => {
                    let flag = thirdparty::classify(&a.cname, &ctx.matcher, cfg.policy.cdn_as_third_party);
                    match &flag {
                        Some(f) => {
                            let (d, how) = cfg.decide(&a.host, &f.provider);
                            RunDb::set_third_party(c, &a.host, Some(f), d, how)?;
                            match d {
                                Some(thirdparty::TpDecision::Probe) => {}
                                Some(thirdparty::TpDecision::Skip) => {
                                    probe = false;
                                    fx.after(move || lock(st).skipped += 1);
                                }
                                None => {
                                    probe = false;
                                    let provider = f.provider.clone();
                                    fx.after(move || *lock(st).held.entry(provider).or_default() += 1);
                                }
                            }
                        }
                        None if !a.cname.is_empty() => RunDb::set_third_party(c, &a.host, None, None, "")?,
                        None => {}
                    }
                }
            }
            if probe && let Some(tx) = to_probe {
                let host = a.host;
                fx.after(move || {
                    if lock(&ctx.probed).insert(host.clone()) {
                        let _ = tx.send(host);
                    }
                });
            }
        }
        Ok(())
    })?;
    let n = lock(&ctx.resolved).len() as u32;
    ctx.stage(Stage::Resolve, |s| s.out_count = n);
    Ok(())
}

async fn resolve_chunk(ctx: Arc<Ctx>, seq: Option<u32>, inputs: Vec<String>, to_probe: Option<UnboundedSender<String>>) {
    detect_wildcards(&ctx).await;
    let stats = Arc::new(Mutex::new(ParseStats::default()));
    let st = Arc::new(Mutex::new(ResolveChunk::default()));
    let tally = Arc::new(Mutex::new(DropTally::default()));
    if seq.is_none() {
        ctx.stage(Stage::Resolve, |s| s.in_count += inputs.len() as u32);
    }
    ctx.say(
        "dnsx",
        Level::Info,
        format!("Resolve chunk started, {} hosts, {} threads, {}/s", fmt_n(inputs.len() as u64), ctx.profile.resolve.threads, ctx.profile.resolve.rate),
    );
    let (end, seq) = exec_chunk(
        &ctx,
        Stage::Resolve,
        seq,
        &inputs,
        &stats,
        |sent| {
            let ctx: &Ctx = &ctx;
            // Hosts dnsx did not answer for: pending ones are out of scope (SCOPE-10), the rest unresolved.
            let answered = lock(&st).answered.clone();
            let no_match = Decision { verdict: Verdict::Out, reason: Reason::NoInScopeMatch, rule: None };
            ctx.write("unresolved hosts", |c, fx| {
                for h in sent.inputs.iter().filter(|h| !answered.contains(*h)) {
                    if lock(&ctx.pending).contains(h) {
                        ctx.drop_item(c, fx, Stage::Resolve, h, &no_match, &tally)?;
                        RunDb::delete_host(c, h)?;
                        let host = h.clone();
                        fx.after(move || {
                            lock(&ctx.pending).remove(&host);
                        });
                    } else {
                        RunDb::set_unresolved(c, h)?;
                    }
                }
                Ok(())
            })
        },
        |sent| {
            let args = dnsx::args(&ctx.profile);
            let (c, tp, s, ss, ta, allowed) = (ctx.clone(), to_probe.clone(), st.clone(), stats.clone(), tally.clone(), sent.set.clone());
            let handler: Handler = Box::new(move |batch: Vec<ToolLine>| {
                let mut answers = Vec::new();
                for l in batch {
                    match l.stream {
                        Stream::Stdout => {
                            if let Some(a) = dnsx::parse(&l.text, &mut lock(&ss)) {
                                // Only the hosts this chunk was given: anything else on the output
                                // is not an answer to what was asked.
                                if allowed.contains(&a.host) {
                                    answers.push(a);
                                } else {
                                    lock(&ss).failures += 1;
                                }
                            }
                        }
                        Stream::Stderr => c.tool_stderr(Tool::Dnsx, &l.text),
                    }
                }
                if accept_answers(&c, answers, &tp, &s, &ta).is_err() {
                    lock(&ss).unsaved += 1;
                }
            });
            Ok((args, None, handler))
        },
    )
    .await;
    if end == ChunkEnd::Done {
        let n = lock(&st).resolved;
        ctx.ok("the chunk's result count", lock(&ctx.db).set_chunk_out(ctx.run_id, Stage::Resolve, seq, n));
        ctx.say("dnsx", Level::Ok, format!("Resolve chunk done, {} of {} resolved", fmt_n(n as u64), fmt_n(inputs.len() as u64)));
    }
    if let Some(msg) = lock(&tally).summary(3, "host") {
        ctx.say("reconio", Level::Warn, msg);
    }
    let (held, skipped, no_policy) = {
        let g = lock(&st);
        (g.held.clone(), g.skipped, g.no_policy)
    };
    if no_policy > 0 {
        ctx.say(
            "reconio",
            Level::Error,
            format!(
                "{} resolved host{} not probed: the third-party policy could not be read, so nothing is sent to probe without it. Start the run again after checking the engagement.",
                fmt_n(no_policy as u64),
                if no_policy == 1 { " was" } else { "s were" }
            ),
        );
    }
    let n: u32 = held.values().sum();
    if n > 0 {
        let who = held.iter().map(|(p, c)| format!("{p} {c}")).collect::<Vec<_>>().join(", ");
        ctx.say(
            "reconio",
            Level::Warn,
            format!(
                "{} host{} point to a third party and {} held for review before probing: {who}",
                fmt_n(n as u64),
                if n == 1 { "" } else { "s" },
                if n == 1 { "is" } else { "are" }
            ),
        );
    }
    if skipped > 0 {
        ctx.say(
            "reconio",
            Level::Info,
            format!(
                "{} third-party host{} skipped by a remembered decision or the engagement policy",
                fmt_n(skipped as u64),
                if skipped == 1 { "" } else { "s" }
            ),
        );
    }
}

async fn resolve(ctx: Arc<Ctx>, mut rx: UnboundedReceiver<String>, to_probe: Option<UnboundedSender<String>>, again: Vec<(u32, Vec<String>)>) {
    let mut cancel = ctx.cancel.clone();
    let sem = Arc::new(Semaphore::new(ctx.profile.chunk.parallel.max(1) as usize));
    let mut set = JoinSet::new();
    let wait = Duration::from_secs(ctx.profile.chunk.wait_s);
    let mut work = !again.is_empty();
    // Unfinished chunks first, exactly as they were (§11.4).
    for (seq, inputs) in again {
        let permit = tokio::select! {
            p = sem.clone().acquire_owned() => match p { Ok(p) => p, Err(_) => break },
            _ = supervisor::cancelled(&mut cancel) => break,
        };
        let (c, tp) = (ctx.clone(), to_probe.clone());
        set.spawn(async move {
            resolve_chunk(c, Some(seq), inputs, tp).await;
            drop(permit);
        });
    }
    while let Some(chunk) = next_chunk(&mut rx, ctx.profile.chunk.resolve_size, wait, &mut cancel).await {
        work = true;
        let permit = tokio::select! {
            p = sem.clone().acquire_owned() => match p { Ok(p) => p, Err(_) => break },
            _ = supervisor::cancelled(&mut cancel) => break,
        };
        let (c, tp) = (ctx.clone(), to_probe.clone());
        set.spawn(async move {
            resolve_chunk(c, None, chunk, tp).await;
            drop(permit);
        });
    }
    ctx.stage(Stage::Resolve, |s| s.total_known = true);
    while set.join_next().await.is_some() {}
    if work {
        finish_stage(&ctx, Stage::Resolve);
    }
}

// ---------- probe ----------

#[derive(Default)]
struct ProbeChunk {
    answered: HashSet<String>,
    failures: HashMap<String, httpx::Response>,
    responses: u32,
    redirects: Vec<String>,
}

/// Check 4 (§11.3): the address httpx connected to, and every redirect target.
///
/// This check is after the fact for httpx's own lookup. dnsx resolved the host and check 3 judged
/// its answers before the host was sent here, but httpx resolves the name again by itself, and
/// by the time it prints `host_ip` it has already connected. Reconio cannot make it connect to
/// the addresses dnsx saw (httpx is not told them), so the request to a different address has
/// been sent when this runs. What this does is keep the result out: an address that is out of
/// scope, or that dnsx did not record for the host (the DNS answer changed between the two
/// lookups, or a rebinding trick), is dropped and logged, and nothing about that response is
/// stored. The residual risk is the one request httpx made before the drop.
fn accept_responses(ctx: &Ctx, rs: Vec<httpx::Response>, st: &Mutex<ProbeChunk>, tally: &Mutex<DropTally>) -> AppResult<()> {
    if rs.is_empty() {
        return Ok(());
    }
    ctx.write("live hosts", |c, fx| {
        for r in rs {
            if r.error.is_some() {
                fx.after(move || {
                    lock(st).failures.entry(r.input.clone()).or_insert(r);
                });
                continue;
            }
            if let Some(ip) = r.ip {
                // The address httpx reached must be in scope ...
                let d = ctx.matcher.decide(Some(&r.input), &[ip]);
                if d.verdict != Verdict::In {
                    ctx.drop_item(c, fx, Stage::Probe, &format!("{} → {ip}", r.url), &d, tally)?;
                    continue;
                }
                // ... and one of the addresses dnsx recorded for this host, the ones check 3 judged.
                // A host with no recorded address has nothing to compare with and is dropped too.
                if !RunDb::recorded_ips(c, ctx.run_id, &r.input)?.contains(&ip) {
                    let d = Decision { verdict: Verdict::Out, reason: Reason::DnsMismatch, rule: None };
                    ctx.drop_item(c, fx, Stage::Probe, &format!("{} → {ip}", r.url), &d, tally)?;
                    continue;
                }
            }
            let row = HttpRow {
                host: &r.input,
                url: &r.url,
                scheme: &r.scheme,
                port: r.port,
                status: r.status,
                title: r.title.as_deref(),
                web_server: r.web_server.as_deref(),
                content_type: r.content_type.as_deref(),
                content_length: r.content_length,
                response_ms: r.response_ms,
                tech: &r.tech,
                ip: r.ip,
                cdn: r.cdn.as_deref(),
                location: r.location.as_deref(),
                error: None,
            };
            if RunDb::upsert_http(c, ctx.run_id, &row)? {
                let title = r.title.as_deref().map(|t| format!(" [{t}]")).unwrap_or_default();
                let server = r.web_server.as_deref().map(|s| format!(" {s}")).unwrap_or_default();
                let line = format!("{} {}{title}{server}", r.url, r.status.unwrap_or(0));
                let (host, url) = (r.input.clone(), r.url.clone());
                fx.after(move || {
                    lock(st).answered.insert(host);
                    if lock(&ctx.live).insert(url) {
                        lock(st).responses += 1;
                    }
                    ctx.say("httpx", Level::Ok, line);
                });
            }
            if let Some(target) = r.redirect.clone()
                && target != r.input
            {
                // A redirect to an address, not a name: judged by the IP rules. It is not a host to
                // resolve, so an in-scope one is only recorded in the `location` column.
                if let Ok(ip) = target.parse::<IpAddr>() {
                    let d = ctx.matcher.decide(None, &[ip]);
                    if d.verdict != Verdict::In {
                        ctx.drop_item(c, fx, Stage::Probe, &format!("{target} (redirect from {})", r.url), &d, tally)?;
                    }
                    continue;
                }
                let d = ctx.matcher.decide_host(&target);
                if d.verdict == Verdict::Out {
                    ctx.drop_item(c, fx, Stage::Probe, &format!("{target} (redirect from {})", r.url), &d, tally)?;
                } else {
                    fx.after(move || {
                        if !lock(&ctx.seen).contains(&target) {
                            lock(st).redirects.push(target);
                        }
                    });
                }
            }
        }
        Ok(())
    })?;
    let n = lock(&ctx.live).len() as u32;
    ctx.stage(Stage::Probe, |s| s.out_count = n);
    Ok(())
}

async fn probe_chunk(ctx: Arc<Ctx>, seq: Option<u32>, inputs: Vec<String>) -> Vec<String> {
    let stats = Arc::new(Mutex::new(ParseStats::default()));
    let st = Arc::new(Mutex::new(ProbeChunk::default()));
    let tally = Arc::new(Mutex::new(DropTally::default()));
    if seq.is_none() {
        ctx.stage(Stage::Probe, |s| s.in_count += inputs.len() as u32);
    }
    ctx.say("httpx", Level::Info, format!("Probe chunk started, {} hosts, ports {}", fmt_n(inputs.len() as u64), ctx.profile.ports()));
    let (end, seq) = exec_chunk(
        &ctx,
        Stage::Probe,
        seq,
        &inputs,
        &stats,
        |_| {
            let ctx: &Ctx = &ctx;
            // A host with no response on any port: keep one row when something was there but did not
            // answer (timeout, reset, TLS). Refused ports and names httpx cannot resolve are not hosts.
            let (answered, failures) = {
                let g = lock(&st);
                (g.answered.clone(), g.failures.clone())
            };
            ctx.write("probe errors", |c, fx| {
                for (host, r) in failures {
                    let class = r.error.clone().unwrap_or_default();
                    if answered.contains(&host) || !matches!(class.as_str(), "timeout" | "reset" | "tls" | "error") {
                        continue;
                    }
                    let row = HttpRow {
                        host: &host,
                        url: &r.url,
                        scheme: &r.scheme,
                        port: r.port,
                        status: None,
                        title: None,
                        web_server: None,
                        content_type: None,
                        content_length: None,
                        response_ms: None,
                        tech: &[],
                        ip: None,
                        cdn: None,
                        location: None,
                        error: Some(&class),
                    };
                    if RunDb::upsert_http(c, ctx.run_id, &row)? {
                        let url = r.url.clone();
                        fx.after(move || {
                            if lock(&ctx.live).insert(url.clone()) {
                                ctx.say("httpx", Level::Warn, format!("{url} no response ({class})"));
                            }
                        });
                    }
                }
                Ok(())
            })
        },
        |sent| {
            let args = httpx::args(&ctx.profile);
            let (c, s, ss, ta, allowed) = (ctx.clone(), st.clone(), stats.clone(), tally.clone(), sent.set.clone());
            let handler: Handler = Box::new(move |batch: Vec<ToolLine>| {
                let mut rs = Vec::new();
                for l in batch {
                    match l.stream {
                        Stream::Stdout => {
                            if let Some(r) = httpx::parse(&l.text, &mut lock(&ss)) {
                                // Only answers about the hosts this chunk was given.
                                if allowed.contains(&r.input) {
                                    rs.push(r);
                                } else {
                                    lock(&ss).failures += 1;
                                }
                            }
                        }
                        Stream::Stderr => c.tool_stderr(Tool::Httpx, &l.text),
                    }
                }
                if accept_responses(&c, rs, &s, &ta).is_err() {
                    lock(&ss).unsaved += 1;
                }
            });
            Ok((args, None, handler))
        },
    )
    .await;
    if end == ChunkEnd::Done {
        let n = lock(&st).responses;
        ctx.ok("the chunk's result count", lock(&ctx.db).set_chunk_out(ctx.run_id, Stage::Probe, seq, n));
        ctx.say("httpx", Level::Ok, format!("Probe chunk done, {} responses", fmt_n(n as u64)));
    }
    if let Some(msg) = lock(&tally).summary(4, "item") {
        ctx.say("reconio", Level::Warn, msg);
    }
    let n = lock(&ctx.live).len() as u32;
    ctx.stage(Stage::Probe, |s| s.out_count = n);
    std::mem::take(&mut lock(&st).redirects)
}

/// Returns in-scope redirect targets not yet seen in this run.
async fn probe(ctx: Arc<Ctx>, mut rx: UnboundedReceiver<String>, again: Vec<(u32, Vec<String>)>) -> Vec<String> {
    let mut cancel = ctx.cancel.clone();
    let sem = Arc::new(Semaphore::new(ctx.profile.chunk.parallel.max(1) as usize));
    let mut set = JoinSet::new();
    let wait = Duration::from_secs(ctx.profile.chunk.wait_s);
    let mut work = !again.is_empty();
    for (seq, inputs) in again {
        let permit = tokio::select! {
            p = sem.clone().acquire_owned() => match p { Ok(p) => p, Err(_) => break },
            _ = supervisor::cancelled(&mut cancel) => break,
        };
        let c = ctx.clone();
        set.spawn(async move {
            let r = probe_chunk(c, Some(seq), inputs).await;
            drop(permit);
            r
        });
    }
    while let Some(chunk) = next_chunk(&mut rx, ctx.profile.chunk.probe_size, wait, &mut cancel).await {
        work = true;
        let permit = tokio::select! {
            p = sem.clone().acquire_owned() => match p { Ok(p) => p, Err(_) => break },
            _ = supervisor::cancelled(&mut cancel) => break,
        };
        let c = ctx.clone();
        set.spawn(async move {
            let r = probe_chunk(c, None, chunk).await;
            drop(permit);
            r
        });
    }
    ctx.stage(Stage::Probe, |s| s.total_known = true);
    let mut redirects = Vec::new();
    while let Some(r) = set.join_next().await {
        redirects.extend(r.unwrap_or_default());
    }
    if work {
        finish_stage(&ctx, Stage::Probe);
    }
    redirects.sort();
    redirects.dedup();
    redirects
}

// ---------- the run ----------

/// One pass over the stages with the work in `plan`.
async fn pipeline(ctx: &Arc<Ctx>, plan: Plan) {
    let probe_on = ctx.profile.probe.enabled;
    let (rtx, rrx) = unbounded_channel();
    let (ptx, prx) = unbounded_channel();
    for h in plan.resolve_hosts {
        let _ = rtx.send(h);
    }
    if probe_on {
        for h in plan.probe_hosts {
            let _ = ptx.send(h);
        }
    }
    *lock(&ctx.resolve_tx) = Some(rtx.downgrade());
    *lock(&ctx.probe_tx) = Some(ptx.downgrade());
    let e = tokio::spawn(enumerate(ctx.clone(), plan.roots, plan.send_roots, rtx));
    let r = tokio::spawn(resolve(ctx.clone(), rrx, probe_on.then_some(ptx), plan.resolve_chunks));
    let p = probe_on.then(|| tokio::spawn(probe(ctx.clone(), prx, plan.probe_chunks)));
    let _ = e.await;
    let _ = r.await;
    let redirects = match p {
        Some(p) => p.await.unwrap_or_default(),
        None => Vec::new(),
    };
    // Redirect targets in scope and new to this run go through resolve and probe once more,
    // with every check (§11.2). Their own redirects are recorded, not followed again.
    let fresh: Vec<String> = redirects.into_iter().filter(|h| !lock(&ctx.seen).contains(h)).collect();
    if fresh.is_empty() {
        return;
    }
    // Recorded even when the run was just paused or stopped: a Resume finds them as hosts that
    // were found and never resolved, and the run does not end as finished with them lost.
    let saved = ctx.write("redirect targets", |c, fx| {
        for h in &fresh {
            let pending = ctx.matcher.decide_host(h).verdict == Verdict::Pending;
            RunDb::upsert_subdomain(c, ctx.run_id, h, &ctx.root_of(h), &["redirect".to_string()], pending)?;
            if pending {
                let host = h.clone();
                fx.after(move || {
                    lock(&ctx.pending).insert(host);
                });
            }
        }
        Ok(())
    });
    if saved.is_err() {
        ctx.say(
            "reconio",
            Level::Error,
            format!("{} redirect target{} not followed: they could not be saved.", fmt_n(fresh.len() as u64), if fresh.len() == 1 { " was" } else { "s were" }),
        );
        ctx.incomplete.store(true, Ordering::Relaxed);
        return;
    }
    if ctx.cancelled() {
        return;
    }
    ctx.say(
        "reconio",
        Level::Info,
        format!("{} redirect target{} in scope: resolving and probing them", fmt_n(fresh.len() as u64), if fresh.len() == 1 { " is" } else { "s are" }),
    );
    let (rtx, rrx) = unbounded_channel();
    let (ptx, prx) = unbounded_channel();
    for h in fresh {
        lock(&ctx.seen).insert(h.clone());
        let _ = rtx.send(h);
    }
    drop(rtx);
    let n = lock(&ctx.seen).len() as u32;
    ctx.stage(Stage::Enumerate, |s| s.out_count = n);
    let r = tokio::spawn(resolve(ctx.clone(), rrx, Some(ptx), Vec::new()));
    let p = tokio::spawn(probe(ctx.clone(), prx, Vec::new()));
    let _ = r.await;
    let _ = p.await;
}

/// Records the hosts a plan left out because the scope no longer allows them, as scope drops.
fn note_rejected(ctx: &Ctx, plan: &Plan) {
    for stage in [Stage::Resolve, Stage::Probe] {
        let rejects: Vec<admit::Rejected> = plan.rejected.iter().filter(|(s, _)| *s == stage).map(|(_, r)| r.clone()).collect();
        let label = format!("{} (resumed run)", stage_label(stage));
        ctx.ok("the scope drops of the plan", record_rejects(ctx, stage, &rejects, &label));
    }
}

/// Whether anything of the run is left to do: for a Pause that arrives when the work is done.
/// When that cannot be read, work is left (Paused is the cautious answer: Resume checks again).
fn work_left(ctx: &Ctx) -> bool {
    if ctx.incomplete.load(Ordering::Relaxed) {
        return true;
    }
    let g = lock(&ctx.db);
    match resume::build(&g, ctx.run_id, &ctx.roots, ctx.profile.probe.enabled, false, &ctx.matcher) {
        Ok((plan, _)) => !plan.is_empty(),
        Err(_) => true,
    }
}

/// Waits for chunks retried during the pass (RUN-09).
async fn join_extra(ctx: &Ctx) {
    loop {
        let hs: Vec<JoinHandle<()>> = std::mem::take(&mut *lock(&ctx.extra));
        if hs.is_empty() {
            return;
        }
        for h in hs {
            let _ = h.await;
        }
    }
}

/// Runs the pipeline to the end, or until Pause or Stop. Returns the final state. `plan` is a
/// fresh run's roots, or what is left of a resumed one.
pub async fn run(ctx: Arc<Ctx>, plan: Plan) -> RunState {
    provider_config::clean(&ctx.folder);
    let resumed = !plan.send_roots;
    {
        let g = lock(&ctx.db);
        let v = ctx.view();
        for s in &v.stages {
            let args = match s.stage {
                Stage::Enumerate => subfinder::display_args(&ctx.profile),
                Stage::Resolve => dnsx::display_args(&ctx.profile),
                Stage::Probe if ctx.profile.probe.enabled => httpx::display_args(&ctx.profile),
                _ => Vec::new(),
            };
            if !resumed {
                let json = serde_json::to_string(&args).map_err(|e| AppError::new(ErrorCode::Invalid, e.to_string()));
                ctx.ok("the stage", json.and_then(|j| g.init_stage(ctx.run_id, s, &ctx.tools.version(s.tool), &j)));
            }
        }
        ctx.ok("the run state", g.set_run_state(ctx.run_id, RunState::Running, None));
    }
    ctx.update(|v| {
        v.state = RunState::Running;
        v.ended_at = None;
        v.queue_position = None;
    });
    if resumed {
        let left = plan.chunk_count();
        let hosts = plan.resolve_hosts.len() + plan.probe_hosts.len();
        ctx.say(
            "reconio",
            Level::Info,
            format!(
                "Run {} resumed: {} unfinished chunk{}{}. It does not start over.",
                ctx.run_id,
                fmt_n(left as u64),
                if left == 1 { "" } else { "s" },
                if hosts > 0 { format!(" and {} hosts not yet sent to their next stage", fmt_n(hosts as u64)) } else { String::new() }
            ),
        );
    } else {
        ctx.say(
            "reconio",
            Level::Info,
            format!("Run {} started with the {} profile. Root domains: {}", ctx.run_id, ctx.profile.name.label(), ctx.roots.join(", ")),
        );
    }
    if let Some(caps) = ctx.profile.caps() {
        ctx.say("reconio", Level::Info, format!("Program caps applied: {}", caps.line));
    }
    note_rejected(&ctx, &plan);

    // Log lines reach the UI every 50 ms (NFR-P4); the run state every 500 ms when it changed.
    let (stop_tx, mut stop_rx) = watch::channel(false);
    let ticker = {
        let c = ctx.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(supervisor::BATCH_INTERVAL);
            let mut n = 0u32;
            loop {
                tokio::select! {
                    _ = tick.tick() => {}
                    _ = supervisor::cancelled(&mut stop_rx) => break,
                }
                c.flush_log();
                n += 1;
                if n.is_multiple_of(10) && c.dirty.swap(false, Ordering::Relaxed) {
                    c.publish();
                }
            }
        })
    };
    ctx.publish();

    pipeline(&ctx, plan).await;
    join_extra(&ctx).await;
    // Final passes: work that a retried chunk produced after its next stage had closed.
    for _ in 0..FINAL_PASSES {
        if ctx.cancelled() {
            break;
        }
        let next = {
            let g = lock(&ctx.db);
            resume::build(&g, ctx.run_id, &ctx.roots, ctx.profile.probe.enabled, false, &ctx.matcher).map(|(p, _)| p)
        };
        match next {
            Ok(p) => {
                note_rejected(&ctx, &p);
                if p.is_empty() {
                    break;
                }
                pipeline(&ctx, Plan { send_roots: false, ..p }).await;
                join_extra(&ctx).await;
            }
            Err(e) => {
                // The plan could not be read: say so, and do not call the run finished.
                ctx.ok("the plan for the final passes", Err::<(), _>(e));
                break;
            }
        }
    }
    *lock(&ctx.resolve_tx) = None;
    *lock(&ctx.probe_tx) = None;

    let state = final_state(ctx.cancelled(), ctx.intent(), || work_left(&ctx));
    let now = db::now();
    ctx.update(|v| {
        v.state = state;
        v.ended_at = (state != RunState::Paused).then_some(now);
        for s in v.stages.iter_mut() {
            if matches!(s.state, StageState::Pending | StageState::Running) {
                s.state = match state {
                    RunState::Paused if s.state == StageState::Running => StageState::Paused,
                    RunState::Paused => StageState::Pending,
                    RunState::Stopped => StageState::Skipped,
                    _ => StageState::Done,
                };
            }
        }
    });
    let v = ctx.view();
    let msg = match state {
        RunState::Paused => format!("Run {} paused. {} results are kept. Resume runs only the unfinished chunks.", ctx.run_id, fmt_n(v.kept() as u64)),
        RunState::Stopped => format!("Run {} stopped. {} results are kept.", ctx.run_id, fmt_n(v.kept() as u64)),
        _ => format!(
            "Run {} completed in {}: {} found, {} resolved, {} live, {} dropped by scope",
            ctx.run_id,
            fmt_dur(now - v.started_at.unwrap_or(now)),
            fmt_n(v.stage(Stage::Enumerate).out_count as u64),
            fmt_n(v.stage(Stage::Resolve).out_count as u64),
            fmt_n(v.stage(Stage::Probe).out_count as u64),
            fmt_n(v.dropped() as u64)
        ),
    };
    let unsaved = ctx.incomplete.load(Ordering::Relaxed);
    let msg = if unsaved && state == RunState::Completed { format!("{msg}. Some results or states could not be saved: see the errors above.") } else { msg };
    ctx.say("reconio", if state == RunState::Completed && !unsaved { Level::Ok } else { Level::Warn }, msg);
    let saved = lock(&ctx.db).set_run_state(ctx.run_id, state, None);
    ctx.ok("the final run state", saved);
    let _ = stop_tx.send(true);
    let _ = ticker.await;
    ctx.flush_log();
    ctx.publish();
    provider_config::clean(&ctx.folder);
    state
}
