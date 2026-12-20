//! The state one run shares between its stage tasks: the context, its view and log, how the
//! user asks for a pause or stop, and the one place results are written (§11).

use super::chunk::DropTally;
use super::enumerate::enumerate_root;
use super::probe::probe_chunk;
use super::resolve::resolve_chunk;
use crate::db;
use crate::error::{AppError, AppResult, ErrorCode};
use crate::pipeline::log::{Level, RunLog};
use crate::pipeline::resume::Loaded;
use crate::pipeline::store::RunDb;
use crate::pipeline::thirdparty::TpConfig;
use crate::pipeline::wildcard::Wildcards;
use crate::pipeline::{Events, Profile, RunState, RunView, Stage, StageState, StageView};
use crate::scope::{Decision, Matcher, Reason};
use crate::tools::Tool;
use rusqlite::{Connection, Transaction, TransactionBehavior};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::mpsc::{UnboundedSender, WeakUnboundedSender, unbounded_channel};
use tokio::sync::{OnceCell, watch};
use tokio::task::JoinHandle;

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
    pub(super) keys: Vec<(String, String)>,
    pub(super) db: Mutex<RunDb>,
    pub(super) view: Mutex<RunView>,
    pub(super) events: Arc<dyn Events>,
    pub(super) cancel: watch::Receiver<bool>,
    /// What the user asked for last, set with the cancel signal (RUN-05, RUN-06). Stop wins over
    /// Pause, and a Pause that comes after a Stop is refused, so the final state follows the
    /// last request and never a stale one.
    pub(super) intent: AtomicU8,
    /// Something could not be recorded (a chunk state, a redirect target): a run that is paused
    /// or stopped then has work left, even if the plan from the database looks empty.
    pub(super) incomplete: AtomicBool,
    /// Hosts sent to resolve in this run (check 2 passed): the Found count.
    pub(super) seen: Mutex<HashSet<String>>,
    /// Hosts waiting for their IPs to decide them (SCOPE-10).
    pub(super) pending: Mutex<HashSet<String>>,
    pub(super) resolved: Mutex<HashSet<String>>,
    pub(super) wild_hosts: Mutex<HashSet<String>>,
    pub(super) probed: Mutex<HashSet<String>>,
    pub(super) live: Mutex<HashSet<String>>,
    pub(super) dropped: Mutex<HashSet<(Stage, String)>>,
    pub(super) wild: Mutex<Wildcards>,
    /// Wildcard detection runs once; every resolve chunk waits for the one in flight (§11.2).
    pub(super) wild_once: OnceCell<()>,
    /// Errors already shown for the periodic saves, so a broken disk is one line, not one per tick.
    pub(super) reported: Mutex<HashSet<String>>,
    pub(super) seq: [AtomicU32; 4],
    pub(super) dirty: AtomicBool,
    /// The stage queues, while they are open, for chunks retried during the run.
    pub(super) resolve_tx: Mutex<Option<WeakUnboundedSender<String>>>,
    pub(super) probe_tx: Mutex<Option<WeakUnboundedSender<String>>>,
    /// Chunks retried while the run goes on (RUN-09).
    pub(super) extra: Mutex<Vec<JoinHandle<()>>>,
    /// Third-party policy and remembered decisions, read when the run starts (SCOPE-11).
    pub(super) tp: Mutex<Option<TpConfig>>,
}

pub(super) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// What the user last asked of a running run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Intent {
    None = 0,
    Pause = 1,
    Stop = 2,
}

/// The state a run ends in. It follows the last thing the user asked for: Stop ends as Stopped
/// even if a Pause came first. A Pause that arrives when nothing is left to do does not leave a
/// finished run waiting for a Resume that has nothing to run: it is Completed. `work_left` is
/// only read for a Pause.
pub fn final_state(cancelled: bool, intent: Intent, work_left: impl FnOnce() -> bool) -> RunState {
    if !cancelled {
        return RunState::Completed;
    }
    match intent {
        Intent::Pause if work_left() => RunState::Paused,
        Intent::Pause => RunState::Completed,
        Intent::Stop | Intent::None => RunState::Stopped,
    }
}

