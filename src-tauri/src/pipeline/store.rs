//! A run's own connection to its engagement database (§10.2). The run writes results here while
//! the UI's connection keeps serving scope and settings; WAL lets both work at once (§9.2).
//! Every write deduplicates by natural key with `ON CONFLICT DO UPDATE`, so a retried or
//! resumed chunk never doubles a row (RUN-06).

use super::{ChunkCount, ChunkRef, Profile, ProfileName, RunState, RunSummary, RunView, Stage, StageState, StageView, StatusClasses};
use crate::db::{self, ENGAGEMENT_MIGRATIONS};
use crate::error::AppResult;
use crate::scope::Rule;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::path::Path;

/// One `run` row: profile, state, started, ended, error.
type RunRow = (String, String, Option<i64>, Option<i64>, Option<String>);

pub struct RunDb {
    pub conn: Connection,
}

/// A probe response ready to store.
pub struct HttpRow<'a> {
    pub host: &'a str,
    pub url: &'a str,
    pub scheme: &'a str,
    pub port: u16,
    pub status: Option<u16>,
    pub title: Option<&'a str>,
    pub web_server: Option<&'a str>,
    pub content_type: Option<&'a str>,
    pub content_length: Option<i64>,
    pub response_ms: Option<i64>,
    pub tech: &'a [String],
    pub ip: Option<IpAddr>,
    pub cdn: Option<&'a str>,
    pub location: Option<&'a str>,
    pub error: Option<&'a str>,
}

fn u(n: i64) -> u32 {
    n.max(0) as u32
}

impl RunDb {
    pub fn open(engagement_folder: &Path) -> AppResult<RunDb> {
        // An engagement that failed its integrity check is read-only everywhere (NFR-R3).
        if db::is_read_only(engagement_folder) {
            return Ok(RunDb { conn: db::open_read_only(&engagement_folder.join("engagement.db"))? });
        }
        let mut conn = db::open(&engagement_folder.join("engagement.db"))?;
        db::migrate(&mut conn, ENGAGEMENT_MIGRATIONS, Some(&engagement_folder.join("backups")))?;
        Ok(RunDb { conn })
    }

    pub fn rules(&self) -> AppResult<Vec<Rule>> {
        crate::engagements::load_rules(&self.conn)
    }

    // ---------- runs, stages, chunks ----------

