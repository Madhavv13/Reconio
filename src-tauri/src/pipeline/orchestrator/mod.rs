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

use super::adapters::{dnsx, httpx, subfinder};
use super::admit;
use super::log::Level;
use super::provider_config;
use super::resume::{self, Plan};
use super::store::RunDb;
use super::{RunState, Stage, StageState};
use crate::db;
use crate::error::{AppError, ErrorCode};
use crate::scope::Verdict;
use crate::supervisor::{self};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use tokio::sync::mpsc::unbounded_channel;
use tokio::sync::watch;
use tokio::task::JoinHandle;

pub const ATTEMPTS: u32 = 3;
/// Passes after the main one that pick up retried chunks and the hosts they produce.
const FINAL_PASSES: usize = 4;

mod chunk;
mod ctx;
mod enumerate;
mod probe;
mod resolve;

pub use chunk::Sent;
use chunk::{DropTally, record_rejects};
pub use ctx::{Ctx, Intent, Staged, ToolSet, final_state, fmt_n, reason_str};
use ctx::{fmt_dur, lock, stage_label};
use enumerate::{enumerate, enumerate_root};
use probe::{probe, probe_chunk};
use resolve::{resolve, resolve_chunk};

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
