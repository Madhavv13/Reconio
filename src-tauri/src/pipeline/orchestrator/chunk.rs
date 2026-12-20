//! Running one chunk of a stage: it is written to run_chunk before it starts, what it is
//! sent is checked against the scope as it stands now, the tool runs with retries, and the chunk is
//! marked when it ends (§11.4, RUN-09).

use super::ATTEMPTS;
use super::ctx::{Ctx, fmt_n, lock, stage_label};
use crate::db;
use crate::error::AppResult;
use crate::pipeline::adapters::ParseStats;
use crate::pipeline::admit;
use crate::pipeline::log::Level;
use crate::pipeline::provider_config::TempConfig;
use crate::pipeline::{Stage, StageState};
use crate::scope::{Decision, Reason};
use crate::supervisor::{self, JobEnd, ToolLine};
use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::watch;

/// Drop counts per deciding rule, for one summary log line per chunk.
#[derive(Default)]
pub(super) struct DropTally(BTreeMap<String, u32>);

impl DropTally {
    pub(super) fn add(&mut self, d: &Decision) {
        let label = match (&d.rule, d.reason) {
            (Some(r), _) => r.pattern.clone(),
            (None, Reason::PrivateAddress) => "private or local address".into(),
            (None, Reason::DnsMismatch) => "address differs from the DNS answer".into(),
            (None, _) => "no in-scope rule".into(),
        };
        *self.0.entry(label).or_default() += 1;
    }
    pub(super) fn total(&self) -> u32 {
        self.0.values().sum()
    }
    pub(super) fn rules(&self) -> String {
        self.0.keys().take(4).cloned().collect::<Vec<_>>().join(", ")
    }
    pub(super) fn summary(&self, check: u8, what: &str) -> Option<String> {
        let n: u32 = self.0.values().sum();
        (n > 0).then(|| {
            let rules = self.0.keys().take(4).cloned().collect::<Vec<_>>().join(", ");
            format!("Check {check} dropped {} {what}{}: {rules}", fmt_n(n as u64), if n == 1 { "" } else { "s" })
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ChunkEnd {
    Done,
    Failed,
    Cancelled,
}

pub(super) type Handler = Box<dyn FnMut(Vec<ToolLine>) + Send>;

/// Waits for the next chunk: `size` inputs, or what has arrived `wait` after the first one, or
/// what is left when the queue closes (§11.4). None when the queue is closed and empty, or on Stop.
pub(super) async fn next_chunk(rx: &mut UnboundedReceiver<String>, size: usize, wait: Duration, cancel: &mut watch::Receiver<bool>) -> Option<Vec<String>> {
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
pub(super) fn admitted(ctx: &Ctx, stage: Stage, inputs: &[String]) -> AppResult<admit::Admit> {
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
pub(super) fn record_rejects(ctx: &Ctx, stage: Stage, rejects: &[admit::Rejected], what: &str) -> AppResult<()> {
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
pub(super) async fn exec_chunk(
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

pub(super) fn finish_stage(ctx: &Ctx, stage: Stage) {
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
