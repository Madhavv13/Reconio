//! What is left of a run, rebuilt from its database (RUN-06, RUN-07, §11.4). Pause, a crash, and
//! Retry on a finished run all come back here: Resume runs only the unfinished chunks, plus any
//! host that passed a check but never reached its next stage. Nothing found so far is lost, and
//! repeated output is removed by deduplication.

use super::admit::{self, Rejected};
use super::store::RunDb;
use super::{Stage, StageState};
use crate::error::AppResult;
use crate::scope::Matcher;
use std::collections::HashSet;

/// The work a pass of the pipeline does.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Plan {
    /// Roots to enumerate, with the chunk to reuse when one exists.
    pub roots: Vec<(Option<u32>, String)>,
    /// Send the root domains themselves to resolve (a fresh run only).
    pub send_roots: bool,
    /// Unfinished resolve chunks to run again, as they were.
    pub resolve_chunks: Vec<(u32, Vec<String>)>,
    /// Hosts that passed check 2 but were never put in a resolve chunk.
    pub resolve_hosts: Vec<String>,
    pub probe_chunks: Vec<(u32, Vec<String>)>,
    /// Resolved hosts that were never put in a probe chunk.
    pub probe_hosts: Vec<String>,
    /// Failed chunks are run again too (a user's Resume; not the automatic final pass).
    pub retried_failed: bool,
    /// Hosts left out of this plan because the rules as they are now do not allow them (SCOPE-08).
    /// The run records them as scope drops when it starts.
    pub rejected: Vec<(Stage, Rejected)>,
}

impl Plan {
    pub fn fresh(roots: &[String]) -> Plan {
        Plan { roots: roots.iter().map(|r| (None, r.clone())).collect(), send_roots: true, ..Default::default() }
    }
    pub fn is_empty(&self) -> bool {
        self.roots.is_empty() && self.resolve_chunks.is_empty() && self.resolve_hosts.is_empty() && self.probe_chunks.is_empty() && self.probe_hosts.is_empty()
    }
    pub fn chunk_count(&self) -> usize {
        self.roots.len() + self.resolve_chunks.len() + self.probe_chunks.len()
    }
}

/// Per stage, what the run had done: for the counters on the stage cards.
#[derive(Debug, Default, Clone)]
pub struct StageCounts {
    pub state: Option<StageState>,
    pub in_count: u32,
    pub chunks_total: u32,
    pub chunks_done: u32,
    pub chunks_failed: u32,
    pub max_seq: u32,
}

/// What the run already knows, so a resumed run continues its counts and checks.
#[derive(Debug, Default, Clone)]
pub struct Loaded {
    pub seen: HashSet<String>,
    pub pending: HashSet<String>,
    pub resolved: HashSet<String>,
    pub wild_hosts: HashSet<String>,
    pub probed: HashSet<String>,
    pub live: HashSet<String>,
    pub dropped: HashSet<(Stage, String)>,
    pub stages: [StageCounts; 4],
}

fn reruns(chunks: &[(u32, String, Vec<String>)], include_failed: bool) -> Vec<(u32, Vec<String>)> {
    chunks
        .iter()
        .filter(|(_, st, _)| st == "pending" || st == "running" || (include_failed && st == "failed"))
        .map(|(seq, _, inputs)| (*seq, inputs.clone()))
        .collect()
}

fn counts(chunks: &[(u32, String, Vec<String>)]) -> StageCounts {
    let mut c = StageCounts::default();
    for (seq, st, inputs) in chunks {
        c.chunks_total += 1;
        c.in_count += inputs.len() as u32;
        c.max_seq = c.max_seq.max(*seq);
        if matches!(st.as_str(), "done" | "failed" | "skipped") {
            c.chunks_done += 1;
        }
        if st == "failed" {
            c.chunks_failed += 1;
        }
    }
    c
}

