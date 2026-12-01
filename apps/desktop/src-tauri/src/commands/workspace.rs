//! 工作空间命令薄封装与后台同步循环（业务逻辑位于 `seevon_application::workspace_ops` 与 `wiki_ops`）。

use std::time::Duration;

use seevon_application::wiki_ops::{self, Published};
use seevon_application::workspace_ops::{self, TagCount, WorkspaceSettings};
use seevon_core::Result;
use seevon_workspace::{
    AssetMeta, Backlink, Doc, DocInput, DocSummary, JiraTodoSync, SearchHit, SyncReport, Todo,
    TodoInput,
};
use tauri::{AppHandle, Manager, State};

use crate::state::AppState;

const SYNC_INTERVAL: Duration = Duration::from_secs(60);

#[tauri::command]
pub async fn ws_todos(state: State<'_, AppState>) -> Result<Vec<Todo>> {
    state.ctx.run_ws(|ws| ws.todos()).await
}

#[tauri::command]
pub async fn ws_save_todo(state: State<'_, AppState>, input: TodoInput) -> Result<Todo> {
    state.ctx.run_ws(move |ws| ws.save_todo(input)).await
}

#[tauri::command]
pub async fn ws_set_todo_done(state: State<'_, AppState>, id: String, done: bool) -> Result<Todo> {
    workspace_ops::set_todo_done(&state.ctx, &id, done).await
}

#[tauri::command]
pub async fn ws_move_todo(state: State<'_, AppState>, id: String, sort: f64) -> Result<()> {
    state.ctx.run_ws(move |ws| ws.move_todo(&id, sort)).await
}

#[tauri::command]
pub async fn ws_delete_todo(state: State<'_, AppState>, id: String) -> Result<()> {
    state.ctx.run_ws(move |ws| ws.delete_todo(&id)).await
}

#[tauri::command]
pub async fn ws_restore_todo(state: State<'_, AppState>, id: String) -> Result<Todo> {
    state.ctx.run_ws(move |ws| ws.restore_todo(&id)).await
}

#[tauri::command]
pub async fn ws_deleted_todos(state: State<'_, AppState>, days: Option<i64>) -> Result<Vec<Todo>> {
    let since = chrono::Utc::now().timestamp_millis() - days.unwrap_or(30) * 86_400_000;
    state.ctx.run_ws(move |ws| ws.deleted_todos(since)).await
}

#[tauri::command]
pub async fn ws_refresh_jira_todos(state: State<'_, AppState>) -> Result<Option<JiraTodoSync>> {
    workspace_ops::refresh_jira_todos(&state.ctx).await
}

#[tauri::command]
pub async fn ws_docs(state: State<'_, AppState>, kind: String) -> Result<Vec<DocSummary>> {
    state.ctx.run_ws(move |ws| ws.docs(&kind)).await
}

#[tauri::command]
pub async fn ws_full_docs(state: State<'_, AppState>, kind: String) -> Result<Vec<Doc>> {
    state.ctx.run_ws(move |ws| ws.full_docs(&kind)).await
}

#[tauri::command]
pub async fn ws_doc(state: State<'_, AppState>, id: String) -> Result<Option<Doc>> {
    state
        .ctx
        .run_ws(move |ws| ws.doc(&id).map(|d| d.filter(|d| !d.deleted)))
        .await
}

#[tauri::command]
pub async fn ws_daily(state: State<'_, AppState>, day: String) -> Result<Doc> {
    state.ctx.run_ws(move |ws| ws.daily(&day)).await
}

#[tauri::command]
pub async fn ws_daily_days(state: State<'_, AppState>) -> Result<Vec<String>> {
    state.ctx.run_ws(|ws| ws.daily_days()).await
}

#[tauri::command]
pub async fn ws_save_doc(state: State<'_, AppState>, input: DocInput) -> Result<Doc> {
    state.ctx.run_ws(move |ws| ws.save_doc(input)).await
}

#[tauri::command]
pub async fn ws_move_doc(
    state: State<'_, AppState>,
    id: String,
    parent_id: Option<String>,
    sort: f64,
) -> Result<Doc> {
    state
        .ctx
        .run_ws(move |ws| ws.move_doc(&id, parent_id.as_deref(), sort))
        .await
}

#[tauri::command]
pub async fn ws_delete_doc(state: State<'_, AppState>, id: String) -> Result<usize> {
    state.ctx.run_ws(move |ws| ws.delete_doc(&id)).await
}

