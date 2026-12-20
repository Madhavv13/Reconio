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
use super::log::{Level, RunLog};
use super::provider_config::{self, TempConfig};
use super::resume::{self, Loaded, Plan};
use super::store::{HttpRow, RunDb};
use super::thirdparty::{self, TpConfig};
use super::wildcard::{self, Wildcards};
use super::{Events, Profile, RunState, RunView, Stage, StageState};
use crate::db;
use crate::error::{AppError, AppResult, ErrorCode};
use crate::scope::{Decision, Matcher, Reason, Verdict};
use crate::supervisor::{self, JobEnd, Stream, ToolLine};
use crate::tools::Tool;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, WeakUnboundedSender, unbounded_channel};
use tokio::sync::{Semaphore, watch};
use tokio::task::{JoinHandle, JoinSet};

pub const ATTEMPTS: u32 = 3;
/// Passes after the main one that pick up retried chunks and the hosts they produce.
const FINAL_PASSES: usize = 4;

/// The tool binaries a run uses, with their verified versions.
#[derive(Debug, Clone)]
pub struct ToolSet {
    pub paths: HashMap<Tool, PathBuf>,
    pub versions: HashMap<Tool, String>,
}

impl ToolSet {
    pub fn path(&self, t: Tool) -> PathBuf {
        self.paths.get(&t).cloned().unwrap_or_else(|| crate::tools::resolve_path(t))
    }
    pub fn version(&self, t: Tool) -> String {
        self.versions.get(&t).cloned().unwrap_or_default()
    }
}

/// Everything one run shares between its stage tasks.
pub struct Ctx {
    pub engagement_id: String,
    pub folder: PathBuf,
    pub run_id: i64,
    pub profile: Profile,
    pub tools: ToolSet,
    pub matcher: Matcher,
    pub roots: Vec<String>,
    pub log: RunLog,
    keys: Vec<(String, String)>,
    db: Mutex<RunDb>,
    view: Mutex<RunView>,
    events: Arc<dyn Events>,
    cancel: watch::Receiver<bool>,
    /// Set with the cancel signal when the user pauses rather than stops.
    pause: AtomicBool,
    /// Hosts sent to resolve in this run (check 2 passed): the Found count.
    seen: Mutex<HashSet<String>>,
    /// Hosts waiting for their IPs to decide them (SCOPE-10).
    pending: Mutex<HashSet<String>>,
    resolved: Mutex<HashSet<String>>,
    wild_hosts: Mutex<HashSet<String>>,
    probed: Mutex<HashSet<String>>,
    live: Mutex<HashSet<String>>,
    dropped: Mutex<HashSet<(Stage, String)>>,
    wild: Mutex<Wildcards>,
    wild_done: AtomicBool,
    seq: [AtomicU32; 4],
    dirty: AtomicBool,
    /// The stage queues, while they are open, for chunks retried during the run.
    resolve_tx: Mutex<Option<WeakUnboundedSender<String>>>,
    probe_tx: Mutex<Option<WeakUnboundedSender<String>>>,
    /// Chunks retried while the run goes on (RUN-09).
    extra: Mutex<Vec<JoinHandle<()>>>,
    /// Third-party policy and remembered decisions, read when the run starts (SCOPE-11).
    tp: Mutex<Option<TpConfig>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

pub fn reason_str(r: Reason) -> &'static str {
    match r {
        Reason::OutRule => "out_rule",
        Reason::IpOutRule => "ip_out_rule",
        Reason::PrivateAddress => "private_address",
        _ => "no_in_scope_match",
    }
}

/// Drop counts per deciding rule, for one summary log line per chunk.
#[derive(Default)]
struct DropTally(BTreeMap<String, u32>);

impl DropTally {
    fn add(&mut self, d: &Decision) {
        let label = match (&d.rule, d.reason) {
            (Some(r), _) => r.pattern.clone(),
            (None, Reason::PrivateAddress) => "private or local address".into(),
            (None, _) => "no in-scope rule".into(),
        };
        *self.0.entry(label).or_default() += 1;
    }
    fn summary(&self, check: u8, what: &str) -> Option<String> {
        let n: u32 = self.0.values().sum();
        (n > 0).then(|| {
            let rules = self.0.keys().take(4).cloned().collect::<Vec<_>>().join(", ");
            format!("Check {check} dropped {} {what}{}: {rules}", fmt_n(n as u64), if n == 1 { "" } else { "s" })
        })
    }
}

