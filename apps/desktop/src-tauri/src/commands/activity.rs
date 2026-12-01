//! 动态命令薄封装（业务逻辑位于 `seevon_application::activity`）。

use seevon_application::activity::{self, ActivityFeed, ActivityPoll};
use seevon_core::Result;
use tauri::State;

use crate::state::AppState;

#[tauri::command]
pub async fn jira_activity(state: State<'_, AppState>) -> Result<ActivityFeed> {
    Ok(activity::get_activity(&state.ctx))
}

#[tauri::command]
pub async fn jira_activity_poll(state: State<'_, AppState>) -> Result<ActivityPoll> {
    activity::poll_activity(&state.ctx).await
}

#[tauri::command]
pub async fn jira_activity_read(
    state: State<'_, AppState>,
    ids: Option<Vec<String>>,
) -> Result<ActivityFeed> {
    activity::mark_activity_read(&state.ctx, ids).await
}
