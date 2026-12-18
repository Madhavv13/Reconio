//! Program profile, caps and headers (PRD ENG-09, ENG-10). What an engagement records about the
//! program it is for: platform, URL, handle, when the scope was copied and the rules text, plus
//! what every run must follow: an httpx rate cap, headers and a User-Agent.
//!
//! It lives in `engagement.db` (`meta` keys and `program_header`, schema v3), so deleting the
//! engagement deletes it (ENG-06). It is never exported (§14).

mod rules;
mod validate;

pub use rules::{CapsView, ProgramRules, Rate};
pub use validate::{checked, is_http_url, ProgramField, ProgramIssue};

use crate::db;
use crate::error::{AppError, AppResult, ErrorCode};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// The Scope screen hints that the scope may have changed once the scope-copied date is older
/// than this many days (ENG-09, proposed, Q25).
pub const STALE_AFTER_DAYS: i64 = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum Platform {
    HackerOne,
    Bugcrowd,
    Intigriti,
    YesWeHack,
    /// A program the vendor runs itself, for example Microsoft MSRC.
    Vendor,
    Private,
    Pentest,
}

impl Platform {
    fn as_str(self) -> &'static str {
        match self {
            Platform::HackerOne => "hackerone",
            Platform::Bugcrowd => "bugcrowd",
            Platform::Intigriti => "intigriti",
            Platform::YesWeHack => "yeswehack",
            Platform::Vendor => "vendor",
            Platform::Private => "private",
            Platform::Pentest => "pentest",
        }
    }
    fn parse(s: &str) -> Option<Platform> {
        [Platform::HackerOne, Platform::Bugcrowd, Platform::Intigriti, Platform::YesWeHack, Platform::Vendor, Platform::Private, Platform::Pentest]
            .into_iter()
            .find(|p| p.as_str() == s)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum RateUnit {
    #[default]
    Second,
    Minute,
}

impl RateUnit {
    fn as_str(self) -> &'static str {
        match self {
            RateUnit::Second => "second",
            RateUnit::Minute => "minute",
        }
    }
}

/// One HTTP header, `Name: value`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Header {
    pub name: String,
    pub value: String,
}

/// Everything ENG-09 and ENG-10 record. Every field is optional.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ProgramProfile {
    pub platform: Option<Platform>,
    pub url: Option<String>,
    pub handle: Option<String>,
    /// `YYYY-MM-DD`.
    pub scope_copied_at: Option<String>,
    /// The program's rules, word for word. Shown as plain text, never as HTML or Markdown.
    pub rules: Option<String>,
    pub rate_cap: Option<u32>,
    pub rate_unit: RateUnit,
    pub headers: Vec<Header>,
    pub user_agent: Option<String>,
}

impl ProgramProfile {
    /// Nothing is recorded, so the Scope screen shows no program card.
    pub fn is_empty(&self) -> bool {
        *self == ProgramProfile::default()
    }
}

/// What the Program screens read: the profile and how old its scope-copied date is.
#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct ProgramView {
    pub profile: ProgramProfile,
    /// Anything is recorded: the Scope screen shows the program card.
    pub has_data: bool,
    #[ts(type = "number | null")]
    pub scope_age_days: Option<i64>,
    /// The scope-copied date is more than `STALE_AFTER_DAYS` old (day 61 on).
    pub scope_stale: bool,
    /// The rate cap and header count in one line, such as "httpx 10/s · 2 headers".
    pub limits: Option<String>,
}

pub fn view(profile: ProgramProfile, now: i64) -> ProgramView {
    let age = profile.scope_copied_at.as_deref().and_then(validate::epoch_days).map(|copied| now.div_euclid(86_400) - copied);
    ProgramView {
        has_data: !profile.is_empty(),
        scope_age_days: age,
        scope_stale: age.is_some_and(|d| d > STALE_AFTER_DAYS),
        limits: ProgramRules::limits_line(&profile),
        profile,
    }
}

/// The outcome of saving: the problems with the input (nothing was saved), or the saved profile.
#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct ProgramSaved {
    pub issues: Vec<ProgramIssue>,
    pub program: Option<ProgramView>,
}

const SCALARS: [&str; 8] =
    ["program_platform", "program_url", "program_handle", "scope_copied_at", "program_rules", "probe_rate_cap", "probe_rate_unit", "user_agent"];

pub fn load(c: &Connection) -> AppResult<ProgramProfile> {
    let get = |key: &str| -> AppResult<Option<String>> {
        Ok(c.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0)).optional()?)
    };
    let mut st = c.prepare("SELECT name, value FROM program_header ORDER BY position, id")?;
    let headers = st.query_map([], |r| Ok(Header { name: r.get(0)?, value: r.get(1)? }))?.collect::<Result<Vec<_>, _>>()?;
    Ok(ProgramProfile {
        platform: get("program_platform")?.as_deref().and_then(Platform::parse),
        url: get("program_url")?,
        handle: get("program_handle")?,
        scope_copied_at: get("scope_copied_at")?,
        rules: get("program_rules")?,
        rate_cap: get("probe_rate_cap")?.and_then(|v| v.parse().ok()),
        rate_unit: if get("probe_rate_unit")?.as_deref() == Some("minute") { RateUnit::Minute } else { RateUnit::Second },
        headers,
        user_agent: get("user_agent")?,
    })
}

/// Replaces the stored profile with `p`, which must have passed `checked`.
pub fn save(c: &mut Connection, p: &ProgramProfile) -> AppResult<()> {
    let values: [Option<String>; 8] = [
        p.platform.map(|x| x.as_str().to_string()),
        p.url.clone(),
        p.handle.clone(),
        p.scope_copied_at.clone(),
        p.rules.clone(),
        p.rate_cap.map(|n| n.to_string()),
        p.rate_cap.map(|_| p.rate_unit.as_str().to_string()),
        p.user_agent.clone(),
    ];
    let tx = c.transaction()?;
    for (key, value) in SCALARS.iter().zip(values) {
        match value {
            Some(v) => tx.execute("INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)", params![key, v])?,
            None => tx.execute("DELETE FROM meta WHERE key = ?1", [key])?,
        };
    }
    tx.execute("DELETE FROM program_header", [])?;
    for (i, h) in p.headers.iter().enumerate() {
        tx.execute("INSERT INTO program_header (name, value, position) VALUES (?1, ?2, ?3)", params![h.name, h.value, i as i64])?;
    }
    tx.commit()?;
    Ok(())
}

/// Validates and stores `input`. Problems come back as `issues`, one per field, and nothing is saved.
pub fn set(c: &mut Connection, input: &ProgramProfile) -> AppResult<ProgramSaved> {
    match checked(input) {
        Ok(p) => {
            save(c, &p)?;
            Ok(ProgramSaved { issues: Vec::new(), program: Some(view(p, db::now())) })
        }
        Err(issues) => Ok(ProgramSaved { issues, program: None }),
    }
}

/// The program page for "Open in browser". Read from the database, and only http or https.
pub fn page_url(p: &ProgramProfile) -> AppResult<String> {
    match p.url.as_deref() {
        None => Err(AppError::new(ErrorCode::NotFound, "No program page is set. Add the program URL in Engagement settings.")),
        Some(u) if is_http_url(u) => Ok(u.to_string()),
        Some(_) => Err(AppError::new(ErrorCode::Invalid, "Only http and https URLs can be opened in the browser.")),
    }
}

#[cfg(test)]
mod tests;