/// Builds the plan for `roots` (from the current scope) and what the run already knows.
///
/// Hosts that were found or resolved before are judged again against the rules as they are now
/// (`matcher`): a rule added while the run was paused, or after a crash, keeps its hosts out of
/// the plan. The chunks are kept as they were (Resume runs "exactly" those), and `exec_chunk`
/// judges their inputs again when each one starts.
pub fn build(db: &RunDb, run: i64, roots: &[String], probe_on: bool, include_failed: bool, matcher: &Matcher) -> AppResult<(Plan, Loaded)> {
    let mut plan = Plan { retried_failed: include_failed, ..Default::default() };
    let mut l = Loaded::default();

    let enum_chunks = db.chunks(run, Stage::Enumerate)?;
    let resolve_chunks = db.chunks(run, Stage::Resolve)?;
    let probe_chunks = db.chunks(run, Stage::Probe)?;

    // Enumerate: every root whose chunk is not done (or skipped by the user).
    for root in roots {
        let chunk = enum_chunks.iter().find(|(_, _, inputs)| inputs.first() == Some(root));
        match chunk {
            Some((_, st, _)) if st == "done" || st == "skipped" => {}
            Some((_, st, _)) if st == "failed" && !include_failed => {}
            Some((seq, _, _)) => plan.roots.push((Some(*seq), root.clone())),
            None => plan.roots.push((None, root.clone())),
        }
    }

    for (host, pending) in db.run_hosts(run)? {
        if pending {
            l.pending.insert(host.clone());
        }
        l.seen.insert(host);
    }
    let resolve_chunked: HashSet<&String> = resolve_chunks.iter().flat_map(|(_, _, i)| i.iter()).collect();
    plan.resolve_chunks = reruns(&resolve_chunks, include_failed);
    let mut rh: Vec<String> = l.seen.iter().filter(|h| !resolve_chunked.contains(h)).cloned().collect();
    rh.sort();
    let a = admit::resolve(matcher, &rh);
    plan.resolve_hosts = a.ok;
    plan.rejected.extend(a.rejected.into_iter().map(|r| (Stage::Resolve, r)));

    for (host, wild) in db.resolved_hosts(run)? {
        if wild {
            l.wild_hosts.insert(host);
        } else {
            l.resolved.insert(host);
        }
    }
    let probe_chunked: HashSet<String> = probe_chunks.iter().flat_map(|(_, _, i)| i.iter().cloned()).collect();
    if probe_on {
        plan.probe_chunks = reruns(&probe_chunks, include_failed);
        let mut ph: Vec<String> = l.resolved.iter().filter(|h| !probe_chunked.contains(*h)).cloned().collect();
        ph.sort();
        let a = admit::probe(matcher, &ph, &db.host_ips(run, &ph)?);
        plan.probe_hosts = a.ok;
        plan.rejected.extend(a.rejected.into_iter().map(|r| (Stage::Probe, r)));
    }
    l.probed = probe_chunked;
    l.probed.extend(plan.probe_hosts.iter().cloned());
    l.live = db.live_urls(run)?;
    l.dropped = db.drops(run)?.into_iter().collect();

    l.stages[Stage::Enumerate as usize] = counts(&enum_chunks);
    l.stages[Stage::Enumerate as usize].in_count = roots.len() as u32;
    l.stages[Stage::Resolve as usize] = counts(&resolve_chunks);
    l.stages[Stage::Probe as usize] = counts(&probe_chunks);
    for (s, st) in db.stage_states(run)? {
        l.stages[s as usize].state = Some(st);
    }
    Ok((plan, l))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::RunState;
    use crate::scope::{Effect, Rule};

    fn everything() -> Matcher {
        Matcher::new(&[Rule::from_input("*.acme.example", Effect::In).unwrap(), Rule::from_input("other.example", Effect::In).unwrap()])
    }

    #[test]
    fn plans_only_unfinished_work() {
        let dir = tempfile::tempdir().unwrap();
        let db = RunDb::open(dir.path()).unwrap();
        let run = db.create_run("{}", RunState::Running).unwrap();
        let c = &db.conn;
        for h in ["a.acme.example", "b.acme.example", "c.acme.example", "d.acme.example"] {
            RunDb::upsert_subdomain(c, run, h, "acme.example", &[], false).unwrap();
        }
        let roots = vec!["acme.example".to_string(), "other.example".to_string()];
        let e = db.insert_chunk(run, Stage::Enumerate, 1, &roots[..1]).unwrap();
        db.chunk_state(e, "done", 1, None).unwrap();
        let r1 = db.insert_chunk(run, Stage::Resolve, 1, &["a.acme.example".into(), "b.acme.example".into()]).unwrap();
        db.chunk_state(r1, "done", 1, None).unwrap();
        let r2 = db.insert_chunk(run, Stage::Resolve, 2, &["c.acme.example".into()]).unwrap();
        db.chunk_state(r2, "failed", 3, Some("exit status 2")).unwrap();
        let ip = "192.0.2.1".parse().unwrap();
        RunDb::set_resolved(c, run, "a.acme.example", "acme.example", &[ip], &[], &[], false).unwrap();
        RunDb::set_resolved(c, run, "b.acme.example", "acme.example", &[ip], &[], &[], false).unwrap();
        let p1 = db.insert_chunk(run, Stage::Probe, 1, &["a.acme.example".into()]).unwrap();
        db.chunk_state(p1, "pending", 1, None).unwrap();

        let (plan, l) = build(&db, run, &roots, true, false, &everything()).unwrap();
        assert_eq!(plan.roots, vec![(None, "other.example".to_string())], "the done root is not enumerated again");
        assert!(plan.resolve_chunks.is_empty(), "failed chunks wait for the user");
        assert_eq!(plan.resolve_hosts, vec!["d.acme.example"], "the host that was never chunked");
        assert_eq!(plan.probe_chunks, vec![(1, vec!["a.acme.example".to_string()])]);
        assert_eq!(plan.probe_hosts, vec!["b.acme.example"]);
        assert_eq!(l.stages[Stage::Resolve as usize].chunks_failed, 1);
        assert_eq!(l.stages[Stage::Resolve as usize].max_seq, 2);

        let (plan, _) = build(&db, run, &roots, true, true, &everything()).unwrap();
        assert_eq!(plan.resolve_chunks, vec![(2, vec!["c.acme.example".to_string()])], "Resume retries failed chunks");
    }
}
