//! Settings, API keys, onboarding and data-folder commands (SET-01 to SET-09, ONB-01).

use super::{AppState, Result, reveal};
use crate::engagements::folder_size;
use crate::error::{AppError, ErrorCode};
use crate::keys::{self, KeyStatus, KeyStorage};
use crate::keytest::{self, KeyTestResult};
use crate::licenses::ToolLicense;
use crate::privacy::{self, DestinationView};
use crate::resolvers::{self, ResolverResult};
use crate::settings::Settings;
use crate::terms::{self, TermsView};
use serde::Serialize;
use tauri::State;
use ts_rs::TS;

#[tauri::command]
pub fn settings_get(state: State<'_, AppState>) -> Result<Settings> {
    state.store().settings()
}

#[tauri::command]
pub fn settings_set(state: State<'_, AppState>, settings: Settings) -> Result<Settings> {
    let saved = state.store().save_settings(settings)?;
    // RUN-08: a higher limit lets queued runs start now.
    state.runs.set_limit(saved.performance.runs_at_once);
    Ok(saved)
}

/// ONB-01: onboarding shows until it is completed once.
#[tauri::command]
pub fn onboarding_done(state: State<'_, AppState>) -> Result<bool> {
    Ok(state.store().setting("onboarding_done")?.is_some())
}

#[tauri::command]
pub fn onboarding_complete(state: State<'_, AppState>) -> Result<()> {
    state.store().set_setting("onboarding_done", &crate::db::now().to_string())
}

/// PRD 15.3: the Terms of Service and Acceptable Use Policy, and whether this user must accept them.
#[tauri::command]
pub fn terms_get(state: State<'_, AppState>) -> TermsView {
    terms::view(&state.store())
}

/// Records acceptance of the version the user was shown.
#[tauri::command]
pub fn terms_accept(state: State<'_, AppState>, version: String) -> Result<TermsView> {
    crate::limits::text_chars("The version", &version, 64)?;
    terms::accept(&state.store(), &version)
}

/// SET-08: every network destination other than recon traffic, built from one table in Rust, with
/// the state each has under the saved switches.
#[tauri::command]
pub fn privacy_destinations(state: State<'_, AppState>) -> Result<Vec<DestinationView>> {
    Ok(privacy::destinations(&state.store().settings()?.privacy))
}

/// SET-04: asks each resolver one DNS question, so Settings can drop the ones that do not answer.
/// Runs only when the user presses Test resolvers.
#[tauri::command]
pub async fn resolvers_test(resolvers: Vec<String>) -> Result<Vec<ResolverResult>> {
    resolvers::test(&resolvers).await
}

/// SET-09: the licenses of the bundled tools.
#[tauri::command]
pub fn licenses_list() -> Vec<ToolLicense> {
    crate::licenses::all()
}

/// SET-01, SET-02: where keys are kept now, and whether session-only keys can be chosen.
#[tauri::command]
pub fn keys_storage() -> KeyStorage {
    keys::storage()
}

/// SET-02: the user chose to keep keys in memory for this session because there is no keychain.
#[tauri::command]
pub fn keys_use_session_only() -> Result<KeyStorage> {
    keys::use_session_only()
}

#[tauri::command]
pub fn keys_list() -> Result<Vec<KeyStatus>> {
    keys::list()
}

#[tauri::command]
pub fn keys_set(source: String, value: String) -> Result<KeyStatus> {
    keys::set(&source, &value)
}

#[tauri::command]
pub fn keys_delete(source: String) -> Result<()> {
    keys::delete(&source)
}

/// SET-01: asks the key's own source whether it accepts the saved key, through the bundled subfinder
/// and only when the user presses Test. The key stays in the core; the webview gets a verdict.
/// Refused while a run is making requests: the run and the test would share the provider's rate limit,
/// and a throttled answer would be read as a verdict on the key.
#[tauri::command]
pub async fn key_test(state: State<'_, AppState>, source: String) -> Result<KeyTestResult> {
    crate::limits::text_chars("The source", &source, crate::limits::SOURCE_ID_MAX)?;
    if state.runs.uses_providers() {
        return Err(AppError::new(
            ErrorCode::Busy,
            "A run is using the passive sources right now. Wait for it to pause or finish, then test the key: both use the same provider rate limit.",
        ));
    }
    let root = state.store().root().to_path_buf();
    keytest::run(&root, &source).await
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct EngagementStorage {
    pub id: String,
    pub name: String,
    #[ts(type = "number")]
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct DataInfo {
    pub folder: String,
    pub engagements: Vec<EngagementStorage>,
}

/// SET-07: the data folder and the storage each engagement uses.
#[tauri::command]
pub async fn data_info(state: State<'_, AppState>) -> Result<DataInfo> {
    let st = state.inner().clone();
    super::blocking(move || {
        // Copy the list and the folders under the lock, then let go before walking the disk.
        let (root, listed) = {
            let store = st.store();
            (store.root().display().to_string(), store.list()?.into_iter().map(|e| (store.folder(&e.id), e)).collect::<Vec<_>>())
        };
        let engagements = listed.into_iter().map(|(folder, e)| EngagementStorage { size_bytes: folder_size(&folder), id: e.id, name: e.name }).collect();
        Ok(DataInfo { folder: root, engagements })
    })
    .await
}

/// SET-07: shows the data folder in the file manager, selecting `app.db` so the folder opens.
#[tauri::command]
pub fn data_folder_reveal(state: State<'_, AppState>) -> Result<()> {
    reveal(&state.store().root().join("app.db"))
}
