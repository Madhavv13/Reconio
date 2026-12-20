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
use super::provider_config;
use super::resume::{self, Plan};
use super::store::{HttpRow, RunDb};
use super::{RunState, Stage, StageState};
use crate::db;
use crate::error::{AppError, AppResult, ErrorCode};
use crate::scope::{Decision, Reason, Verdict};
use crate::supervisor::{self, Stream, ToolLine};
use crate::tools::Tool;
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio::sync::{Semaphore, watch};
use tokio::task::{JoinHandle, JoinSet};

pub const ATTEMPTS: u32 = 3;
/// Passes after the main one that pick up retried chunks and the hosts they produce.
const FINAL_PASSES: usize = 4;

mod chunk;
mod ctx;
mod enumerate;
mod resolve;

pub use chunk::Sent;
use chunk::{ChunkEnd, DropTally, Handler, exec_chunk, finish_stage, next_chunk, record_rejects};
pub use ctx::{Ctx, Intent, Staged, ToolSet, final_state, fmt_n, reason_str};
use ctx::{fmt_dur, lock, stage_label};
use enumerate::{enumerate, enumerate_root};
use resolve::{resolve, resolve_chunk};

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