pub fn fmt_n(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn fmt_dur(secs: i64) -> String {
    let secs = secs.max(0);
    if secs >= 3600 {
        format!("{}h {:02}m", secs / 3600, (secs % 3600) / 60)
    } else if secs >= 60 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

fn stage_label(stage: Stage) -> &'static str {
    match stage {
        Stage::Enumerate => "Enumerate",
        Stage::Bruteforce => "Bruteforce",
        Stage::Resolve => "Resolve",
        Stage::Probe => "Probe",
    }
}

impl Ctx {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        engagement_id: String,
        folder: PathBuf,
        run_id: i64,
        profile: Profile,
        tools: ToolSet,
        matcher: Matcher,
        roots: Vec<String>,
        keys: Vec<(String, String)>,
        db: RunDb,
        events: Arc<dyn Events>,
        cancel: watch::Receiver<bool>,
    ) -> Ctx {
        let log = RunLog::open(&folder, run_id);
        log.hide_keys(&keys);
        let mut stages: Vec<_> = Stage::ALL.iter().map(|s| super::StageView::new(*s)).collect();
        stages[Stage::Bruteforce as usize].state = StageState::Skipped;
        if !profile.probe.enabled {
            stages[Stage::Probe as usize].state = StageState::Skipped;
        }
        let view = RunView {
            engagement_id: engagement_id.clone(),
            run_id,
            state: RunState::Running,
            profile: profile.name,
            roots: roots.clone(),
            started_at: Some(db::now()),
            ended_at: None,
            error: None,
            stages,
            wildcard: 0,
            classes: Default::default(),
            queue_position: None,
            held: 0,
            failed_chunks: Vec::new(),
            pending_chunks: Vec::new(),
            caps: profile.caps(),
        };
        Ctx {
            engagement_id,
            folder,
            run_id,
            profile,
            tools,
            matcher,
            roots,
            log,
            keys,
            db: Mutex::new(db),
            view: Mutex::new(view),
            events,
            cancel,
            pause: AtomicBool::new(false),
            seen: Default::default(),
            pending: Default::default(),
            resolved: Default::default(),
            wild_hosts: Default::default(),
            probed: Default::default(),
            live: Default::default(),
            dropped: Default::default(),
            wild: Default::default(),
            wild_done: AtomicBool::new(false),
            seq: Default::default(),
            dirty: AtomicBool::new(true),
            resolve_tx: Mutex::new(None),
            probe_tx: Mutex::new(None),
            extra: Mutex::new(Vec::new()),
            tp: Mutex::new(None),
        }
    }

    pub fn set_third_party(&self, cfg: TpConfig) {
        *lock(&self.tp) = Some(cfg);
    }

    /// SCOPE-11: hosts the user chose to probe while the run goes on. They join the probe queue
    /// if it is open; otherwise the final pass probes them.
    pub fn release(&self, hosts: Vec<String>) {
        let tx = if self.profile.probe.enabled { upgrade(&self.probe_tx) } else { None };
        for h in hosts {
            if let Some(tx) = &tx
                && lock(&self.probed).insert(h.clone())
            {
                let _ = tx.send(h);
            }
        }
        self.dirty.store(true, Ordering::Relaxed);
    }

    /// Continues a run: what it found, dropped and counted so far (RUN-06, RUN-07).
    pub fn load(&self, l: Loaded, started_at: Option<i64>) {
        *lock(&self.seen) = l.seen;
        *lock(&self.pending) = l.pending;
        *lock(&self.resolved) = l.resolved;
        *lock(&self.wild_hosts) = l.wild_hosts;
        *lock(&self.probed) = l.probed;
        *lock(&self.live) = l.live;
        let drops: Vec<(Stage, String)> = l.dropped.iter().cloned().collect();
        *lock(&self.dropped) = l.dropped;
        for s in Stage::ALL {
            self.seq[s as usize].store(l.stages[s as usize].max_seq, Ordering::Relaxed);
        }
        let (seen, resolved, live) = (lock(&self.seen).len() as u32, lock(&self.resolved).len() as u32, lock(&self.live).len() as u32);
        self.update(|v| {
            v.started_at = started_at.or(v.started_at);
            for s in v.stages.iter_mut() {
                let c = &l.stages[s.stage as usize];
                s.in_count = c.in_count;
                s.chunks_total = c.chunks_total;
                s.chunks_done = c.chunks_done;
                s.chunks_failed = c.chunks_failed;
                s.error_count = c.chunks_failed;
                s.drop_count = drops.iter().filter(|(st, _)| *st == s.stage).count() as u32;
                s.total_known = matches!(c.state, Some(StageState::Done | StageState::Failed));
                if let Some(st) = c.state {
                    s.state = match st {
                        StageState::Running | StageState::Paused => StageState::Pending,
                        other => other,
                    };
                }
            }
            v.stage_mut(Stage::Enumerate).out_count = seen;
            v.stage_mut(Stage::Resolve).out_count = resolved;
            v.stage_mut(Stage::Probe).out_count = live;
        });
    }

    pub fn cancelled(&self) -> bool {
        *self.cancel.borrow()
    }

    /// Marks the coming cancel as a pause (RUN-06).
    pub fn request_pause(&self) {
        self.pause.store(true, Ordering::Relaxed);
    }

    pub fn pause_requested(&self) -> bool {
        self.pause.load(Ordering::Relaxed)
    }

    pub fn view(&self) -> RunView {
        lock(&self.view).clone()
    }

    pub fn update(&self, f: impl FnOnce(&mut RunView)) {
        f(&mut lock(&self.view));
        self.dirty.store(true, Ordering::Relaxed);
    }

    fn stage(&self, s: Stage, f: impl FnOnce(&mut super::StageView)) {
        self.update(|v| f(v.stage_mut(s)));
    }

    pub fn say(&self, tool: &str, level: Level, msg: impl Into<String>) {
        self.log.push(tool, level, msg);
    }

    /// A stderr line from a tool, at the level its own prefix gives (§9.3: warn by default).
    fn tool_stderr(&self, tool: Tool, text: &str) {
        let t = text.trim();
        if t.is_empty() {
            return;
        }
        let (level, msg) = match t.get(..5) {
            Some("[INF]") => (Level::Info, t[5..].trim()),
            Some("[ERR]") | Some("[FTL]") => (Level::Error, t[5..].trim()),
            Some("[WRN]") => (Level::Warn, t[5..].trim()),
            _ => (Level::Warn, t),
        };
        self.say(tool.name(), level, msg);
    }

    /// The root domain a host belongs to: the longest root it is under.
    pub fn root_of(&self, host: &str) -> String {
        self.roots
            .iter()
            .filter(|r| host == r.as_str() || host.ends_with(&format!(".{r}")))
            .max_by_key(|r| r.len())
            .cloned()
            .unwrap_or_else(|| host.to_string())
    }

    /// Records a scope drop once per stage and value. Returns false if it was already recorded.
    fn drop_item(&self, c: &rusqlite::Connection, stage: Stage, value: &str, d: &Decision) -> bool {
        if !lock(&self.dropped).insert((stage, value.to_string())) {
            return false;
        }
        if let Err(e) = RunDb::record_drop(c, self.run_id, stage, value, reason_str(d.reason), d.rule.as_ref().and_then(|r| r.id)) {
            self.say("reconio", Level::Error, format!("Could not record a scope drop: {e}"));
        }
        self.stage(stage, |s| s.drop_count += 1);
        true
    }

    fn write<T>(&self, what: &str, f: impl FnOnce(&rusqlite::Connection) -> rusqlite::Result<T>) -> Option<T> {
        let g = lock(&self.db);
        let tx = match g.conn.unchecked_transaction() {
            Ok(t) => t,
            Err(e) => {
                self.say("reconio", Level::Error, format!("Could not save {what}: {e}"));
                return None;
            }
        };
        match f(&tx).and_then(|v| tx.commit().map(|_| v)) {
            Ok(v) => Some(v),
            Err(e) => {
                self.say("reconio", Level::Error, format!("Could not save {what}: {e}"));
                None
            }
        }
    }

    /// The current view, with counts from the database, saved and sent to the UI.
    pub fn publish(&self) {
        let (classes, lists, held) = {
            let g = lock(&self.db);
            (g.classes(self.run_id).unwrap_or_default(), g.chunk_lists(self.run_id).unwrap_or_default(), g.held_count(self.run_id).unwrap_or(0))
        };
        let wildcard = lock(&self.wild_hosts).len() as u32;
        let v = {
            let mut v = lock(&self.view);
            v.classes = classes;
            v.wildcard = wildcard;
            v.held = held;
            (v.failed_chunks, v.pending_chunks) = lists;
            v.clone()
        };
        {
            let g = lock(&self.db);
            for s in &v.stages {
                let _ = g.save_stage(self.run_id, s);
            }
        }
        self.events.state(&v);
    }

    fn flush_log(&self) {
        let lines = self.log.take();
        if !lines.is_empty() {
            self.events.log(&self.engagement_id, self.run_id, &lines);
        }
    }

    /// Writes the run's state, as the manager decides it (queued, running, stopped while queued).
    pub fn save_state(&self, state: RunState) {
        let _ = lock(&self.db).set_run_state(self.run_id, state, None);
    }

    pub fn mark_started(&self) {
        let _ = lock(&self.db).set_run_started(self.run_id);
        self.update(|v| v.started_at = Some(db::now()));
    }

    // ---------- Retry and Skip (RUN-09) ----------

    /// Runs a failed chunk again while the run goes on. Its output joins the stages that are
    /// still open; anything that reaches a stage already finished is picked up by the final pass.
    pub fn retry_chunk(self: &Arc<Self>, stage: Stage, seq: u32) -> AppResult<()> {
        let (state, inputs) =
            lock(&self.db).chunk_by_seq(self.run_id, stage, seq)?.ok_or_else(|| AppError::new(ErrorCode::NotFound, "That chunk does not exist."))?;
        if state != "failed" {
            return Err(AppError::new(ErrorCode::Invalid, "Only a failed chunk can be retried."));
        }
        self.say("reconio", Level::Info, format!("{} chunk {seq} retried by the user", stage_label(stage)));
        let c = self.clone();
        let h = tokio::spawn(async move {
            match stage {
                Stage::Enumerate => {
                    let tx = upgrade(&c.resolve_tx).unwrap_or_else(|| unbounded_channel().0);
                    if let Some(root) = inputs.into_iter().next() {
                        enumerate_root(c, Some(seq), root, tx).await;
                    }
                }
                Stage::Resolve => {
                    let tp = if c.profile.probe.enabled { upgrade(&c.probe_tx) } else { None };
                    resolve_chunk(c, Some(seq), inputs, tp).await;
                }
                Stage::Probe => {
                    probe_chunk(c, Some(seq), inputs).await;
                }
                Stage::Bruteforce => {}
            }
        });
        lock(&self.extra).push(h);
        Ok(())
    }

    /// Leaves a failed chunk out for good. Its hosts are not run in this run.
    pub fn skip_chunk(&self, stage: Stage, seq: u32) -> AppResult<()> {
        if !lock(&self.db).set_chunk_state_by_seq(self.run_id, stage, seq, "failed", "skipped")? {
            return Err(AppError::new(ErrorCode::Invalid, "Only a failed chunk can be skipped."));
        }
        self.stage(stage, |s| {
            s.chunks_failed = s.chunks_failed.saturating_sub(1);
            s.error_count = s.error_count.saturating_sub(1);
        });
        self.say("reconio", Level::Warn, format!("{} chunk {seq} skipped by the user", stage_label(stage)));
        Ok(())
    }
}