    pub fn create_run(&self, profile_json: &str, state: RunState) -> AppResult<i64> {
        self.conn.execute("INSERT INTO run (profile, state, started_at) VALUES (?1, ?2, ?3)", params![profile_json, state.as_str(), db::now()])?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Sets the run's state. An ended state records the end time; a going one clears it.
    pub fn set_run_state(&self, run: i64, state: RunState, error: Option<&str>) -> AppResult<()> {
        let ended = (!state.is_active()).then(db::now);
        self.conn.execute("UPDATE run SET state = ?2, ended_at = ?3, error = COALESCE(?4, error) WHERE id = ?1", params![run, state.as_str(), ended, error])?;
        Ok(())
    }

    /// A queued run starts now (RUN-08).
    pub fn set_run_started(&self, run: i64) -> AppResult<()> {
        self.conn.execute("UPDATE run SET started_at = ?2 WHERE id = ?1", params![run, db::now()])?;
        Ok(())
    }

    pub fn run_state(&self, run: i64) -> AppResult<Option<RunState>> {
        let s: Option<String> = self.conn.query_row("SELECT state FROM run WHERE id = ?1", [run], |r| r.get(0)).optional()?;
        Ok(s.map(|s| RunState::parse(&s)))
    }

    pub fn profile_json(&self, run: i64) -> AppResult<String> {
        Ok(self.conn.query_row("SELECT profile FROM run WHERE id = ?1", [run], |r| r.get(0))?)
    }

    /// RUN-07: a run that was going when Reconio exited abnormally becomes interrupted, and its
    /// running chunks go back to pending (§11.4). `at` gives when the run was last heard from.
    /// Returns the interrupted run, if there was one.
    ///
    /// One transaction: a run is never half recovered (interrupted, with its running chunks still
    /// marked running), so a failure leaves it as it was and the next launch tries again.
    pub fn recover(&self, at: impl Fn(i64) -> i64) -> AppResult<Option<i64>> {
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let runs: Vec<i64> = {
            let mut st = tx.prepare("SELECT id FROM run WHERE state IN ('queued','running','pausing','stopping')")?;
            st.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?
        };
        for &run in &runs {
            tx.execute("UPDATE run SET state = 'interrupted', ended_at = ?2 WHERE id = ?1", params![run, at(run)])?;
            tx.execute("UPDATE run_chunk SET state = 'pending' WHERE run_id = ?1 AND state = 'running'", [run])?;
            tx.execute("UPDATE run_stage SET state = 'paused' WHERE run_id = ?1 AND state = 'running'", [run])?;
        }
        tx.commit()?;
        Ok(runs.last().copied())
    }

    /// Every chunk of a stage: (seq, state, inputs).
    pub fn chunks(&self, run: i64, stage: Stage) -> AppResult<Vec<(u32, String, Vec<String>)>> {
        let mut st = self.conn.prepare_cached("SELECT seq, state, inputs FROM run_chunk WHERE run_id = ?1 AND stage = ?2 ORDER BY seq")?;
        let rows = st
            .query_map(params![run, stage.as_str()], |r| {
                let inputs: String = r.get(2)?;
                Ok((r.get::<_, i64>(0)? as u32, r.get(1)?, inputs.lines().filter(|l| !l.is_empty()).map(str::to_string).collect()))
            })?
            .collect::<Result<_, _>>()?;
        Ok(rows)
    }

    pub fn chunk_by_seq(&self, run: i64, stage: Stage, seq: u32) -> AppResult<Option<(String, Vec<String>)>> {
        Ok(self
            .conn
            .query_row("SELECT state, inputs FROM run_chunk WHERE run_id = ?1 AND stage = ?2 AND seq = ?3", params![run, stage.as_str(), seq], |r| {
                let inputs: String = r.get(1)?;
                Ok((r.get(0)?, inputs.lines().filter(|l| !l.is_empty()).map(str::to_string).collect()))
            })
            .optional()?)
    }

    /// Moves a chunk from one state to another. False if it was not in `from`.
    pub fn set_chunk_state_by_seq(&self, run: i64, stage: Stage, seq: u32, from: &str, to: &str) -> AppResult<bool> {
        let n = self.conn.execute(
            "UPDATE run_chunk SET state = ?5 WHERE run_id = ?1 AND stage = ?2 AND seq = ?3 AND state = ?4",
            params![run, stage.as_str(), seq, from, to],
        )?;
        Ok(n > 0)
    }

    /// Hosts that passed check 2 in this run and are still stored: (host, pending).
    pub fn run_hosts(&self, run: i64) -> AppResult<Vec<(String, bool)>> {
        let mut st = self.conn.prepare("SELECT host, scope_state = 'pending' FROM subdomain WHERE last_seen_run = ?1")?;
        let rows = st.query_map([run], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
        Ok(rows)
    }

    /// Hosts resolved and in scope in this run: (host, wildcard).
    pub fn resolved_hosts(&self, run: i64) -> AppResult<Vec<(String, bool)>> {
        let mut st = self.conn.prepare(
            "SELECT s.host, s.wildcard FROM subdomain s WHERE s.scope_state = 'in' AND s.resolved = 1
             AND (s.probe_decision IS NULL OR s.probe_decision = 'probe')
             AND EXISTS (SELECT 1 FROM dns_record d WHERE d.subdomain_id = s.id AND d.last_seen_run = ?1)",
        )?;
        let rows = st.query_map([run], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? != 0)))?.collect::<Result<_, _>>()?;
        Ok(rows)
    }

    pub fn live_urls(&self, run: i64) -> AppResult<HashSet<String>> {
        let mut st = self.conn.prepare("SELECT url FROM http_service WHERE last_seen_run = ?1")?;
        let rows = st.query_map([run], |r| r.get(0))?.collect::<Result<_, _>>()?;
        Ok(rows)
    }

    /// A row that cannot be read is an error, not a missing drop: a resumed run that forgot a drop
    /// would record it again and count it twice.
    pub fn drops(&self, run: i64) -> AppResult<Vec<(Stage, String)>> {
        let mut st = self.conn.prepare("SELECT stage, value FROM scope_drop WHERE run_id = ?1")?;
        let rows = st.query_map([run], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows.into_iter().filter_map(|(s, v)| Stage::parse(&s).map(|s| (s, v))).collect())
    }

