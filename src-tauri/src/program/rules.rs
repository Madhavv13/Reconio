//! What a run follows (ENG-10): the program's rate cap and headers with `{handle}` filled in,
//! saved with the run's profile so Resume sends the same values and run details can list them.

use super::validate::checked;
use super::{Header, ProgramProfile, RateUnit};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgramRules {
    pub rate_cap: Option<u32>,
    pub rate_unit: RateUnit,
    /// Sent with every httpx request, in order: the User-Agent first, then the program's headers.
    pub headers: Vec<Header>,
}

/// The httpx request rate a run uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rate {
    PerSecond(u32),
    PerMinute(u32),
}

impl Rate {
    /// The httpx flag and its value (`-rl` per second, `-rlm` per minute).
    pub fn flags(self) -> [String; 2] {
        match self {
            Rate::PerSecond(n) => ["-rl".into(), n.to_string()],
            Rate::PerMinute(n) => ["-rlm".into(), n.to_string()],
        }
    }

    pub fn label(self) -> String {
        match self {
            Rate::PerSecond(0) => "no limit".into(),
            Rate::PerSecond(n) => format!("{n}/s"),
            Rate::PerMinute(n) => format!("{n}/min"),
        }
    }
}

/// What the pipeline bar and run details show: the line "Program caps applied: <line>", the rate
/// actually used and the headers actually sent (RUN-11).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
pub struct CapsView {
    pub line: String,
    pub rate: String,
    /// The rate in words: the profile's rate, the cap, and that the lower one is used.
    pub rate_note: String,
    pub headers: Vec<Header>,
}

impl ProgramRules {
    /// Fills in `{handle}`. Fails with a message for the user when a value uses `{handle}` and no
    /// handle is set, naming the header, or when the stored profile is no longer valid.
    pub fn resolve(profile: &ProgramProfile) -> Result<ProgramRules, String> {
        let p = checked(profile).map_err(|issues| {
            format!("The program settings are not valid: {} Fix them in Engagement settings, under Program, then start the run.", issues[0].message)
        })?;
        let fill = |what: String, value: &str| -> Result<String, String> {
            if !value.contains("{handle}") {
                return Ok(value.to_string());
            }
            let handle = p.handle.as_deref().ok_or_else(|| {
                format!("{what} uses {{handle}}, but no handle is set. Add your handle in Engagement settings, under Program, then start the run.")
            })?;
            Ok(value.replace("{handle}", handle))
        };
        let mut headers = Vec::new();
        if let Some(ua) = &p.user_agent {
            headers.push(Header { name: "User-Agent".into(), value: fill("The User-Agent".into(), ua)? });
        }
        for h in &p.headers {
            headers.push(Header { name: h.name.clone(), value: fill(format!("The header {}", h.name), &h.value)? });
        }
        Ok(ProgramRules { rate_cap: p.rate_cap, rate_unit: p.rate_unit, headers })
    }

    /// The caps line for a stored profile, as the Scope card shows it. It counts headers and
    /// reads no values, so it needs no handle.
    pub fn limits_line(profile: &ProgramProfile) -> Option<String> {
        let ua = profile.user_agent.iter().map(|v| Header { name: "User-Agent".into(), value: v.clone() });
        let headers = ua.chain(profile.headers.iter().cloned()).collect();
        ProgramRules { rate_cap: profile.rate_cap, rate_unit: profile.rate_unit, headers }.caps(0).map(|c| c.line)
    }

    /// The httpx rate: the lower of the profile's rate and the cap, never higher than the
    /// profile's (ENG-10). A per-minute cap is compared per second, and becomes `-rlm` only when
    /// it is the lower one, so one run never passes two rate flags. 0 means the profile has no limit.
    pub fn rate(&self, profile_rate: u32) -> Rate {
        match (self.rate_cap, self.rate_unit) {
            (Some(cap), RateUnit::Second) => Rate::PerSecond(if profile_rate == 0 { cap } else { profile_rate.min(cap) }),
            (Some(cap), RateUnit::Minute) if profile_rate == 0 || cap < profile_rate.saturating_mul(60) => Rate::PerMinute(cap),
            _ => Rate::PerSecond(profile_rate),
        }
    }

    pub fn has_user_agent(&self) -> bool {
        self.headers.iter().any(|h| h.name.eq_ignore_ascii_case("user-agent"))
    }

    /// None when no cap and no header is set.
    pub fn caps(&self, profile_rate: u32) -> Option<CapsView> {
        if self.rate_cap.is_none() && self.headers.is_empty() {
            return None;
        }
        let rate = self.rate(profile_rate).label();
        let rate_note = match self.rate_cap {
            Some(cap) => {
                let cap = match self.rate_unit {
                    RateUnit::Second => Rate::PerSecond(cap),
                    RateUnit::Minute => Rate::PerMinute(cap),
                };
                format!("{rate} (profile {}, program cap {}). The lower one is used.", Rate::PerSecond(profile_rate).label(), cap.label())
            }
            None => format!("{rate} (the profile's rate, no program cap)"),
        };
        let mut parts = Vec::new();
        if self.rate_cap.is_some() {
            parts.push(format!("httpx {rate}"));
        }
        if !self.headers.is_empty() {
            parts.push(format!("{} header{}", self.headers.len(), if self.headers.len() == 1 { "" } else { "s" }));
        }
        Some(CapsView { line: parts.join(" \u{b7} "), rate, rate_note, headers: self.headers.clone() })
    }
}
