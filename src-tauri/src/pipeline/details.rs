//! Run details (RUN-11) and the Dropped by scope list (SCOPE-05): read-only views of a stored run.

use super::store::RunDb;
use super::{Profile, RunSummary, Stage};
use crate::error::{AppError, AppResult, ErrorCode};
use crate::program::CapsView;
use crate::tools::Tool;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct ToolRow {
    pub stage: Stage,
    pub tool: Tool,
    pub version: String,
}

/// One stage's exact command line, as it was run (temporary paths and resolvers replaced).
#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct StageArgs {
    pub stage: Stage,
    pub tool: Tool,
    pub command: String,
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct ChunkRow {
    pub stage: Stage,
    pub seq: u32,
    pub hosts: u32,
    pub state: String,
    pub attempts: u32,
    /// Subdomains found, hosts resolved or responses, depending on the stage.
    pub out_count: u32,
    #[ts(type = "number | null")]
    pub finished_at: Option<i64>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct RunDetails {
    pub run: RunSummary,
    pub tools: Vec<ToolRow>,
    pub args: Vec<StageArgs>,
    pub chunks: Vec<ChunkRow>,
    /// The profile saved with the run, pretty-printed (RUN-02).
    pub profile_json: String,
    /// The program caps and headers the run used (ENG-10), or None.
    pub caps: Option<CapsView>,
}

/// One item dropped by a scope check (SCOPE-05).
#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct DropRow {
    #[ts(type = "number")]
    pub id: i64,
    pub value: String,
    pub stage: Stage,
    pub check: u8,
    pub reason: String,
    /// The rule that decided it, as entered. None when no in-scope rule matched, or the rule
    /// has since been removed (`rule_removed`).
    pub rule: Option<String>,
    pub rule_removed: bool,
    #[ts(type = "number")]
    pub at: i64,
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct DropPage {
    pub rows: Vec<DropRow>,
    /// Rows matching the stage filter.
    pub total: u32,
    /// Per stage, for the filter labels.
    pub by_stage: Vec<(Stage, u32)>,
}

#[derive(Debug, Clone, Copy, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum DropFilter {
    All,
    Enumerate,
    Resolve,
    Probe,
}

/// The reason in words, for the Dropped by scope table.
pub fn reason_text(stage: Stage, reason: &str, value: &str) -> String {
    match (reason, stage) {
        ("private_address", Stage::Probe) => "Address httpx reached is a private or local address".into(),
        ("private_address", _) => "Answer points to a private or local address".into(),
        ("dns_mismatch", _) => "Address httpx reached is not one of the addresses dnsx recorded for the host".into(),
        ("out_rule", Stage::Probe) if value.contains("(redirect from") => "Redirect target matches an out-of-scope rule".into(),
        ("out_rule", _) => "Hostname matches an out-of-scope rule".into(),
        ("ip_out_rule", Stage::Probe) => "Address httpx reached matches an out-of-scope rule".into(),
        ("ip_out_rule", _) => "Resolved IP matches an out-of-scope rule".into(),
        (_, Stage::Probe) if value.contains("(redirect from") => "Redirect target matches no in-scope rule".into(),
        (_, Stage::Probe) => "Address httpx reached matches no in-scope rule".into(),
        (_, Stage::Resolve) => "Resolved IPs match no in-scope rule".into(),
        _ => "Hostname matches no in-scope rule".into(),
    }
}

/// The command as shown to the user: an argument with a space (a program header such as
/// `X-Bug-Bounty: handle`) is in double quotes so the line reads as it was run.
fn command_line(tool: Tool, args: &[String]) -> String {
    let words: Vec<String> = args.iter().map(|a| if a.contains(' ') { format!("\"{a}\"") } else { a.clone() }).collect();
    format!("{} {}", tool.name(), words.join(" "))
}