    pub fn stage_states(&self, run: i64) -> AppResult<Vec<(Stage, StageState)>> {
        let mut st = self.conn.prepare("SELECT stage, state FROM run_stage WHERE run_id = ?1")?;
        let rows = st.query_map([run], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows.into_iter().filter_map(|(s, st)| Stage::parse(&s).map(|s| (s, StageState::parse(&st)))).collect())
    }

    /// The addresses dnsx recorded for these hosts in this run, canonical. A stored address that
    /// cannot be read is an error, so the caller refuses the host instead of judging it by the
    /// addresses that could be read.
    pub fn host_ips(&self, run: i64, hosts: &[String]) -> AppResult<HashMap<String, Vec<IpAddr>>> {
        let mut out = HashMap::new();
        for h in hosts {
            out.insert(h.clone(), Self::recorded_ips(&self.conn, run, h)?);
        }
        Ok(out)
    }

    /// The A and AAAA records of `host` seen in `run`, canonical.
    pub fn recorded_ips(c: &Connection, run: i64, host: &str) -> AppResult<Vec<IpAddr>> {
        let mut st = c.prepare_cached(
            "SELECT d.value FROM dns_record d JOIN subdomain s ON s.id = d.subdomain_id
             WHERE s.host = ?1 AND d.type IN ('A', 'AAAA') AND d.last_seen_run = ?2",
        )?;
        let raw = st.query_map(params![host, run], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
        raw.iter()
            .map(|v| {
                v.parse::<IpAddr>()
                    .map(|ip| ip.to_canonical())
                    .map_err(|_| crate::error::AppError::new(crate::error::ErrorCode::Db, format!("{host} has a stored address that is not an IP address.")))
            })
            .collect()
    }

    /// Failed chunks (with Retry and Skip) and unfinished ones, per stage.
    pub fn chunk_lists(&self, run: i64) -> AppResult<(Vec<ChunkRef>, Vec<ChunkCount>)> {
        let mut totals = std::collections::HashMap::new();
        let mut failed = Vec::new();
        let mut pending: Vec<ChunkCount> = Vec::new();
        let mut st = self.conn.prepare_cached(
            "SELECT stage, seq, state, attempts, error,
               LENGTH(inputs) - LENGTH(REPLACE(inputs, char(10), '')) + (inputs <> '')
             FROM run_chunk WHERE run_id = ?1 ORDER BY stage, seq",
        )?;
        let rows = st.query_map([run], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)?, r.get::<_, Option<String>>(4)?, r.get::<_, i64>(5)?))
        })?;
        for row in rows {
            let (stage, seq, state, attempts, error, hosts) = row?;
            let Some(stage) = Stage::parse(&stage) else { continue };
            *totals.entry(stage).or_insert(0u32) += 1;
            match state.as_str() {
                "failed" => failed.push(ChunkRef { stage, seq: seq as u32, of: 0, hosts: u(hosts), attempts: u(attempts), error }),
                "pending" | "running" => match pending.iter_mut().find(|c| c.stage == stage) {
                    Some(c) => {
                        c.chunks += 1;
                        c.hosts += u(hosts);
                    }
                    None => pending.push(ChunkCount { stage, chunks: 1, hosts: u(hosts) }),
                },
                _ => {}
            }
        }
        for f in failed.iter_mut() {
            f.of = totals.get(&f.stage).copied().unwrap_or(0);
        }
        Ok((failed, pending))
    }

    pub fn init_stage(&self, run: i64, s: &StageView, version: &str, args_json: &str) -> AppResult<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO run_stage (run_id, stage, state, tool, tool_version, args) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![run, s.stage.as_str(), s.state.as_str(), s.tool.name(), version, args_json],
        )?;
        Ok(())
    }

    pub fn save_stage(&self, run: i64, s: &StageView) -> AppResult<()> {
        self.conn.execute(
            "UPDATE run_stage SET state = ?3, in_count = ?4, out_count = ?5, drop_count = ?6, error_count = ?7
             WHERE run_id = ?1 AND stage = ?2",
            params![run, s.stage.as_str(), s.state.as_str(), s.in_count, s.out_count, s.drop_count, s.error_count],
        )?;
        Ok(())
    }

    pub fn insert_chunk(&self, run: i64, stage: Stage, seq: u32, inputs: &[String]) -> AppResult<i64> {
        self.conn.execute(
            "INSERT INTO run_chunk (run_id, stage, seq, inputs, state) VALUES (?1, ?2, ?3, ?4, 'pending')
             ON CONFLICT (run_id, stage, seq) DO UPDATE SET inputs = excluded.inputs",
            params![run, stage.as_str(), seq, inputs.join("\n")],
        )?;
        Ok(self.conn.query_row("SELECT id FROM run_chunk WHERE run_id = ?1 AND stage = ?2 AND seq = ?3", params![run, stage.as_str(), seq], |r| r.get(0))?)
    }

    pub fn chunk_state(&self, id: i64, state: &str, attempts: u32, error: Option<&str>) -> AppResult<()> {
        self.conn.execute(
            "UPDATE run_chunk SET state = ?2, attempts = ?3, error = ?4,
               finished_at = CASE WHEN ?2 IN ('done', 'failed', 'skipped') THEN ?5 END WHERE id = ?1",
            params![id, state, attempts, error, db::now()],
        )?;
        Ok(())
    }

    pub fn chunk_stats(&self, id: i64, parse_errors: u64, unknown: &[String]) -> AppResult<()> {
        let unknown = (!unknown.is_empty()).then(|| serde_json::to_string(unknown).unwrap_or_default());
        self.conn.execute("UPDATE run_chunk SET parse_errors = ?2, unknown_fields = ?3 WHERE id = ?1", params![id, parse_errors as i64, unknown])?;
        Ok(())
    }

    // ---------- results ----------

    /// Adds or refreshes a subdomain found in this run, merging its sources (check 2 passed).
    pub fn upsert_subdomain(c: &Connection, run: i64, host: &str, root: &str, sources: &[String], pending: bool) -> rusqlite::Result<()> {
        let now = db::now();
        let src = serde_json::to_string(sources).unwrap_or_else(|_| "[]".into());
        // Cached: parsing this statement for every host cost more than running it (NFR-P6).
        c.prepare_cached(
            "INSERT INTO subdomain (host, root_domain, sources, scope_state, first_seen_run, last_seen_run, first_seen_at, last_seen_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6, ?6)
             ON CONFLICT (host) DO UPDATE SET
               sources = (SELECT json_group_array(value) FROM
                          (SELECT value FROM json_each(COALESCE(subdomain.sources, '[]'))
                           UNION SELECT value FROM json_each(excluded.sources))),
               scope_state = CASE WHEN subdomain.scope_state = 'in' OR excluded.scope_state = 'in' THEN 'in' ELSE 'pending' END,
               last_seen_run = excluded.last_seen_run, last_seen_at = excluded.last_seen_at",
        )?
        .execute(params![host, root, src, if pending { "pending" } else { "in" }, run, now])?;
        Ok(())
    }

    /// Check 3 passed: stores the DNS records and marks the host resolved and in scope.
    #[allow(clippy::too_many_arguments)]
    pub fn set_resolved(
        c: &Connection,
        run: i64,
        host: &str,
        root: &str,
        a: &[IpAddr],
        aaaa: &[IpAddr],
        cname: &[String],
        wildcard: bool,
    ) -> rusqlite::Result<()> {
        Self::upsert_subdomain(c, run, host, root, &[], false)?;
        let id: i64 = c
            .prepare_cached("UPDATE subdomain SET resolved = 1, wildcard = ?2, scope_state = 'in' WHERE host = ?1 RETURNING id")?
            .query_row(params![host, wildcard as i64], |r| r.get(0))?;
        let mut st = c.prepare_cached(
            "INSERT INTO dns_record (subdomain_id, type, value, last_seen_run) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (subdomain_id, type, value) DO UPDATE SET last_seen_run = excluded.last_seen_run",
        )?;
        for ip in a {
            st.execute(params![id, "A", ip.to_string(), run])?;
        }
        for ip in aaaa {
            st.execute(params![id, "AAAA", ip.to_string(), run])?;
        }
        for t in cname {
            st.execute(params![id, "CNAME", t, run])?;
        }
        Ok(())
    }

    /// The host was in scope by name but did not resolve in this run.
    pub fn set_unresolved(c: &Connection, host: &str) -> rusqlite::Result<()> {
        c.prepare_cached("UPDATE subdomain SET resolved = 0, wildcard = 0 WHERE host = ?1")?.execute([host])?;
        Ok(())
    }

    /// Removes a host that is out of scope after resolve, with its records (§10.2 notes).
    pub fn delete_host(c: &Connection, host: &str) -> rusqlite::Result<()> {
        let id: Option<i64> = c.query_row("SELECT id FROM subdomain WHERE host = ?1", [host], |r| r.get(0)).optional()?;
        if let Some(id) = id {
            c.execute("DELETE FROM dns_record WHERE subdomain_id = ?1", [id])?;
            c.execute("DELETE FROM http_service WHERE subdomain_id = ?1", [id])?;
            c.execute("DELETE FROM subdomain WHERE id = ?1", [id])?;
        }
        Ok(())
    }

    pub fn record_drop(c: &Connection, run: i64, stage: Stage, value: &str, reason: &str, rule_id: Option<i64>) -> rusqlite::Result<()> {
        c.prepare_cached("INSERT INTO scope_drop (run_id, stage, value, reason, rule_id, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)")?.execute(params![
            run,
            stage.as_str(),
            value,
            reason,
            rule_id,
            db::now()
        ])?;
        Ok(())
    }

    pub fn upsert_http(c: &Connection, run: i64, r: &HttpRow) -> rusqlite::Result<bool> {
        let id: Option<i64> = c.prepare_cached("SELECT id FROM subdomain WHERE host = ?1")?.query_row([r.host], |x| x.get(0)).optional()?;
        let Some(sub) = id else { return Ok(false) };
        let tech = (!r.tech.is_empty()).then(|| serde_json::to_string(r.tech).unwrap_or_default());
        c.prepare_cached(
            "INSERT INTO http_service (subdomain_id, url, scheme, port, status_code, title, web_server, content_type,
               content_length, response_ms, tech, ip, cdn, location, error, first_seen_run, last_seen_run, last_seen_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?16, ?17)
             ON CONFLICT (url) DO UPDATE SET status_code = excluded.status_code, title = excluded.title,
               web_server = excluded.web_server, content_type = excluded.content_type, content_length = excluded.content_length,
               response_ms = excluded.response_ms, tech = excluded.tech, ip = excluded.ip, cdn = excluded.cdn,
               location = excluded.location, error = excluded.error, last_seen_run = excluded.last_seen_run,
               last_seen_at = excluded.last_seen_at",
        )?
        .execute(params![
            sub,
            r.url,
            r.scheme,
            r.port,
            r.status,
            r.title,
            r.web_server,
            r.content_type,
            r.content_length,
            r.response_ms,
            tech,
            r.ip.map(|i| i.to_string()),
            r.cdn,
            r.location,
            r.error,
            run,
            db::now()
        ])?;
        Ok(true)
    }

    // ---------- views ----------

    pub fn classes(&self, run: i64) -> AppResult<StatusClasses> {
        let mut st = self.conn.prepare_cached(
            "SELECT CASE WHEN status_code IS NULL OR status_code = 0 THEN 0 ELSE status_code / 100 END AS k, COUNT(*)
             FROM http_service WHERE last_seen_run = ?1 GROUP BY k",
        )?;
        let mut c = StatusClasses::default();
        for row in st.query_map([run], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))? {
            let (k, n) = row?;
            match k {
                2 => c.s2xx += u(n),
                3 => c.s3xx += u(n),
                4 => c.s4xx += u(n),
                5 => c.s5xx += u(n),
                1 => c.s2xx += u(n),
                _ => c.err += u(n),
            }
        }
        Ok(c)
    }

    pub fn wildcard_count(&self, run: i64) -> AppResult<u32> {
        let n: i64 = self.conn.query_row("SELECT COUNT(*) FROM subdomain WHERE last_seen_run = ?1 AND wildcard = 1", [run], |r| r.get(0))?;
        Ok(u(n))
    }

    fn stages(&self, run: i64) -> AppResult<Vec<StageView>> {
        let mut out: Vec<StageView> = Stage::ALL.iter().map(|s| StageView::new(*s)).collect();
        let mut st = self.conn.prepare("SELECT stage, state, in_count, out_count, drop_count, error_count FROM run_stage WHERE run_id = ?1")?;
        for row in st.query_map([run], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?, r.get::<_, i64>(4)?, r.get::<_, i64>(5)?))
        })? {
            let (stage, state, i, o, d, e) = row?;
            if let Some(s) = Stage::parse(&stage) {
                let v = &mut out[s as usize];
                v.state = StageState::parse(&state);
                (v.in_count, v.out_count, v.drop_count, v.error_count) = (u(i), u(o), u(d), u(e));
            }
        }
        let mut st = self.conn.prepare(
            "SELECT stage, COUNT(*), SUM(state IN ('done','failed','skipped')), SUM(state = 'failed') FROM run_chunk WHERE run_id = ?1 GROUP BY stage",
        )?;
        for row in st.query_map([run], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?)))? {
            let (stage, total, done, failed) = row?;
            if let Some(s) = Stage::parse(&stage) {
                let v = &mut out[s as usize];
                (v.chunks_total, v.chunks_done, v.chunks_failed) = (u(total), u(done), u(failed));
                v.total_known = true;
            }
        }
        Ok(out)
    }

    fn profile_name(json: &str) -> ProfileName {
        serde_json::from_str::<serde_json::Value>(json).ok().and_then(|v| serde_json::from_value(v.get("name")?.clone()).ok()).unwrap_or(ProfileName::Default)
    }

    /// A stored run, as the Pipeline screen shows it when the run is not in memory.
    pub fn run_view(&self, engagement_id: &str, run: i64, roots: Vec<String>) -> AppResult<Option<RunView>> {
        let row: Option<RunRow> = self
            .conn
            .query_row("SELECT profile, state, started_at, ended_at, error FROM run WHERE id = ?1", [run], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .optional()?;
        let Some((profile, state, started_at, ended_at, error)) = row else { return Ok(None) };
        let (failed, pending) = self.chunk_lists(run)?;
        // A damaged profile does not hide the run: it is shown with the reason, and Resume refuses it.
        let (caps, damaged) = match Profile::caps_of(&profile) {
            Ok(c) => (c, None),
            Err(e) => (None, Some(e.message)),
        };
        Ok(Some(RunView {
            engagement_id: engagement_id.to_string(),
            run_id: run,
            state: RunState::parse(&state),
            profile: Self::profile_name(&profile),
            roots,
            started_at,
            ended_at,
            error: error.or(damaged),
            stages: self.stages(run)?,
            wildcard: self.wildcard_count(run)?,
            classes: self.classes(run)?,
            queue_position: None,
            held: self.held_count(run)?,
            failed_chunks: failed,
            pending_chunks: pending,
            caps,
        }))
    }

    pub fn last_run_id(&self) -> AppResult<Option<i64>> {
        Ok(self.conn.query_row("SELECT MAX(id) FROM run", [], |r| r.get(0))?)
    }

    pub fn history(&self) -> AppResult<Vec<RunSummary>> {
        let mut st = self.conn.prepare(
            "SELECT r.id, r.profile, r.state, r.started_at, r.ended_at,
               COALESCE(SUM(CASE WHEN s.stage = 'enumerate' THEN s.out_count END), 0),
               COALESCE(SUM(CASE WHEN s.stage = 'resolve' THEN s.out_count END), 0),
               COALESCE(SUM(CASE WHEN s.stage = 'probe' THEN s.out_count END), 0),
               COALESCE(SUM(s.drop_count), 0),
               COALESCE(MAX(s.stage = 'probe' AND s.state <> 'skipped'), 0)
             FROM run r LEFT JOIN run_stage s ON s.run_id = r.id
             GROUP BY r.id ORDER BY r.id DESC",
        )?;
        let rows = st
            .query_map([], |r| {
                Ok(RunSummary {
                    run_id: r.get(0)?,
                    profile: Self::profile_name(&r.get::<_, String>(1)?),
                    state: RunState::parse(&r.get::<_, String>(2)?),
                    started_at: r.get(3)?,
                    ended_at: r.get(4)?,
                    found: u(r.get(5)?),
                    resolved: u(r.get(6)?),
                    live: u(r.get(7)?),
                    dropped: u(r.get(8)?),
                    probed: r.get::<_, i64>(9)? != 0,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> (tempfile::TempDir, RunDb) {
        let dir = tempfile::tempdir().unwrap();
        let d = RunDb::open(dir.path()).unwrap();
        (dir, d)
    }

    #[test]
    fn upserts_are_idempotent_and_merge_sources() {
        let (_d, db) = db();
        let run = db.create_run("{\"name\":\"default\"}", RunState::Running).unwrap();
        let c = &db.conn;
        RunDb::upsert_subdomain(c, run, "a.acme.example", "acme.example", &["crtsh".into()], false).unwrap();
        RunDb::upsert_subdomain(c, run, "a.acme.example", "acme.example", &["github".into(), "crtsh".into()], false).unwrap();
        let src: String = c.query_row("SELECT sources FROM subdomain", [], |r| r.get(0)).unwrap();
        let mut v: Vec<String> = serde_json::from_str(&src).unwrap();
        v.sort();
        assert_eq!(v, vec!["crtsh", "github"]);
        let ip: IpAddr = "203.0.113.5".parse().unwrap();
        for _ in 0..2 {
            RunDb::set_resolved(c, run, "a.acme.example", "acme.example", &[ip], &[], &["x.cdn.example".into()], false).unwrap();
        }
        let n: i64 = c.query_row("SELECT COUNT(*) FROM dns_record", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 2, "A and CNAME, each once");
        let row = |url| HttpRow {
            host: "a.acme.example",
            url,
            scheme: "https",
            port: 443,
            status: Some(200),
            title: Some("Hi"),
            web_server: None,
            content_type: None,
            content_length: None,
            response_ms: Some(5),
            tech: &[],
            ip: Some(ip),
            cdn: None,
            location: None,
            error: None,
        };
        assert!(RunDb::upsert_http(c, run, &row("https://a.acme.example")).unwrap());
        assert!(RunDb::upsert_http(c, run, &row("https://a.acme.example")).unwrap());
        assert_eq!(db.classes(run).unwrap().s2xx, 1);
        RunDb::delete_host(c, "a.acme.example").unwrap();
        let n: i64 = c.query_row("SELECT COUNT(*) FROM subdomain", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0);
    }

    #[test]
    fn recovery_is_all_or_nothing() {
        let (_d, db) = db();
        let run = db.create_run("{}", RunState::Running).unwrap();
        let id = db.insert_chunk(run, Stage::Resolve, 1, &["a.acme.example".into()]).unwrap();
        db.chunk_state(id, "running", 1, None).unwrap();
        // The last statement of the recovery fails: nothing before it may stay changed.
        db.conn.execute_batch("CREATE TRIGGER no_stage_update BEFORE UPDATE ON run_stage BEGIN SELECT RAISE(ABORT, 'disk full'); END;").unwrap();
        db.conn
            .execute("INSERT INTO run_stage (run_id, stage, state, tool, tool_version, args) VALUES (?1, 'resolve', 'running', 'dnsx', '1', '[]')", [run])
            .unwrap();
        assert!(db.recover(|_| 0).is_err());
        assert_eq!(db.run_state(run).unwrap(), Some(RunState::Running), "the run was not half recovered");
        let (state, _) = db.chunk_by_seq(run, Stage::Resolve, 1).unwrap().unwrap();
        assert_eq!(state, "running", "its chunk was not moved either");
        db.conn.execute_batch("DROP TRIGGER no_stage_update").unwrap();
        assert_eq!(db.recover(|_| 0).unwrap(), Some(run), "the next launch tries again and succeeds");
        assert_eq!(db.run_state(run).unwrap(), Some(RunState::Interrupted));
        assert_eq!(db.chunk_by_seq(run, Stage::Resolve, 1).unwrap().unwrap().0, "pending");
    }

    #[test]
    fn an_unreadable_stored_address_is_an_error() {
        let (_d, db) = db();
        let run = db.create_run("{}", RunState::Running).unwrap();
        let c = &db.conn;
        let ip: IpAddr = "::ffff:203.0.113.5".parse().unwrap();
        RunDb::upsert_subdomain(c, run, "a.acme.example", "acme.example", &[], false).unwrap();
        RunDb::set_resolved(c, run, "a.acme.example", "acme.example", &[], &[ip], &[], false).unwrap();
        let got = RunDb::recorded_ips(c, run, "a.acme.example").unwrap();
        assert_eq!(got, vec!["203.0.113.5".parse::<IpAddr>().unwrap()], "stored addresses come back canonical");
        c.execute("UPDATE dns_record SET value = 'not an address'", []).unwrap();
        assert!(RunDb::recorded_ips(c, run, "a.acme.example").is_err());
        assert!(db.host_ips(run, &["a.acme.example".to_string()]).is_err());
    }
}
