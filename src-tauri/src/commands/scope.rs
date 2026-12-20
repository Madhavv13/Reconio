//! Scope commands (SCOPE-01 to SCOPE-03, SCOPE-08, SCOPE-09, SCOPE-12).

use super::{AppState, Result, blocking, with_db, with_writable_db};
use crate::engagements::{self, Attestation};
use crate::error::{AppError, ErrorCode};
use crate::limits;
use crate::scope::normalize::parse_target;
use crate::scope::parse::{self, ImportResult, Preview};
use crate::scope::roots::{self, RunBlock};
use crate::scope::{Decision, Effect, Matcher, Rule};
use serde::Serialize;
use tauri::State;
use ts_rs::TS;

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct ScopeView {
    pub rules: Vec<Rule>,
    /// Root domains a run would enumerate (§12.5).
    pub roots: Vec<String>,
    /// Why a run cannot start with this scope, if it cannot (SCOPE-08).
    pub block: Option<RunBlock>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct ApplyResult {
    pub added: u32,
    /// Stored hosts this change hid because it put them out of scope (SCOPE-07).
    pub newly_hidden: u32,
    /// Stored hosts that were hidden and are in scope again.
    pub shown_again: u32,
    /// Stored hosts hidden by scope now, in all. Views, counts, copy and export leave them out.
    pub hidden: u32,
    /// Set when the authorization was confirmed again (ENG-03).
    pub attestation: Option<Attestation>,
}

#[tauri::command]
pub async fn scope_list(state: State<'_, AppState>) -> Result<ScopeView> {
    with_db(&state, |c| {
        let rules = engagements::load_rules(c)?;
        let (roots, block) = match roots::check_runnable(&rules) {
            Ok(r) => (r, None),
            Err(b) => (roots::root_domains(&rules), Some(b)),
        };
        Ok(ScopeView { rules, roots, block })
    })
    .await
}

/// Preview for the Scope screen (against the open engagement's rules) or, with `fresh`,
/// for the New engagement screen (against no rules).
#[tauri::command]
pub async fn scope_parse_preview(state: State<'_, AppState>, in_text: String, out_text: String, fresh: bool) -> Result<Preview> {
    limits::scope_text(&in_text, &out_text)?;
    // Parsing up to 2 MB of text is CPU work: off the UI thread too.
    let st = state.inner().clone();
    blocking(move || {
        let existing = match st.active_folder() {
            Ok((_, folder)) if !fresh => engagements::load_rules(&crate::pipeline::store::RunDb::open(&folder)?.conn)?,
            _ => Vec::new(),
        };
        Ok(parse::preview(&in_text, &out_text, &existing))
    })
    .await
}

/// Saves every valid rule from the two boxes; invalid lines are skipped. Adding an in-scope
/// rule needs `reconfirm` (the user confirmed authorization again, ENG-03).
#[tauri::command]
pub async fn scope_apply(state: State<'_, AppState>, in_text: String, out_text: String, note: Option<String>, reconfirm: bool) -> Result<ApplyResult> {
    limits::scope_text(&in_text, &out_text)?;
    if let Some(n) = &note {
        limits::text_chars("The note", n, limits::RULE_NOTE_MAX)?;
    }
    with_writable_db(&state, move |c| {
        let p = parse::preview(&in_text, &out_text, &engagements::load_rules(c)?);
        let note = note.map(|n| n.trim().to_string()).filter(|n| !n.is_empty());
        let new: Vec<Rule> = p.rules.iter().filter(|r| !r.existing).map(|r| Rule { note: note.clone(), ..r.to_rule() }).collect();
        let adds_in = new.iter().any(|r| r.effect == Effect::In);
        if adds_in && !reconfirm {
            return Err(AppError::new(
                ErrorCode::AttestationRequired,
                "Adding in-scope rules widens what Reconio may test. Confirm that you are authorized to test them.",
            ));
        }
        let attestation = if adds_in { Some(engagements::set_attestation(c, &engagements::os_user())?) } else { None };
        // The rules and the hosts they hide or show again change together (SCOPE-07).
        let change = engagements::scope_add(c, &new)?;
        Ok(ApplyResult {
            added: change.added as u32,
            newly_hidden: change.impact.newly_hidden,
            shown_again: change.impact.shown_again,
            hidden: change.impact.hidden,
            attestation,
        })
    })
    .await
}

/// Removes a rule. Hosts the rule had put out of scope come back; hosts the remaining rules put
/// out of scope are hidden (SCOPE-07).
#[tauri::command]
pub async fn scope_delete(state: State<'_, AppState>, id: i64) -> Result<ApplyResult> {
    with_writable_db(&state, move |c| {
        let change = engagements::scope_delete(c, id)?;
        Ok(ApplyResult {
            added: 0,
            newly_hidden: change.impact.newly_hidden,
            shown_again: change.impact.shown_again,
            hidden: change.impact.hidden,
            attestation: None,
        })
    })
    .await
}

/// The scope test box (SCOPE-09): the same matcher the pipeline uses. A hostname gets the
/// check-2 decision, so a host that only IP rules could bring in shows as pending.
#[tauri::command]
pub async fn scope_test(state: State<'_, AppState>, input: String) -> Result<Decision> {
    limits::text_chars("The host", &input, limits::SHORT_INPUT_MAX)?;
    let target = parse_target(&input).map_err(|m| AppError::new(ErrorCode::Invalid, m))?;
    with_db(&state, move |c| {
        let m = Matcher::new(&engagements::load_rules(c)?);
        Ok(match (target.host, target.ip) {
            (Some(h), _) => m.decide_host(&h),
            (None, Some(ip)) => m.decide(None, &[ip]),
            (None, None) => return Err(AppError::new(ErrorCode::Invalid, "Enter a host, URL or IP")),
        })
    })
    .await
}

/// SCOPE-03: turns a chosen file into the two boxes' text; the normal preview runs on it.
#[tauri::command]
pub async fn scope_import(text: String, file_name: String, list: Effect) -> Result<ImportResult> {
    limits::scope_text(&text, "")?;
    limits::text_chars("The file name", &file_name, limits::FILE_NAME_MAX)?;
    // Reading a 2 MB file into boxes is CPU work, so it is off the UI thread. Nothing is saved here:
    // the rules are saved, and hosts hidden or shown, when the boxes are applied (`scope_apply`).
    blocking(move || Ok(parse::import_file(&text, &file_name, list))).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_import_over_the_limit_is_refused() {
        let big = "a.example\n".repeat(crate::limits::SCOPE_TEXT_MAX / 10 + 1);
        let run = |text: String, name: String| tauri::async_runtime::block_on(scope_import(text, name, Effect::In));
        let e = run(big, "scope.txt".into()).unwrap_err();
        assert_eq!(e.code, ErrorCode::TooLarge);
        assert!(e.message.contains("limit is 2 MB"), "{}", e.message);
        assert_eq!(run("a.example".into(), "x".repeat(300)).unwrap_err().code, ErrorCode::TooLarge);
        assert_eq!(run("a.example\n".into(), "scope.txt".into()).unwrap().in_text, "a.example\n");
    }
}
