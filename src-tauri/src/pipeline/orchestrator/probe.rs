//! The probe stage: httpx on the hosts that resolved and are in scope, check 4 on the
//! responses (scope by IP, and the address has to be one dnsx recorded), and the redirect
//! targets that go back to the start of the pipeline (§11.2).

use super::chunk::{ChunkEnd, DropTally, Handler, exec_chunk, finish_stage, next_chunk};
use super::ctx::{Ctx, fmt_n, lock};
use crate::error::AppResult;
use crate::pipeline::Stage;
use crate::pipeline::adapters::{ParseStats, httpx};
use crate::pipeline::log::Level;
use crate::pipeline::store::{HttpRow, RunDb};
use crate::scope::{Decision, Reason, Verdict};
use crate::supervisor::{self, Stream, ToolLine};
use crate::tools::Tool;
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Semaphore;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::task::JoinSet;

#[derive(Default)]
pub(super) struct ProbeChunk {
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
pub(super) fn accept_responses(ctx: &Ctx, rs: Vec<httpx::Response>, st: &Mutex<ProbeChunk>, tally: &Mutex<DropTally>) -> AppResult<()> {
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

pub(super) async fn probe_chunk(ctx: Arc<Ctx>, seq: Option<u32>, inputs: Vec<String>) -> Vec<String> {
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
pub(super) async fn probe(ctx: Arc<Ctx>, mut rx: UnboundedReceiver<String>, again: Vec<(u32, Vec<String>)>) -> Vec<String> {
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
