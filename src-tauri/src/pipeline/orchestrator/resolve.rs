//! The resolve stage: dnsx on the hosts enumeration found, check 3 on the answers (private
//! addresses, scope by IP), wildcard detection that every chunk waits for, and the hosts queued
//! for probe once their batch is saved (§11.2, SCOPE-10).

use super::chunk::{ChunkEnd, DropTally, Handler, exec_chunk, finish_stage, next_chunk};
use super::ctx::{Ctx, fmt_n, lock};
use crate::error::AppResult;
use crate::pipeline::Stage;
use crate::pipeline::adapters::{ParseStats, dnsx};
use crate::pipeline::log::Level;
use crate::pipeline::store::RunDb;
use crate::pipeline::thirdparty;
use crate::pipeline::wildcard;
use crate::scope::{Decision, Reason, Verdict};
use crate::supervisor::{self, JobEnd, Stream, ToolLine};
use crate::tools::Tool;
use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Semaphore;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::task::JoinSet;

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

pub(super) async fn resolve_chunk(ctx: Arc<Ctx>, seq: Option<u32>, inputs: Vec<String>, to_probe: Option<UnboundedSender<String>>) {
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

pub(super) async fn resolve(ctx: Arc<Ctx>, mut rx: UnboundedReceiver<String>, to_probe: Option<UnboundedSender<String>>, again: Vec<(u32, Vec<String>)>) {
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