#[tauri::command]
pub async fn ws_deleted_docs(
    state: State<'_, AppState>,
    kind: Option<String>,
    days: Option<i64>,
) -> Result<Vec<DocSummary>> {
    let since = chrono::Utc::now().timestamp_millis() - days.unwrap_or(30) * 86_400_000;
    state
        .ctx
        .run_ws(move |ws| ws.deleted_docs(kind.as_deref(), since))
        .await
}

#[tauri::command]
pub async fn ws_restore_doc(state: State<'_, AppState>, id: String) -> Result<usize> {
    state.ctx.run_ws(move |ws| ws.restore_doc(&id)).await
}

#[tauri::command]
pub async fn ws_tags(state: State<'_, AppState>) -> Result<Vec<TagCount>> {
    workspace_ops::tags(&state.ctx).await
}

#[tauri::command]
pub async fn ws_backlinks(
    state: State<'_, AppState>,
    system: String,
    key: String,
) -> Result<Vec<Backlink>> {
    state.ctx.run_ws(move |ws| ws.backlinks(&system, &key)).await
}

#[tauri::command]
pub async fn ws_search(state: State<'_, AppState>, query: String) -> Result<Vec<SearchHit>> {
    state.ctx.run_ws(move |ws| ws.search(&query, 30)).await
}

#[tauri::command]
pub async fn ws_save_asset(
    state: State<'_, AppState>,
    data: String,
    mime: String,
) -> Result<AssetMeta> {
    workspace_ops::save_asset_base64(&state.ctx, &data, mime).await
}

#[tauri::command]
pub async fn ws_wiki_page(
    state: State<'_, AppState>,
    page: String,
) -> Result<seevon_confluence::PageView> {
    wiki_ops::ws_wiki_page(&state.ctx, &page).await
}

#[tauri::command]
pub async fn ws_publish_to_wiki(
    state: State<'_, AppState>,
    doc_id: Option<String>,
    mode: Option<String>,
    parent: String,
    title: String,
    storage: String,
    assets: Vec<String>,
) -> Result<Published> {
    wiki_ops::ws_publish_to_wiki(&state.ctx, doc_id, mode, parent, title, storage, assets).await
}

fn capture_err() -> Option<String> {
    crate::shortcuts::error(crate::shortcuts::Action::Capture)
}

#[tauri::command]
pub fn ws_save_capture_shortcut(
    app: AppHandle,
    state: State<'_, AppState>,
    shortcut: String,
) -> Result<WorkspaceSettings> {
    let shortcut = shortcut.trim().to_string();
    let mut config = state.config();
    crate::shortcuts::set(&app, crate::shortcuts::Action::Capture, &shortcut)?;
    config.workspace.capture_shortcut = shortcut;
    state.update_config(config)?;
    Ok(workspace_ops::workspace_settings(&state.ctx, capture_err()))
}

#[tauri::command]
pub fn ws_settings(state: State<'_, AppState>) -> WorkspaceSettings {
    workspace_ops::workspace_settings(&state.ctx, capture_err())
}

#[tauri::command]
pub async fn ws_save_settings(
    state: State<'_, AppState>,
    sync_dir: String,
    jira_todos: bool,
) -> Result<WorkspaceSettings> {
    workspace_ops::save_workspace_settings(&state.ctx, &sync_dir, jira_todos, capture_err()).await
}

#[tauri::command]
pub async fn ws_sync(state: State<'_, AppState>) -> Result<Option<SyncReport>> {
    workspace_ops::sync_now(&state.ctx).await
}

#[tauri::command]
pub async fn ws_preview_asset(
    state: State<'_, AppState>,
    id: String,
    filename: String,
) -> Result<seevon_preview::Preview> {
    workspace_ops::preview_asset(&state.ctx, id, filename).await
}

#[tauri::command]
pub async fn kb_clip_jira(
    state: State<'_, AppState>,
    key: String,
    parent_id: Option<String>,
) -> Result<Doc> {
    wiki_ops::clip_jira_to_kb(&state.ctx, &key, parent_id).await
}

#[tauri::command]
pub async fn kb_clip_wiki(
    state: State<'_, AppState>,
    page: String,
    parent_id: Option<String>,
    reclip_doc_id: Option<String>,
) -> Result<Doc> {
    wiki_ops::clip_wiki_to_kb(&state.ctx, &page, parent_id, reclip_doc_id).await
}

pub async fn sync_loop(app: AppHandle) {
    let mut interval = tokio::time::interval(SYNC_INTERVAL);
    loop {
        interval.tick().await;
        let ctx = app.state::<AppState>().ctx.clone();
        let _ = workspace_ops::sync_now(&ctx).await;
    }
}
