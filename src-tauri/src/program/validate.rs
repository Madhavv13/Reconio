//! Validation of the program profile (ENG-09, ENG-10). Every message says what is wrong and what
//! to do about it. A problem is returned as data with the field it belongs to, so the form can
//! mark that field, instead of as one error for the whole save.

use super::{Header, ProgramProfile, RateUnit};
use crate::pipeline::orchestrator::fmt_n;
use serde::Serialize;
use ts_rs::TS;

pub const RULES_MAX: usize = 50_000;
pub const HEADERS_MAX: usize = 10;
pub const VALUE_MAX: usize = 1_024;
const NAME_MAX: usize = 100;
const HANDLE_MAX: usize = 100;
const URL_MAX: usize = 2_048;
/// The most Settings allows for the httpx rate (§11.5). A cap can only lower it.
const RATE_MAX: u32 = 2_000;

/// Names a program may not ask for (ENG-10). `Host` could point a request at another host, and
/// authenticated probing is not in v1. Compared in lower case.
const REFUSED: [(&str, &str); 6] = [
    ("host", "It could send a request meant for one host to another."),
    ("authorization", "Reconio does not send credentials in this version."),
    ("cookie", "Reconio does not send credentials in this version."),
    ("proxy-authorization", "Reconio does not use a proxy in this version."),
    ("content-length", "The tool sets the request framing itself."),
    ("transfer-encoding", "The tool sets the request framing itself."),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ProgramField {
    Url,
    Handle,
    ScopeCopiedAt,
    Rules,
    RateCap,
    /// The list as a whole, for example too many headers.
    Headers,
    HeaderName,
    HeaderValue,
    UserAgent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
pub struct ProgramIssue {
    pub field: ProgramField,
    /// The header row, counting from 0 as the form lists them, for `HeaderName` and `HeaderValue`.
    pub index: Option<u32>,
    pub message: String,
}

fn issue(field: ProgramField, message: impl Into<String>) -> ProgramIssue {
    ProgramIssue { field, index: None, message: message.into() }
}

fn row_issue(field: ProgramField, index: usize, message: impl Into<String>) -> ProgramIssue {
    ProgramIssue { field, index: Some(index as u32), message: message.into() }
}

fn opt(s: &Option<String>) -> Option<String> {
    s.as_deref().map(str::trim).filter(|x| !x.is_empty()).map(str::to_string)
}

/// Trims every text, turns line breaks in the rules into `\n` and drops an empty cap unit.
/// Blank header rows stay, so issues keep the form's row numbers; `checked` removes them.
fn normalize(p: &ProgramProfile) -> ProgramProfile {
    ProgramProfile {
        platform: p.platform,
        url: opt(&p.url),
        handle: opt(&p.handle),
        scope_copied_at: opt(&p.scope_copied_at),
        rules: opt(&p.rules.as_ref().map(|r| r.replace("\r\n", "\n").replace('\r', "\n"))),
        rate_cap: p.rate_cap,
        rate_unit: if p.rate_cap.is_some() { p.rate_unit } else { RateUnit::Second },
        headers: p.headers.iter().map(|h| Header { name: h.name.trim().to_string(), value: h.value.trim().to_string() }).collect(),
        user_agent: opt(&p.user_agent),
    }
}

/// Checks the profile. On success returns it cleaned up, ready to store; otherwise every problem.
pub fn checked(input: &ProgramProfile) -> Result<ProgramProfile, Vec<ProgramIssue>> {
    let p = normalize(input);
    let mut issues = Vec::new();
    check_url(&p, &mut issues);
    check_handle(&p, &mut issues);
    check_date(&p, &mut issues);
    check_rules(&p, &mut issues);
    check_cap(&p, &mut issues);
    check_headers(&p, &mut issues);
    check_user_agent(&p, &mut issues);
    if !issues.is_empty() {
        return Err(issues);
    }
    let mut p = p;
    p.headers.retain(|h| !(h.name.is_empty() && h.value.is_empty()));
    Ok(p)
}

/// An address that may be opened in the browser: `http://` or `https://`, a host after it, and
/// no spaces or control characters. Nothing else reaches the system opener.
pub fn is_http_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    let rest = lower.strip_prefix("https://").or_else(|| lower.strip_prefix("http://"));
    rest.is_some_and(|r| !r.is_empty() && !r.starts_with('/')) && !url.chars().any(|c| c.is_control() || c.is_whitespace())
}

fn check_url(p: &ProgramProfile, out: &mut Vec<ProgramIssue>) {
    let Some(url) = &p.url else { return };
    if url.chars().count() > URL_MAX {
        out.push(issue(
            ProgramField::Url,
            format!("The program URL is longer than {} characters. Use the address of the program page.", fmt_n(URL_MAX as u64)),
        ));
    } else if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        out.push(issue(ProgramField::Url, "The program URL cannot contain spaces or line breaks."));
    } else if !is_http_url(url) {
        out.push(issue(ProgramField::Url, "The program URL must start with https:// or http://, followed by the host."));
    }
}

fn check_handle(p: &ProgramProfile, out: &mut Vec<ProgramIssue>) {
    let Some(h) = &p.handle else { return };
    if h.chars().count() > HANDLE_MAX {
        out.push(issue(ProgramField::Handle, format!("Your handle is longer than {HANDLE_MAX} characters. Enter the username as the platform shows it.")));
    } else if h.chars().any(char::is_control) {
        out.push(issue(ProgramField::Handle, "Your handle cannot contain line breaks or other control characters."));
    }
}