fn upgrade(slot: &Mutex<Option<WeakUnboundedSender<String>>>) -> Option<UnboundedSender<String>> {
    lock(slot).as_ref().and_then(|w| w.upgrade())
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

/// Runs one chunk with retries. `seq` reuses an existing chunk (Resume, Retry); None makes a new
/// one. `make` builds the arguments, any temporary files and a fresh output handler per attempt.
async fn exec_chunk(
    ctx: &Arc<Ctx>,
    stage: Stage,
    seq: Option<u32>,
    inputs: &[String],
    stats: &Arc<Mutex<ParseStats>>,
    mut make: impl FnMut() -> std::io::Result<(Vec<String>, Option<TempConfig>, Handler)>,
) -> (ChunkEnd, u32) {
    let tool = stage.tool();
    let prior = seq.and_then(|s| lock(&ctx.db).chunk_by_seq(ctx.run_id, stage, s).ok().flatten()).map(|(st, _)| st);
    let seq = seq.unwrap_or_else(|| ctx.seq[stage as usize].fetch_add(1, Ordering::Relaxed) + 1);
    let id = lock(&ctx.db).insert_chunk(ctx.run_id, stage, seq, inputs).unwrap_or(0);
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
    let mut last_error = String::new();
    for attempt in 1..=ATTEMPTS {
        let _ = lock(&ctx.db).chunk_state(id, "running", attempt, None);
        let end = match make() {
            Ok((args, temp, handler)) => {
                let r = supervisor::run_job(&ctx.tools.path(tool), &args, Some(inputs.join("\n") + "\n"), ctx.cancel.clone(), handler).await;
                drop(temp);
                r
            }
            Err(e) => Err(supervisor::SupervisorError::Spawn(e)),
        };
        match end {
            Ok(JobEnd { cancelled: true, .. }) => {
                // Pause or Stop: the chunk goes back to pending; its output so far is kept (§11.4).
                let _ = lock(&ctx.db).chunk_state(id, "pending", attempt, None);
                return (ChunkEnd::Cancelled, seq);
            }
            Ok(JobEnd { code: Some(0), .. }) => {
                let st = lock(stats).clone();
                let g = lock(&ctx.db);
                let _ = g.chunk_state(id, "done", attempt, None);
                let _ = g.chunk_stats(id, st.failures, &st.unknown.iter().cloned().collect::<Vec<_>>());
                drop(g);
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
                    let _ = lock(&ctx.db).chunk_state(id, "pending", attempt, None);
                    return (ChunkEnd::Cancelled, seq);
                }
            }
        }
    }
    let _ = lock(&ctx.db).chunk_state(id, "failed", ATTEMPTS, Some(&last_error));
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

/// Check 2 for hosts from enumeration (§11.3). Passing hosts are stored and queued for resolve.
fn accept_found(ctx: &Ctx, root: &str, found: Vec<subfinder::Found>, to_resolve: &UnboundedSender<String>, tally: &Mutex<DropTally>) {
    if found.is_empty() {
        return;
    }
    ctx.write("subdomains", |c| {
        for f in found {
            if f.host != root && !f.host.ends_with(&format!(".{root}")) {
                continue;
            }
            let d = ctx.matcher.decide_host(&f.host);
            match d.verdict {
                Verdict::Out => {
                    if ctx.drop_item(c, Stage::Enumerate, &f.host, &d) {
                        lock(tally).add(&d);
                    }
                }
                Verdict::In | Verdict::Pending => {
                    let pending = d.verdict == Verdict::Pending;
                    RunDb::upsert_subdomain(c, ctx.run_id, &f.host, root, &f.sources, pending)?;
                    if pending {
                        lock(&ctx.pending).insert(f.host.clone());
                    }
                    if lock(&ctx.seen).insert(f.host.clone()) {
                        let _ = to_resolve.send(f.host);
                    }
                }
            }
        }
        Ok(())
    });
    let n = lock(&ctx.seen).len() as u32;
    ctx.stage(Stage::Enumerate, |s| s.out_count = n);
}

async fn enumerate_root(ctx: Arc<Ctx>, seq: Option<u32>, root: String, to_resolve: UnboundedSender<String>) {
    let started = db::now();
    let stats = Arc::new(Mutex::new(ParseStats::default()));
    let tally = Arc::new(Mutex::new(DropTally::default()));
    let before = lock(&ctx.seen).len();
    let sources = if ctx.profile.enumerate.all { "all sources" } else { "default sources" };
    ctx.say("subfinder", Level::Info, format!("Enumerating {root} with {sources}"));
    let (end, seq) = exec_chunk(&ctx, Stage::Enumerate, seq, std::slice::from_ref(&root), &stats, || {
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
            accept_found(&c, &r, found, &tx, &ta);
        });
        Ok((args, Some(temp), handler))
    })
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
        let _ = lock(&ctx.db).set_chunk_out(ctx.run_id, Stage::Enumerate, seq, found as u32);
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
            accept_found(&ctx, &r, found, &to_resolve, &tally);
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
/// session; a resumed run checks again.
async fn detect_wildcards(ctx: &Arc<Ctx>) {
    if ctx.wild_done.swap(true, Ordering::Relaxed) {
        return;
    }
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
    if let Err(e) = r {
        ctx.say("dnsx", Level::Warn, format!("Wildcard check failed ({e}). Wildcard answers are not marked in this run."));
        return;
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
}

#[derive(Default)]
struct ResolveChunk {
    answered: HashSet<String>,
    resolved: u32,
    /// Third-party hosts held for review, and those decided without asking, by provider.
    held: BTreeMap<String, u32>,
    skipped: u32,
}

/// Check 3 for dnsx answers (§11.3, §12.3): hostname plus every IP, pending hosts decided.
fn accept_answers(ctx: &Ctx, answers: Vec<dnsx::Answer>, to_probe: &Option<UnboundedSender<String>>, st: &Mutex<ResolveChunk>, tally: &Mutex<DropTally>) {
    if answers.is_empty() {
        return;
    }
    ctx.write("DNS records", |c| {
        for a in answers {
            lock(st).answered.insert(a.host.clone());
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
                if ctx.drop_item(c, Stage::Resolve, &value, &d) {
                    lock(tally).add(&d);
                }
                RunDb::delete_host(c, &a.host)?;
                lock(&ctx.pending).remove(&a.host);
                continue;
            }
            let root = ctx.root_of(&a.host);
            let wild = lock(&ctx.wild).is_wildcard(&root, &ips);
            RunDb::set_resolved(c, ctx.run_id, &a.host, &root, &a.a, &a.aaaa, &a.cname, wild)?;
            lock(&ctx.pending).remove(&a.host);
            if wild {
                lock(&ctx.wild_hosts).insert(a.host.clone());
                continue;
            }
            if lock(&ctx.resolved).insert(a.host.clone()) {
                lock(st).resolved += 1;
            }
            // SCOPE-11: a host whose CNAME chain leads to a third party is held, probed or skipped.
            let tp = lock(&ctx.tp).clone();
            if let Some(cfg) = tp {
                let flag = thirdparty::classify(&a.cname, &ctx.matcher, cfg.policy.cdn_as_third_party);
                match &flag {
                    Some(f) => {
                        let (d, how) = cfg.decide(&a.host, &f.provider);
                        RunDb::set_third_party(c, &a.host, Some(f), d, how)?;
                        match d {
                            Some(thirdparty::TpDecision::Probe) => {}
                            Some(thirdparty::TpDecision::Skip) => {
                                lock(st).skipped += 1;
                                continue;
                            }
                            None => {
                                *lock(st).held.entry(f.provider.clone()).or_default() += 1;
                                continue;
                            }
                        }
                    }
                    None if !a.cname.is_empty() => RunDb::set_third_party(c, &a.host, None, None, "")?,
                    None => {}
                }
            }
            if let Some(tx) = to_probe
                && lock(&ctx.probed).insert(a.host.clone())
            {
                let _ = tx.send(a.host);
            }
        }
        Ok(())
    });
    let n = lock(&ctx.resolved).len() as u32;
    ctx.stage(Stage::Resolve, |s| s.out_count = n);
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
    let (end, seq) = exec_chunk(&ctx, Stage::Resolve, seq, &inputs, &stats, || {
        let args = dnsx::args(&ctx.profile);
        let (c, tp, s, ss, ta) = (ctx.clone(), to_probe.clone(), st.clone(), stats.clone(), tally.clone());
        let handler: Handler = Box::new(move |batch: Vec<ToolLine>| {
            let mut answers = Vec::new();
            for l in batch {
                match l.stream {
                    Stream::Stdout => {
                        if let Some(a) = dnsx::parse(&l.text, &mut lock(&ss)) {
                            answers.push(a);
                        }
                    }
                    Stream::Stderr => c.tool_stderr(Tool::Dnsx, &l.text),
                }
            }
            accept_answers(&c, answers, &tp, &s, &ta);
        });
        Ok((args, None, handler))
    })
    .await;
    if end == ChunkEnd::Done {
        // Hosts dnsx did not answer for: pending ones are out of scope (SCOPE-10), the rest unresolved.
        let answered = std::mem::take(&mut lock(&st).answered);
        let missing: Vec<String> = inputs.iter().filter(|h| !answered.contains(*h)).cloned().collect();
        let no_match = Decision { verdict: Verdict::Out, reason: Reason::NoInScopeMatch, rule: None };
        ctx.write("unresolved hosts", |c| {
            for h in &missing {
                if lock(&ctx.pending).remove(h) {
                    if ctx.drop_item(c, Stage::Resolve, h, &no_match) {
                        lock(&tally).add(&no_match);
                    }
                    RunDb::delete_host(c, h)?;
                } else {
                    RunDb::set_unresolved(c, h)?;
                }
            }
            Ok(())
        });
        let n = lock(&st).resolved;
        let _ = lock(&ctx.db).set_chunk_out(ctx.run_id, Stage::Resolve, seq, n);
        ctx.say("dnsx", Level::Ok, format!("Resolve chunk done, {} of {} resolved", fmt_n(n as u64), fmt_n(inputs.len() as u64)));
    }
    if let Some(msg) = lock(&tally).summary(3, "host") {
        ctx.say("reconio", Level::Warn, msg);
    }
    let (held, skipped) = {
        let g = lock(&st);
        (g.held.clone(), g.skipped)
    };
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
fn accept_responses(ctx: &Ctx, rs: Vec<httpx::Response>, st: &Mutex<ProbeChunk>, tally: &Mutex<DropTally>) {
    if rs.is_empty() {
        return;
    }
    let mut lines = Vec::new();
    ctx.write("live hosts", |c| {
        for r in rs {
            if r.error.is_some() {
                lock(st).failures.entry(r.input.clone()).or_insert(r);
                continue;
            }
            // httpx resolves names itself; the address it reached must still be in scope.
            if let Some(ip) = r.ip {
                let d = ctx.matcher.decide(Some(&r.input), &[ip]);
                if d.verdict != Verdict::In {
                    if ctx.drop_item(c, Stage::Probe, &format!("{} → {ip}", r.url), &d) {
                        lock(tally).add(&d);
                    }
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
                lock(st).answered.insert(r.input.clone());
                if lock(&ctx.live).insert(r.url.clone()) {
                    lock(st).responses += 1;
                }
                let title = r.title.as_deref().map(|t| format!(" [{t}]")).unwrap_or_default();
                let server = r.web_server.as_deref().map(|s| format!(" {s}")).unwrap_or_default();
                lines.push(format!("{} {}{title}{server}", r.url, r.status.unwrap_or(0)));
            }
            if let Some(target) = r.redirect.clone()
                && target != r.input
            {
                // A redirect to an address, not a name: judged by the IP rules. It is not a host to
                // resolve, so an in-scope one is only recorded in the `location` column.
                if let Ok(ip) = target.parse::<IpAddr>() {
                    let d = ctx.matcher.decide(None, &[ip]);
                    if d.verdict != Verdict::In && ctx.drop_item(c, Stage::Probe, &format!("{target} (redirect from {})", r.url), &d) {
                        lock(tally).add(&d);
                    }
                    continue;
                }
                let d = ctx.matcher.decide_host(&target);
                if d.verdict == Verdict::Out {
                    if ctx.drop_item(c, Stage::Probe, &format!("{target} (redirect from {})", r.url), &d) {
                        lock(tally).add(&d);
                    }
                } else if !lock(&ctx.seen).contains(&target) {
                    lock(st).redirects.push(target);
                }
            }
        }
        Ok(())
    });
    for l in lines {
        ctx.say("httpx", Level::Ok, l);
    }
    let n = lock(&ctx.live).len() as u32;
    ctx.stage(Stage::Probe, |s| s.out_count = n);
}

async fn probe_chunk(ctx: Arc<Ctx>, seq: Option<u32>, inputs: Vec<String>) -> Vec<String> {
    let stats = Arc::new(Mutex::new(ParseStats::default()));
    let st = Arc::new(Mutex::new(ProbeChunk::default()));
    let tally = Arc::new(Mutex::new(DropTally::default()));
    if seq.is_none() {
        ctx.stage(Stage::Probe, |s| s.in_count += inputs.len() as u32);
    }
    ctx.say("httpx", Level::Info, format!("Probe chunk started, {} hosts, ports {}", fmt_n(inputs.len() as u64), ctx.profile.ports()));
    let (end, seq) = exec_chunk(&ctx, Stage::Probe, seq, &inputs, &stats, || {
        let args = httpx::args(&ctx.profile);
        let (c, s, ss, ta) = (ctx.clone(), st.clone(), stats.clone(), tally.clone());
        let handler: Handler = Box::new(move |batch: Vec<ToolLine>| {
            let mut rs = Vec::new();
            for l in batch {
                match l.stream {
                    Stream::Stdout => {
                        if let Some(r) = httpx::parse(&l.text, &mut lock(&ss)) {
                            rs.push(r);
                        }
                    }
                    Stream::Stderr => c.tool_stderr(Tool::Httpx, &l.text),
                }
            }
            accept_responses(&c, rs, &s, &ta);
        });
        Ok((args, None, handler))
    })
    .await;
    if end == ChunkEnd::Done {
        // A host with no response on any port: keep one row when something was there but did not
        // answer (timeout, reset, TLS). Refused ports and names httpx cannot resolve are not hosts.
        let (answered, failures) = {
            let mut g = lock(&st);
            (std::mem::take(&mut g.answered), std::mem::take(&mut g.failures))
        };
        let mut warn = Vec::new();
        ctx.write("probe errors", |c| {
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
                if RunDb::upsert_http(c, ctx.run_id, &row)? && lock(&ctx.live).insert(r.url.clone()) {
                    warn.push(format!("{} no response ({class})", r.url));
                }
            }
            Ok(())
        });
        for w in warn {
            ctx.say("httpx", Level::Warn, w);
        }
        let n = lock(&st).responses;
        let _ = lock(&ctx.db).set_chunk_out(ctx.run_id, Stage::Probe, seq, n);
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
    if fresh.is_empty() || ctx.cancelled() {
        return;
    }
    ctx.say(
        "reconio",
        Level::Info,
        format!("{} redirect target{} in scope: resolving and probing them", fmt_n(fresh.len() as u64), if fresh.len() == 1 { " is" } else { "s are" }),
    );
    let (rtx, rrx) = unbounded_channel();
    let (ptx, prx) = unbounded_channel();
    ctx.write("redirect targets", |c| {
        for h in &fresh {
            let pending = ctx.matcher.decide_host(h).verdict == Verdict::Pending;
            RunDb::upsert_subdomain(c, ctx.run_id, h, &ctx.root_of(h), &["redirect".to_string()], pending)?;
            if pending {
                lock(&ctx.pending).insert(h.clone());
            }
        }
        Ok(())
    });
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
                let _ = g.init_stage(ctx.run_id, s, &ctx.tools.version(s.tool), &serde_json::to_string(&args).unwrap_or_default());
            }
        }
        let _ = g.set_run_state(ctx.run_id, RunState::Running, None);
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
            resume::build(&g, ctx.run_id, &ctx.roots, ctx.profile.probe.enabled, false).map(|(p, _)| p)
        };
        match next {
            Ok(p) if !p.is_empty() => {
                pipeline(&ctx, Plan { send_roots: false, ..p }).await;
                join_extra(&ctx).await;
            }
            _ => break,
        }
    }
    *lock(&ctx.resolve_tx) = None;
    *lock(&ctx.probe_tx) = None;

    let paused = ctx.cancelled() && ctx.pause.load(Ordering::Relaxed);
    let state = if paused {
        RunState::Paused
    } else if ctx.cancelled() {
        RunState::Stopped
    } else {
        RunState::Completed
    };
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
    ctx.say("reconio", if state == RunState::Completed { Level::Ok } else { Level::Warn }, msg);
    let _ = lock(&ctx.db).set_run_state(ctx.run_id, state, None);
    let _ = stop_tx.send(true);
    let _ = ticker.await;
    ctx.flush_log();
    ctx.publish();
    provider_config::clean(&ctx.folder);
    state
}
