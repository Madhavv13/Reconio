//! Engagement commands (ENG-01 to ENG-06). Each one runs on the blocking pool: opening an engagement
//! checks and upgrades a database, and a delete removes a folder, neither of which belongs on the
//! UI thread. No lock is held while the slow part runs.

use super::{AppState, Result, blocking, reveal, set_title};
use crate::engagements::{Attestation, Engagement, EngagementDb, Integrity, NewEngagement, folder_size};
use serde::Serialize;
use std::path::Path;
use tauri::{AppHandle, State};
use ts_rs::TS;

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct ActiveEngagement {
    pub engagement: Engagement,
    pub attestation: Option<Attestation>,
    /// The engagement's folder on disk, and its size (Engagement settings, Storage).
    pub folder: String,
    #[ts(type = "number")]
    pub size_bytes: u64,
    /// Number of scope rules, for the sidebar count.
    pub rule_count: u32,
    /// Set when the database failed its integrity check after an unclean exit and is open
    /// read-only (NFR-R3). The UI shows a notice on every engagement screen.
    pub integrity: Option<Integrity>,
}

/// What an open engagement says about itself, read from its database. This needs the database
/// and no more; the folder's size is measured after, without any lock.
struct Summary {
    attestation: Option<Attestation>,
    rule_count: u32,
    integrity: Option<Integrity>,
}

fn summary(edb: &EngagementDb) -> Result<Summary> {
    let damaged = edb.integrity().cloned();
    // A damaged database may not answer these; the notice is what the user needs then.
    let attestation = match edb.attestation() {
        Err(_) if damaged.is_some() => None,
        r => r?,
    };
    let rule_count = match edb.scope_list() {
        Err(_) if damaged.is_some() => 0,
        r => r?.len() as u32,
    };
    Ok(Summary { attestation, rule_count, integrity: damaged })
}

fn view(engagement: Engagement, folder: &Path, s: Summary) -> ActiveEngagement {
    ActiveEngagement {
        attestation: s.attestation,
        size_bytes: folder_size(folder),
        rule_count: s.rule_count,
        folder: folder.display().to_string(),
        integrity: s.integrity,
        engagement,
    }
}

/// Opens an engagement and makes it the active one. The new database is opened first, with no lock
/// held; only when that works does it replace the current one, so a failed open leaves the
/// current engagement open (ENG-02).
async fn open(app: &AppHandle, state: &AppState, id: &str) -> Result<ActiveEngagement> {
    let st = state.clone();
    let id = id.to_string();
    let (v, edb) = blocking(move || {
        let folder = {
            let store = st.store();
            store.get(&id)?;
            store.folder(&id)
        };
        let edb = EngagementDb::open(&folder, &id)?;
        let engagement = {
            let store = st.store();
            store.mark_opened(&id)?;
            store.get(&id)?
        };
        let s = summary(&edb)?;
        Ok((view(engagement, &folder, s), edb))
    })
    .await?;
    set_title(app, Some(&v.engagement.name));
    // Swap, then let the old one go outside the lock. A run may still be writing in its folder.
    let old = state.active().replace(edb);
    if let Some(old) = old {
        let run_active = state.runs.is_active(&old.id);
        old.close(run_active);
    }
    Ok(v)
}

#[tauri::command]
pub async fn engagement_list(state: State<'_, AppState>) -> Result<Vec<Engagement>> {
    super::with_store(&state, |s| s.list()).await
}

#[tauri::command]
pub async fn engagement_active(state: State<'_, AppState>) -> Result<Option<ActiveEngagement>> {
    let st = state.inner().clone();
    blocking(move || {
        // Lock order: store, then active. Both are let go before the folder is measured.
        let (engagement, folder, s) = {
            let store = st.store();
            let active = st.active();
            let Some(edb) = active.as_ref() else { return Ok(None) };
            (store.get(&edb.id)?, store.folder(&edb.id), summary(edb)?)
        };
        Ok(Some(view(engagement, &folder, s)))
    })
    .await
}

#[tauri::command]
pub async fn engagement_create(app: AppHandle, state: State<'_, AppState>, input: NewEngagement) -> Result<ActiveEngagement> {
    let st = state.inner().clone();
    let created = blocking(move || st.store().create(input)).await?;
    open(&app, &state, &created.id).await
}

#[tauri::command]
pub async fn engagement_open(app: AppHandle, state: State<'_, AppState>, id: String) -> Result<ActiveEngagement> {
    open(&app, &state, &id).await
}

#[tauri::command]
pub async fn engagement_update(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    name: String,
    client: Option<String>,
    notes: Option<String>,
) -> Result<Engagement> {
    let st = state.inner().clone();
    let (e, is_active) = blocking(move || {
        let e = st.store().update(&id, &name, client, notes)?;
        let is_active = st.active().as_ref().is_some_and(|a| a.id == id);
        Ok((e, is_active))
    })
    .await?;
    if is_active {
        set_title(&app, Some(&e.name));
    }
    Ok(e)
}

/// ENG-06. Closes the engagement first if it is open, so its files can be removed. The store lock is
/// held from the check that no run is active until the delete is done, so a run cannot start in
/// between (`run_start` takes the same lock to find its folder).
#[tauri::command]
pub async fn engagement_delete(app: AppHandle, state: State<'_, AppState>, id: String, typed_name: String) -> Result<()> {
    let st = state.inner().clone();
    let was_active = blocking(move || {
        let store = st.store();
        if st.runs.is_active(&id) {
            return Err(crate::error::AppError::new(
                crate::error::ErrorCode::RunBlocked,
                "A run is active in this engagement. Stop it before you delete the engagement.",
            ));
        }
        // Check the name before anything is closed: a wrong name changes nothing.
        store.confirm_delete(&id, &typed_name)?;
        let open = {
            let mut active = st.active();
            if active.as_ref().is_some_and(|a| a.id == id) { active.take() } else { None }
        };
        let was_active = open.is_some();
        if let Some(edb) = open {
            edb.close(false);
        }
        store.delete(&id, &typed_name)?;
        Ok(was_active)
    })
    .await?;
    if was_active {
        set_title(&app, None);
    }
    Ok(())
}

/// Shows an engagement's folder in the file manager. The id must name a saved engagement, so the
/// path is always one Reconio created.
#[tauri::command]
pub async fn engagement_reveal_folder(state: State<'_, AppState>, id: String) -> Result<()> {
    let st = state.inner().clone();
    blocking(move || {
        let (folder, db) = {
            let store = st.store();
            store.get(&id)?;
            let folder = store.folder(&id);
            let db = folder.join("engagement.db");
            (folder, db)
        };
        reveal(if db.is_file() { &db } else { &folder })
    })
    .await
}
