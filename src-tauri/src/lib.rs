// Release builds abort on panic (Cargo.toml), so no code that runs from a command or the pipeline may
// panic: handle the error, or make the case impossible by type and say why. Tests may unwrap.
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo, clippy::unimplemented))]

pub mod commands;
pub mod crash;
pub mod db;
pub mod engagements;
pub mod error;
pub mod export;
pub mod keys;
pub mod keytest;
pub mod licenses;
pub mod limits;
pub mod pipeline;
pub mod privacy;
pub mod program;
pub mod resolvers;
pub mod results;
pub mod scope;
pub mod settings;
pub mod supervisor;
pub mod terms;
pub mod tools;
pub mod update;

use commands::{AppState, engagement, run as run_cmd, scope as scope_cmd, settings as settings_cmd, tools as tool_cmd, update as update_cmd};
use std::sync::Mutex;
use tauri::Manager;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    commands::system::mark_start();
    crash::install();
    tauri::Builder::default()
        // The opener is for Rust only (results_open_url, program_open_url, run_open_log, the reveal
        // commands). The webview is granted none of its commands (capabilities/default.json), so its
        // link-click script, which would call them, is left out.
        .plugin(tauri_plugin_opener::Builder::new().open_js_links_on_click(false).build())
        // Only Rust opens the save dialog (export_write): no capability gives the webview the plugin.
        .plugin(tauri_plugin_dialog::init())
        // Updates (UPD-01): groundwork, switched off. The plugin is registered so the Rust side can use
        // it, but no endpoint or key is set (src/privacy.rs), the webview is granted none of its
        // commands, and nothing connects until the founder sets both up and the user turns checks on.
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            let root = db::default_data_dir(app.path().data_dir()?);
            std::fs::create_dir_all(&root)?;
            crash::set_dir(&root);
            // The tools read config files from their home folder; give them an empty one (§9.3).
            supervisor::set_tool_home(&root.join("toolhome"));
            // Tool packs are looked up in <app data>/tools before the bundled sidecar (UPD-06).
            tools::set_data_dir(&root);
            // Keys from a run that was killed must not stay on disk (§15.1).
            pipeline::provider_config::clean_all(&root);
            // A database that cannot be opened or upgraded stops Reconio before any window shows, so
            // the reason is told in a message box (the data is untouched: see `db::migrate`).
            let store = engagements::Store::open(&root).unwrap_or_else(|e| crash::fatal("Reconio could not open its database", &e));
            // ENG-08: reopen the last engagement.
            let mut active = None;
            if let Some(id) = store.last_engagement()?
                && let Ok((e, edb)) = store.open_engagement(&id)
            {
                commands::set_title(app.handle(), Some(&e.name));
                active = Some(edb);
            }
            app.manage(AppState { store: Mutex::new(store), active: Mutex::new(active), runs: pipeline::RunManager::new() });
            app.manage(update_cmd::UpdaterState::default());
            // UPD-01: on launch and every 24 hours. Each pass is refused before it connects while the
            // switch is off or no update service is set up, which is the case in this build.
            update_cmd::spawn_auto_check(app.handle().clone());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            tool_cmd::tools_status,
            commands::system::system_prefs,
            commands::system::app_ready,
            engagement::engagement_list,
            engagement::engagement_active,
            engagement::engagement_create,
            engagement::engagement_open,
            engagement::engagement_update,
            engagement::engagement_delete,
            engagement::engagement_reveal_folder,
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
            settings_cmd::key_test,
            settings_cmd::data_info,
            settings_cmd::data_folder_reveal,
            settings_cmd::terms_get,
            settings_cmd::terms_accept,
            settings_cmd::privacy_destinations,
            settings_cmd::resolvers_test,
            settings_cmd::licenses_list,
            settings_cmd::keys_storage,
            settings_cmd::keys_use_session_only,
            update_cmd::update_status,
            update_cmd::update_check,
            update_cmd::update_install,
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
            commands::export::export_write,
            commands::results::results_copy,
            commands::results::saved_filter_list,
            commands::results::saved_filter_save,
            commands::results::saved_filter_delete,
            commands::results::ui_layout_get,
            commands::results::ui_layout_set
        ])
        .build(tauri::generate_context!())
        // Start-up only: nothing is open yet and there is no window to report to.
        .unwrap_or_else(|e| crash::fatal("could not start", &e))
        .run(|app, event| {
            // Quitting pauses active runs: every result is kept and the next launch can resume
            // them. If Reconio dies instead, the Job Object ends the tools and the run comes back
            // as interrupted (RUN-07).
            if let tauri::RunEvent::Exit = event {
                let state = app.state::<AppState>();
                let runs = state.runs.clone();
                tauri::async_runtime::block_on(runs.pause_all(std::time::Duration::from_secs(3)));
                // Close the open engagement, so its "open" marker goes: a marker left behind means an
                // unclean exit, and the next open checks the database (NFR-R3).
                *state.active() = None;
            }
        });
}