fn check_date(p: &ProgramProfile, out: &mut Vec<ProgramIssue>) {
    let Some(d) = &p.scope_copied_at else { return };
    if epoch_days(d).is_none() {
        out.push(issue(ProgramField::ScopeCopiedAt, format!("\"{d}\" is not a date. Enter it as YYYY-MM-DD, for example 2026-11-29.")));
    }
}

fn check_rules(p: &ProgramProfile, out: &mut Vec<ProgramIssue>) {
    let Some(r) = &p.rules else { return };
    let n = r.chars().count();
    if n > RULES_MAX {
        out.push(issue(
            ProgramField::Rules,
            format!(
                "The rules are {} characters. The limit is {}. Keep the parts that matter, such as rate limits and required headers, and link the rest in the program URL.",
                fmt_n(n as u64),
                fmt_n(RULES_MAX as u64)
            ),
        ));
    } else if r.chars().any(|c| c.is_control() && c != '\n' && c != '\t') {
        out.push(issue(ProgramField::Rules, "The rules contain control characters. Paste them again as plain text."));
    }
}

fn check_cap(p: &ProgramProfile, out: &mut Vec<ProgramIssue>) {
    let Some(cap) = p.rate_cap else { return };
    let (max, unit) = match p.rate_unit {
        RateUnit::Second => (RATE_MAX, "second"),
        RateUnit::Minute => (RATE_MAX * 60, "minute"),
    };
    if cap == 0 || cap > max {
        out.push(issue(
            ProgramField::RateCap,
            format!("The rate cap must be a whole number from 1 to {} requests per {unit}. Leave it empty for no cap.", fmt_n(max as u64)),
        ));
    }
}

/// A header name is an RFC 9110 token: letters, digits and ``!#$%&'*+-.^_`|~``.
fn is_token(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c))
}

/// A header value may hold a tab, but no line break, NUL or other control character.
fn has_control(s: &str) -> bool {
    s.chars().any(|c| c.is_control() && c != '\t')
}

fn check_headers(p: &ProgramProfile, out: &mut Vec<ProgramIssue>) {
    let used: Vec<(usize, &Header)> = p.headers.iter().enumerate().filter(|(_, h)| !(h.name.is_empty() && h.value.is_empty())).collect();
    if used.len() > HEADERS_MAX {
        out.push(issue(ProgramField::Headers, format!("Use at most {HEADERS_MAX} headers. Remove {}.", used.len() - HEADERS_MAX)));
    }
    let mut seen: Vec<String> = Vec::new();
    for (i, h) in used {
        let lower = h.name.to_ascii_lowercase();
        let name_problem = if h.name.is_empty() {
            Some("Enter a name for this header, or remove it.".to_string())
        } else if h.name.chars().count() > NAME_MAX {
            Some(format!("The header name is longer than {NAME_MAX} characters."))
        } else if !is_token(&h.name) {
            Some(format!(
                "\"{}\" is not a valid header name. Use letters, digits and these symbols only: ! # $ % & ' * + - . ^ _ ` | ~ (no spaces or colon).",
                h.name
            ))
        } else if h.name.starts_with('-') {
            Some("A header name cannot start with a hyphen.".to_string())
        } else if let Some((_, why)) = REFUSED.iter().find(|(n, _)| *n == lower) {
            Some(format!("{} is not allowed. {why}", h.name))
        } else if lower.starts_with("proxy-") {
            Some(format!("{} is not allowed. Reconio does not use a proxy in this version.", h.name))
        } else if lower == "user-agent" {
            Some("Set the User-Agent in the User-Agent field, not in the header list.".to_string())
        } else if seen.contains(&lower) {
            Some(format!("The {} header is listed twice. Keep one.", h.name))
        } else {
            None
        };
        if let Some(m) = name_problem {
            out.push(row_issue(ProgramField::HeaderName, i, m));
        } else {
            seen.push(lower);
        }
        let label = if h.name.is_empty() { "This header".to_string() } else { format!("The {} header", h.name) };
        if let Some(m) = value_problem(&label, &h.value, p.handle.as_deref()) {
            out.push(row_issue(ProgramField::HeaderValue, i, m));
        }
    }
}

fn check_user_agent(p: &ProgramProfile, out: &mut Vec<ProgramIssue>) {
    if let Some(ua) = &p.user_agent
        && let Some(m) = value_problem("The User-Agent", ua, p.handle.as_deref())
    {
        out.push(issue(ProgramField::UserAgent, m));
    }
}

/// What is wrong with a header value or User-Agent, measured as it will be sent: with
/// `{handle}` replaced when a handle is set.
fn value_problem(label: &str, value: &str, handle: Option<&str>) -> Option<String> {
    if value.is_empty() {
        return Some(format!("{label} needs a value."));
    }
    if has_control(value) {
        return Some(format!("{label} cannot contain line breaks, NUL or other control characters."));
    }
    let sent = handle.map_or_else(|| value.to_string(), |h| value.replace("{handle}", h));
    let n = sent.chars().count();
    (n > VALUE_MAX).then(|| format!("{label} is {} characters long once {{handle}} is replaced. The limit is {}.", fmt_n(n as u64), fmt_n(VALUE_MAX as u64)))
}

/// Days since 1970-01-01 for a `YYYY-MM-DD` date; None unless it is a real calendar date.
pub fn epoch_days(date: &str) -> Option<i64> {
    let b = date.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' || !b.iter().enumerate().all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit()) {
        return None;
    }
    let (y, m, d): (i64, i64, i64) = (date[..4].parse().ok()?, date[5..7].parse().ok()?, date[8..].parse().ok()?);
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let month_days = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if !(1..=12).contains(&m) || d < 1 || d > month_days[(m - 1) as usize] {
        return None;
    }
    // Days from the civil calendar (Howard Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}
