//! Third-party host commands (SCOPE-11, PRD §9.4) and the engagement's third-party policy.

use super::{AppState, Result, WindowEvents, blocking};
use crate::limits;
use crate::pipeline::store::RunDb;
use crate::pipeline::thirdparty::{HostChoice, ProviderChoice, ThirdPartyView, TpPolicy};
use std::sync::Arc;
use tauri::{AppHandle, State};

/// The review list of the run going on, or else of the last run.
#[tauri::command]
pub async fn third_party_list(state: State<'_, AppState>) -> Result<ThirdPartyView> {
    let st = state.inner().clone();
    blocking(move || {
        let (id, folder) = st.active_folder()?;
        let db = RunDb::open(&folder)?;
        let run = match st.runs.view(&id) {
            Some(v) => Some(v.run_id),
            None => db.last_run_id()?,
        };
        db.third_party_view(run)
    })
    .await
}

/// Probe or Skip, per host or per provider, optionally remembered for the engagement.
/// Returns the hosts that will be probed.
#[tauri::command]
pub async fn third_party_decide(
    app: AppHandle,
    state: State<'_, AppState>,
    hosts: Vec<HostChoice>,
    providers: Vec<ProviderChoice>,
    remember: bool,
) -> Result<Vec<String>> {
    limits::count("The host list", hosts.len(), limits::DECISIONS_MAX)?;
    limits::count("The provider list", providers.len(), limits::DECISIONS_MAX)?;
    for h in &hosts {
        limits::text_chars("A host", &h.host, limits::HOST_MAX)?;
    }
    for p in &providers {
        limits::text_chars("A provider", &p.provider, limits::HOST_MAX)?;
    }
    // A Probe choice on a finished run reopens it, so it needs the same acceptance as a start.
    let terms = crate::pipeline::manager::TermsAccepted::check(&state.store())?;
    let (id, folder) = state.writable_folder()?;
    let settings = state.store().settings()?;
    state.runs.decide(id, folder, settings, None, hosts, providers, remember, Arc::new(WindowEvents(app)), terms).await
}

#[tauri::command]
pub async fn third_party_forget(state: State<'_, AppState>, id: i64) -> Result<()> {
    let st = state.inner().clone();
    blocking(move || {
        let (_, folder) = st.writable_folder()?;
        RunDb::open(&folder)?.forget(id)
    })
    .await
}

#[tauri::command]
pub async fn third_party_policy_get(state: State<'_, AppState>) -> Result<TpPolicy> {
    let st = state.inner().clone();
    blocking(move || {
        let (_, folder) = st.active_folder()?;
        RunDb::open(&folder)?.tp_policy()
    })
    .await
}

/// Applies from the next run; a run going on keeps the policy it started with.
#[tauri::command]
pub async fn third_party_policy_set(state: State<'_, AppState>, policy: TpPolicy) -> Result<TpPolicy> {
    let st = state.inner().clone();
    blocking(move || {
        let (_, folder) = st.writable_folder()?;
        let db = RunDb::open(&folder)?;
        db.set_tp_policy(policy)?;
        db.tp_policy()
    })
    .await
}
