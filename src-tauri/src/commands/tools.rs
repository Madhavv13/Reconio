//! Typed IPC commands (PRD §9.4). The webview never passes raw arguments to a tool;
//! it names an action and the core builds the arguments itself (§9.2).

use crate::tools::{self, ToolStatus};

/// The tool check (ONB-02) for every bundled tool.
#[tauri::command]
pub async fn tools_status() -> Vec<ToolStatus> {
    tools::check_all().await
}
