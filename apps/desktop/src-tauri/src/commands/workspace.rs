//! 工作空间命令薄封装与后台同步循环（业务逻辑位于 `seevon_application::workspace_ops` 与 `wiki_ops`）。

use std::path::PathBuf;
use std::time::Duration;

use seevon_application::wiki_ops::{self, Published};
use seevon_application::workspace_ops::{self, TagCount, WorkspaceSettings};
use seevon_application::{ATTENTION_EVENT, SETTINGS_CHANGED_EVENT, WORKSPACE_SYNCED_EVENT};
use seevon_core::{Error, Result};
use seevon_workspace::{
    AssetMeta, Backlink, Doc, DocInput, DocSummary, JiraTodoSync, SearchHit, SyncReport, Todo,
    TodoInput, WorkspaceBackupInfo,
};
use tauri::{AppHandle, Manager, State};
use tauri_plugin_opener::OpenerExt;

use crate::state::AppState;

const SYNC_INTERVAL: Duration = Duration::from_secs(60);

#[tauri::command]
pub async fn ws_todos(state: State<'_, AppState>) -> Result<Vec<Todo>> {
    state.ctx.run_ws(|ws| ws.todos()).await
}

#[tauri::command]
pub async fn ws_save_todo(state: State<'_, AppState>, input: TodoInput) -> Result<Todo> {
    let saved = state.ctx.run_ws(move |ws| ws.save_todo(input)).await?;
    state.ctx.emit_empty(WORKSPACE_SYNCED_EVENT);
    state.ctx.emit_empty(ATTENTION_EVENT);
    Ok(saved)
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
    state.ctx.run_ws(move |ws| ws.delete_todo(&id)).await?;
    state.ctx.emit_empty(WORKSPACE_SYNCED_EVENT);
    state.ctx.emit_empty(ATTENTION_EVENT);
    Ok(())
}

#[tauri::command]
pub async fn ws_restore_todo(state: State<'_, AppState>, id: String) -> Result<Todo> {
    let restored = state.ctx.run_ws(move |ws| ws.restore_todo(&id)).await?;
    state.ctx.emit_empty(WORKSPACE_SYNCED_EVENT);
    state.ctx.emit_empty(ATTENTION_EVENT);
    Ok(restored)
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
pub async fn ws_save_doc(state: State<'_, AppState>, input: DocInput) -> Result<Doc> {
    state.ctx.run_ws(move |ws| ws.save_doc(input)).await
}

#[tauri::command]
pub async fn ws_patch_doc_with_summary(
    state: State<'_, AppState>,
    id: String,
    patch: seevon_workspace::DocPatch,
) -> Result<(Doc, DocSummary)> {
    state
        .ctx
        .run_ws(move |ws| {
            let doc = ws.patch_doc(&id, patch)?;
            Ok((doc, ws.doc_summary(&id)?))
        })
        .await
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
    #[allow(unused_mut)]
    let mut links = state
        .ctx
        .run_ws(move |ws| ws.backlinks(&system, &key))
        .await?;
    #[cfg(not(feature = "intelligence"))]
    links.retain(|b| b.kind != "task" && b.item_type != "task");
    Ok(links)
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
pub async fn ws_open_asset(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    filename: String,
) -> Result<String> {
    let lookup = id.clone();
    let Some((mime, bytes)) = state.ctx.run_ws(move |ws| ws.asset(&lookup)).await? else {
        return Err(Error::Other("附件内容尚未就绪或不存在".into()));
    };
    let safe_bucket: String = id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(*c, '-' | '_'))
        .take(64)
        .collect();
    let bucket = if safe_bucket.is_empty() {
        uuid::Uuid::new_v4().simple().to_string()
    } else {
        safe_bucket
    };
    let dir = super::private_temp_dir(&["assets", &bucket])?;
    let safe_name = super::sanitize_asset_filename(&filename, Some(&mime), "asset");
    let path = dir.join(safe_name);
    {
        use std::io::Write;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        let mut f = opts.open(&path)?;
        f.write_all(&bytes)?;
    }
    let path_str = path.to_string_lossy().into_owned();
    app.opener()
        .open_path(&path_str, None::<&str>)
        .map_err(std::io::Error::other)?;
    Ok(path_str)
}

#[tauri::command]
pub async fn ws_download_asset(
    state: State<'_, AppState>,
    id: String,
    filename: String,
) -> Result<String> {
    let Some((mime, bytes)) = state.ctx.run_ws(move |ws| ws.asset(&id)).await? else {
        return Err(Error::Other("附件内容尚未就绪或不存在".into()));
    };
    let dir = dirs::download_dir()
        .or_else(|| dirs::home_dir().map(|h| h.join("Downloads")))
        .ok_or_else(|| Error::Other("无法解析用户下载目录".into()))?;
    let saved = super::write_unique_file(&dir, &filename, Some(&mime), &bytes).await?;
    Ok(saved.to_string_lossy().into_owned())
}

#[tauri::command]
pub async fn ws_backup(state: State<'_, AppState>, path: String) -> Result<WorkspaceBackupInfo> {
    workspace_ops::backup_workspace(&state.ctx, PathBuf::from(path)).await
}

#[tauri::command]
pub async fn ws_restore(state: State<'_, AppState>, path: String) -> Result<WorkspaceBackupInfo> {
    workspace_ops::restore_workspace(&state.ctx, PathBuf::from(path)).await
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

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KbPublishResult {
    pub url: String,
    pub page_id: String,
    pub updated: bool,
    pub doc: Doc,
}

#[tauri::command]
pub async fn kb_publish_to_wiki(
    state: State<'_, AppState>,
    doc_id: String,
    mode: String,
    parent: Option<String>,
    title: Option<String>,
) -> Result<KbPublishResult> {
    let parent = parent.unwrap_or_default();
    let custom_title = title.as_deref().map(str::trim).filter(|t| !t.is_empty());
    let published = if let Some(custom_title) = custom_title {
        let lookup = doc_id.clone();
        let doc = state
            .ctx
            .run_ws(move |ws| ws.doc(&lookup))
            .await?
            .filter(|d| !d.deleted)
            .ok_or_else(|| Error::Other(format!("知识库文档不存在：{doc_id}")))?;
        let (storage, assets) = seevon_document::convert::markdown_to_storage(&doc.content);
        wiki_ops::ws_publish_to_wiki(
            &state.ctx,
            Some(doc.id),
            Some(mode),
            parent,
            custom_title.to_string(),
            storage,
            assets,
        )
        .await?
    } else {
        wiki_ops::publish_kb_doc_to_wiki(
            &state.ctx,
            &doc_id,
            &mode,
            (!parent.is_empty()).then_some(parent.as_str()),
        )
        .await?
    };

    let page_id = seevon_core::config::parse_page_id(&published.url).unwrap_or_default();
    let doc = match published.doc {
        Some(doc) => doc,
        None => {
            let lookup = doc_id.clone();
            state
                .ctx
                .run_ws(move |ws| ws.doc(&lookup))
                .await?
                .ok_or_else(|| Error::Other(format!("知识库文档不存在：{doc_id}")))?
        }
    };
    Ok(KbPublishResult {
        url: published.url,
        page_id,
        updated: published.updated,
        doc,
    })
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
    state.ctx.emit_empty(SETTINGS_CHANGED_EVENT);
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
    let settings =
        workspace_ops::save_workspace_settings(&state.ctx, &sync_dir, jira_todos, capture_err())
            .await?;
    state.ctx.emit_empty(SETTINGS_CHANGED_EVENT);
    Ok(settings)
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