impl RunDb {
    pub fn details(&self, run: i64) -> AppResult<Option<RunDetails>> {
        let Some(summary) = self.history()?.into_iter().find(|r| r.run_id == run) else { return Ok(None) };
        let mut tools = Vec::new();
        let mut args = Vec::new();
        {
            let mut st = self.conn.prepare("SELECT stage, tool_version, args FROM run_stage WHERE run_id = ?1")?;
            let rows: Vec<(String, String, String)> = st.query_map([run], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<_, _>>()?;
            for stage in [Stage::Enumerate, Stage::Resolve, Stage::Probe] {
                let Some((_, version, a)) = rows.iter().find(|(s, _, _)| s == stage.as_str()) else { continue };
                let list: Vec<String> =
                    serde_json::from_str(a).map_err(|e| AppError::new(ErrorCode::Db, format!("The saved arguments of run {run} are damaged: {e}")))?;
                if list.is_empty() {
                    continue;
                }
                tools.push(ToolRow { stage, tool: stage.tool(), version: version.clone() });
                args.push(StageArgs { stage, tool: stage.tool(), command: command_line(stage.tool(), &list) });
            }
        }
        let mut chunks = Vec::new();
        {
            let mut st = self.conn.prepare(
                "SELECT stage, seq, LENGTH(inputs) - LENGTH(REPLACE(inputs, char(10), '')) + (inputs <> ''),
                   state, attempts, out_count, finished_at, error
                 FROM run_chunk WHERE run_id = ?1 ORDER BY stage, seq",
            )?;
            let rows = st.query_map([run], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, Option<i64>>(6)?,
                    r.get::<_, Option<String>>(7)?,
                ))
            })?;
            for row in rows {
                let (stage, seq, hosts, state, attempts, out, finished_at, error) = row?;
                if let Some(stage) = Stage::parse(&stage) {
                    chunks.push(ChunkRow {
                        stage,
                        seq: seq as u32,
                        hosts: hosts.max(0) as u32,
                        state,
                        attempts: attempts.max(0) as u32,
                        out_count: out.max(0) as u32,
                        finished_at,
                        error,
                    });
                }
            }
        }
        let profile = self.profile_json(run)?;
        let caps = Profile::caps_of(&profile)?;
        let profile_json = serde_json::from_str::<serde_json::Value>(&profile).and_then(|v| serde_json::to_string_pretty(&v)).unwrap_or(profile);
        Ok(Some(RunDetails { run: summary, tools, args, chunks, profile_json, caps }))
    }

    pub fn set_chunk_out(&self, run: i64, stage: Stage, seq: u32, n: u32) -> AppResult<()> {
        self.conn.execute("UPDATE run_chunk SET out_count = ?4 WHERE run_id = ?1 AND stage = ?2 AND seq = ?3", params![run, stage.as_str(), seq, n])?;
        Ok(())
    }

    /// A page of the Dropped by scope list, newest first.
    pub fn drop_page(&self, run: i64, filter: DropFilter, offset: u32, limit: u32) -> AppResult<DropPage> {
        let stage = match filter {
            DropFilter::All => None,
            DropFilter::Enumerate => Some(Stage::Enumerate),
            DropFilter::Resolve => Some(Stage::Resolve),
            DropFilter::Probe => Some(Stage::Probe),
        };
        let s = stage.map(|s| s.as_str());
        let mut st = self.conn.prepare(
            "SELECT d.id, d.value, d.stage, d.reason, r.pattern, d.rule_id IS NOT NULL AND r.id IS NULL, d.at
             FROM scope_drop d LEFT JOIN scope_rule r ON r.id = d.rule_id
             WHERE d.run_id = ?1 AND (?2 IS NULL OR d.stage = ?2)
             ORDER BY d.id DESC LIMIT ?3 OFFSET ?4",
        )?;
        let rows = st
            .query_map(params![run, s, limit, offset], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, bool>(5)?,
                    r.get::<_, i64>(6)?,
                ))
            })?
            // A row that cannot be read is an error for the whole page, not a silently shorter list.
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .filter_map(|(id, value, stage, reason, rule, removed, at)| {
                let stage = Stage::parse(&stage)?;
                Some(DropRow { id, reason: reason_text(stage, &reason, &value), value, stage, check: stage.check(), rule, rule_removed: removed, at })
            })
            .collect();
        let total: i64 =
            self.conn.query_row("SELECT COUNT(*) FROM scope_drop WHERE run_id = ?1 AND (?2 IS NULL OR stage = ?2)", params![run, s], |r| r.get(0))?;
        let mut by_stage = Vec::new();
        let mut st = self.conn.prepare("SELECT stage, COUNT(*) FROM scope_drop WHERE run_id = ?1 GROUP BY stage")?;
        for row in st.query_map([run], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
            let (stage, n) = row?;
            if let Some(s) = Stage::parse(&stage) {
                by_stage.push((s, n as u32));
            }
        }
        Ok(DropPage { rows, total: total as u32, by_stage })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reasons_read_as_words() {
        assert_eq!(reason_text(Stage::Enumerate, "out_rule", "a.legacy.acme.example"), "Hostname matches an out-of-scope rule");
        assert_eq!(reason_text(Stage::Resolve, "ip_out_rule", "x → 203.0.113.201"), "Resolved IP matches an out-of-scope rule");
        assert_eq!(
            reason_text(Stage::Probe, "no_in_scope_match", "login.partner.example (redirect from https://a)"),
            "Redirect target matches no in-scope rule"
        );
    }
}
