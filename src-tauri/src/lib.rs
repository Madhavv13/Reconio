pub mod commands;
pub mod db;
pub mod engagements;
pub mod error;
pub mod export;
pub mod keys;
pub mod pipeline;
pub mod program;
pub mod results;
pub mod scope;
pub mod settings;
pub mod supervisor;
pub mod tools;

use commands::{engagement, run as run_cmd, scope as scope_cmd, settings as settings_cmd, tools as tool_cmd, AppState};
use std::sync::Mutex;
use tauri::Manager;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        // Only Rust opens the save dialog (export_write): no capability gives the webview the plugin.
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let root = db::default_data_dir(app.path().data_dir()?);
            let store = engagements::Store::open(&root)?;
            // ENG-08: reopen the last engagement.
            let mut active = None;
            if let Some(id) = store.last_engagement()? {
                if let Ok((e, edb)) = store.open_engagement(&id) {
                    commands::set_title(app.handle(), Some(&e.name));
                    active = Some(edb);
                }
            }
            app.manage(AppState { store: Mutex::new(store), active: Mutex::new(active), runs: pipeline::RunManager::new() });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            tool_cmd::tools_status,
            tool_cmd::tool_version_stream,
            engagement::engagement_list,
            engagement::engagement_active,
            engagement::engagement_create,
            engagement::engagement_open,
            engagement::engagement_update,
            engagement::engagement_delete,
            scope_cmd::scope_list,
            scope_cmd::scope_parse_preview,
            scope_cmd::scope_apply,
            scope_cmd::scope_delete,
            scope_cmd::scope_test,
            scope_cmd::scope_import,
            settings_cmd::settings_get,
            settings_cmd::settings_set,
            settings_cmd::onboarding_done,
            settings_cmd::onboarding_complete,
            settings_cmd::keys_list,
            settings_cmd::keys_set,
            settings_cmd::keys_delete,
            settings_cmd::data_info,
            run_cmd::run_profiles,
            run_cmd::run_start,
            run_cmd::run_stop,
            run_cmd::run_pause,
            run_cmd::run_resume,
            run_cmd::run_chunk_retry,
            run_cmd::run_chunk_skip,
            run_cmd::run_details,
            run_cmd::run_drops,
            commands::thirdparty::third_party_list,
            commands::thirdparty::third_party_decide,
            commands::thirdparty::third_party_forget,
            commands::thirdparty::third_party_policy_get,
            commands::thirdparty::third_party_policy_set,
            run_cmd::run_current,
            run_cmd::run_history,
            run_cmd::run_log_tail,
            run_cmd::run_open_log,
            commands::results::results_query,
            commands::results::results_counts,
            commands::results::filter_parse,
            commands::results::results_host,
            commands::results::results_open_url,
            commands::program::program_get,
            commands::program::program_check,
            commands::program::program_set,
            commands::program::program_open_url,
            commands::export::export_preview,
            commands::export::export_clipboard,
            commands::export::export_write
        ])
        .build(tauri::generate_context!())
        .expect("error while building Reconio")
        .run(|app, event| {
            // Quitting pauses active runs: every result is kept and the next launch can resume
            // them. If Reconio dies instead, the Job Object ends the tools and the run comes back
            // as interrupted (RUN-07).
            if let tauri::RunEvent::Exit = event {
                let runs = app.state::<AppState>().runs.clone();
                tauri::async_runtime::block_on(runs.pause_all(std::time::Duration::from_secs(3)));
            }
        });
}
