//! The enumerate stage: subfinder per root domain, check 2 on what it finds, and the hosts
//! queued for resolve once their batch is saved (§11.3).

use super::chunk::{ChunkEnd, DropTally, Handler, exec_chunk, finish_stage};
use super::ctx::{Ctx, fmt_dur, fmt_n, lock};
use crate::db;
use crate::error::AppResult;
use crate::pipeline::adapters::{ParseStats, subfinder};
use crate::pipeline::log::Level;
use crate::pipeline::provider_config;
use crate::pipeline::store::RunDb;
use crate::pipeline::{Stage, StageState};
use crate::scope::Verdict;
use crate::supervisor::{Stream, ToolLine};
use crate::tools::Tool;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use tokio::sync::Semaphore;
use tokio::sync::mpsc::UnboundedSender;
use tokio::task::JoinSet;

/// Check 2 for hosts from enumeration (§11.3). Passing hosts are stored and queued for resolve,
/// once the batch is saved.
pub(super) fn accept_found(
    ctx: &Ctx,
    root: &str,
    found: Vec<subfinder::Found>,
    to_resolve: &UnboundedSender<String>,
    tally: &Mutex<DropTally>,
) -> AppResult<()> {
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

pub(super) async fn enumerate_root(ctx: Arc<Ctx>, seq: Option<u32>, root: String, to_resolve: UnboundedSender<String>) {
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

pub(super) async fn enumerate(ctx: Arc<Ctx>, roots: Vec<(Option<u32>, String)>, send_roots: bool, to_resolve: UnboundedSender<String>) {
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
