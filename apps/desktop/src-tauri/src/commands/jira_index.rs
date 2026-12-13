//! 本机问题库命令薄封装与后台增量同步循环（业务逻辑位于 `seevon_application::jira_ops`）。

use std::time::Duration;

use seevon_application::jira_ops::{self, JiraIndexStatus, SimilarIssues, Viewed};
use seevon_core::Result;
use seevon_jira::index::{IndexQuery, IssueHit};
use tauri::{AppHandle, Manager, State};

use crate::state::AppState;

const SYNC_INTERVAL: Duration = Duration::from_secs(10 * 60);
const STARTUP_DELAY: Duration = Duration::from_secs(15);

#[tauri::command]
pub async fn jira_index_status(state: State<'_, AppState>) -> Result<JiraIndexStatus> {
    jira_ops::jira_index_status(&state.ctx).await
}

#[tauri::command]
pub fn jira_index_sync(state: State<'_, AppState>) {
    jira_ops::wake_jira_index(&state.ctx);
}

#[tauri::command]
pub async fn jira_index_rebuild(state: State<'_, AppState>) -> Result<JiraIndexStatus> {
    jira_ops::jira_index_rebuild(&state.ctx).await
}

#[tauri::command]
pub async fn jira_index_search(
    state: State<'_, AppState>,
    query: IndexQuery,
) -> Result<Vec<IssueHit>> {
    jira_ops::jira_index_search(&state.ctx, query).await
}

#[tauri::command]
pub async fn jira_similar_issues(
    state: State<'_, AppState>,
    key: String,
    summary: String,
    resolved_only: bool,
) -> Result<SimilarIssues> {
    jira_ops::jira_similar_issues(&state.ctx, &key, &summary, resolved_only).await
}

#[tauri::command]
pub async fn jira_viewed(state: State<'_, AppState>, keys: Vec<String>) -> Result<Viewed> {
    jira_ops::jira_viewed(&state.ctx, keys).await
}

#[tauri::command]
pub async fn jira_mark_viewed(
    state: State<'_, AppState>,
    key: String,
    updated: Option<String>,
) -> Result<Option<i64>> {
    jira_ops::jira_mark_viewed(&state.ctx, key, updated).await
}

pub async fn sync_loop(app: AppHandle) {
    tokio::time::sleep(STARTUP_DELAY).await;
    loop {
        let ctx = app.state::<AppState>().ctx.clone();
        if ctx.config().jira_tools.index_enabled && ctx.jira().is_ok() {
            let _ = jira_ops::sync_jira_index_once(&ctx).await;
        }
        let _ = tokio::time::timeout(SYNC_INTERVAL, ctx.jira_wake_notified()).await;
    }
}
