//! Jira 本机增强配置与到期/停滞提醒命令薄封装（业务逻辑位于 `seevon_application::jira_ops`）。

use seevon_application::jira_ops::{self, ReminderIssueChange, Reminders};
use seevon_core::Result;
use seevon_core::config::JiraToolsConfig;
use tauri::State;

use crate::state::AppState;

#[tauri::command]
pub fn jira_tools_settings(state: State<'_, AppState>) -> JiraToolsConfig {
    state.config().jira_tools
}

#[tauri::command]
pub async fn jira_save_tools_settings(
    state: State<'_, AppState>,
    settings: JiraToolsConfig,
) -> Result<JiraToolsConfig> {
    jira_ops::save_jira_tools_settings(&state.ctx, settings).await
}

#[tauri::command]
pub async fn jira_reminders(
    state: State<'_, AppState>,
    changes: Option<Vec<ReminderIssueChange>>,
) -> Result<Reminders> {
    jira_ops::jira_reminders(&state.ctx, changes).await
}