/// Memory effects of a batch of results. They are queued while the batch is written and run only
/// after it is committed (NFR-R1): a batch that fails to save leaves the sets, the counters and
/// the stage queues as they were, so nothing downstream acts on a result that is not stored.
pub struct Staged<'a> {
    after: Vec<Box<dyn FnOnce() + 'a>>,
    dropped: HashSet<(Stage, String)>,
}

impl<'a> Staged<'a> {
    pub(super) fn new() -> Self {
        Staged { after: Vec::new(), dropped: HashSet::new() }
    }
    /// Runs `f` once the batch has been committed.
    pub fn after(&mut self, f: impl FnOnce() + 'a) {
        self.after.push(Box::new(f));
    }
}

pub fn reason_str(r: Reason) -> &'static str {
    match r {
        Reason::OutRule => "out_rule",
        Reason::IpOutRule => "ip_out_rule",
        Reason::PrivateAddress => "private_address",
        Reason::DnsMismatch => "dns_mismatch",
        _ => "no_in_scope_match",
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

pub(super) fn fmt_dur(secs: i64) -> String {
    let secs = secs.max(0);
    if secs >= 3600 {
        format!("{}h {:02}m", secs / 3600, (secs % 3600) / 60)
    } else if secs >= 60 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

pub(super) fn stage_label(stage: Stage) -> &'static str {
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
        let mut stages: Vec<_> = Stage::ALL.iter().map(|s| StageView::new(*s)).collect();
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
            intent: AtomicU8::new(Intent::None as u8),
            incomplete: AtomicBool::new(false),
            seen: Default::default(),
            pending: Default::default(),
            resolved: Default::default(),
            wild_hosts: Default::default(),
            probed: Default::default(),
            live: Default::default(),
            dropped: Default::default(),
            wild: Default::default(),
            wild_once: OnceCell::new(),
            reported: Default::default(),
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

    /// Marks the coming cancel as a pause (RUN-06). False if the run is already being stopped:
    /// a stop is not turned back into a pause.
    pub fn request_pause(&self) -> bool {
        match self.intent.compare_exchange(Intent::None as u8, Intent::Pause as u8, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => true,
            Err(now) => now == Intent::Pause as u8,
        }
    }

    /// Marks the coming cancel as a stop (RUN-05). It replaces a pause that was asked for before.
    pub fn request_stop(&self) {
        self.intent.store(Intent::Stop as u8, Ordering::Release);
    }

    pub fn pause_requested(&self) -> bool {
        self.intent() == Intent::Pause
    }

    pub fn intent(&self) -> Intent {
        match self.intent.load(Ordering::Acquire) {
            1 => Intent::Pause,
            2 => Intent::Stop,
            _ => Intent::None,
        }
    }

    /// Logs a result that could not be saved and remembers that the run is incomplete. Returns the
    /// value when there was one.
    pub(super) fn ok<T>(&self, what: &str, r: AppResult<T>) -> Option<T> {
        match r {
            Ok(v) => Some(v),
            Err(e) => {
                self.say("reconio", Level::Error, format!("Could not save {what}: {}", e.message));
                self.incomplete.store(true, Ordering::Relaxed);
                None
            }
        }
    }

    /// Like `ok` for saves that repeat on a timer: the same error is shown once.
    pub(super) fn ok_once<T>(&self, what: &str, r: AppResult<T>) -> Option<T> {
        match r {
            Ok(v) => Some(v),
            Err(e) => {
                if lock(&self.reported).insert(format!("{what}: {}", e.message)) {
                    self.say("reconio", Level::Error, format!("Could not save {what}: {}", e.message));
                }
                None
            }
        }
    }

    pub fn view(&self) -> RunView {
        lock(&self.view).clone()
    }

    pub fn update(&self, f: impl FnOnce(&mut RunView)) {
        f(&mut lock(&self.view));
        self.dirty.store(true, Ordering::Relaxed);
    }

    pub(super) fn stage(&self, s: Stage, f: impl FnOnce(&mut StageView)) {
        self.update(|v| f(v.stage_mut(s)));
    }

    pub fn say(&self, tool: &str, level: Level, msg: impl Into<String>) {
        self.log.push(tool, level, msg);
    }

    /// A stderr line from a tool, at the level its own prefix gives (§9.3: warn by default).
    pub(super) fn tool_stderr(&self, tool: Tool, text: &str) {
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

    /// Records a scope drop once per stage and value. The record is part of the batch; the
    /// in-memory set, the stage counter and the tally follow when it is committed.
    pub(super) fn drop_item<'a>(
        &'a self,
        c: &Connection,
        fx: &mut Staged<'a>,
        stage: Stage,
        value: &str,
        d: &Decision,
        tally: &'a Mutex<DropTally>,
    ) -> AppResult<()> {
        let key = (stage, value.to_string());
        if lock(&self.dropped).contains(&key) || !fx.dropped.insert(key.clone()) {
            return Ok(());
        }
        RunDb::record_drop(c, self.run_id, stage, value, reason_str(d.reason), d.rule.as_ref().and_then(|r| r.id))?;
        let d = d.clone();
        fx.after(move || {
            if lock(&self.dropped).insert(key) {
                self.stage(stage, |s| s.drop_count += 1);
                lock(tally).add(&d);
            }
        });
        Ok(())
    }

    /// One batch of results as one IMMEDIATE transaction: the write lock is taken at the start,
    /// so the batch does not fail half way on a busy database. Nothing is changed in memory
    /// unless it was committed; an error is logged and returned, and the chunk that produced the
    /// batch fails (and is retried) instead of going on with results that were not saved.
    pub(super) fn write<'a, T>(&'a self, what: &str, f: impl FnOnce(&Connection, &mut Staged<'a>) -> AppResult<T>) -> AppResult<T> {
        let fail = |e: AppError| {
            self.say("reconio", Level::Error, format!("Could not save {what}: {}", e.message));
            e
        };
        let mut fx = Staged::new();
        let out = {
            let g = lock(&self.db);
            let tx = Transaction::new_unchecked(&g.conn, TransactionBehavior::Immediate).map_err(|e| fail(e.into()))?;
            let v = f(&tx, &mut fx).map_err(fail)?;
            tx.commit().map_err(|e| fail(e.into()))?;
            v
        };
        for effect in fx.after {
            effect();
        }
        Ok(out)
    }

    /// The current view, with counts from the database, saved and sent to the UI.
    pub fn publish(&self) {
        let (classes, lists, held) = {
            let g = lock(&self.db);
            (g.classes(self.run_id), g.chunk_lists(self.run_id), g.held_count(self.run_id))
        };
        let classes = self.ok_once("the result counts", classes).unwrap_or_default();
        let lists = self.ok_once("the chunk lists", lists).unwrap_or_default();
        let held = self.ok_once("the held count", held).unwrap_or(0);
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
                self.ok_once("the stage counters", g.save_stage(self.run_id, s));
            }
        }
        self.events.state(&v);
    }

    pub(super) fn flush_log(&self) {
        let lines = self.log.take();
        if !lines.is_empty() {
            self.events.log(&self.engagement_id, self.run_id, &lines);
        }
    }

    /// Writes the run's state, as the manager decides it (queued, running, stopped while queued).
    pub fn save_state(&self, state: RunState) {
        let r = lock(&self.db).set_run_state(self.run_id, state, None);
        self.ok("the run state", r);
    }

    pub fn mark_started(&self) {
        let r = lock(&self.db).set_run_started(self.run_id);
        self.ok("the start time", r);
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
