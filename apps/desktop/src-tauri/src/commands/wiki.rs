//! Wiki 命令薄封装与后台索引同步循环（业务逻辑位于 `seevon_application::wiki_ops`）。

use std::collections::HashMap;
use std::time::Duration;

use seevon_application::wiki_ops::{
    self, EditSession, PageVersion, RecentPage, SavePreview, SpaceOut, WikiIndexStatus,
    WikiSearchResult,
};
use seevon_confluence::browse::{
    PageDetail, PageNode, VersionInfo, WikiAttachment, WikiComment, WikiTemplate,
};
use seevon_confluence::index::{WikiHit, WikiQuery};
use seevon_core::Result;
use seevon_core::config::WikiToolsConfig;
use tauri::{AppHandle, Manager, State};

use crate::state::AppState;

const SYNC_INTERVAL: Duration = Duration::from_secs(10 * 60);
const STARTUP_DELAY: Duration = Duration::from_secs(40);

#[tauri::command]
pub async fn wiki_cached_spaces(state: State<'_, AppState>) -> Result<Option<Vec<SpaceOut>>> {
    Ok(wiki_ops::cached_spaces(&state.ctx))
}

#[tauri::command]
pub async fn wiki_spaces(state: State<'_, AppState>) -> Result<Vec<SpaceOut>> {
    wiki_ops::wiki_spaces(&state.ctx).await
}

#[tauri::command]
pub async fn wiki_space_roots(state: State<'_, AppState>, space: String) -> Result<Vec<PageNode>> {
    state.confluence()?.space_roots(&space).await
}

#[tauri::command]
pub async fn wiki_children(state: State<'_, AppState>, page: String) -> Result<Vec<PageNode>> {
    state.confluence()?.children(&page).await
}

#[tauri::command]
pub async fn wiki_page(state: State<'_, AppState>, page: String) -> Result<PageDetail> {
    wiki_ops::wiki_page(&state.ctx, &page).await
}

#[tauri::command]
pub async fn wiki_resolve(state: State<'_, AppState>, input: String) -> Result<Option<String>> {
    state.confluence()?.resolve_page(&input).await
}

#[tauri::command]
pub async fn wiki_attachments(
    state: State<'_, AppState>,
    page: String,
) -> Result<Vec<WikiAttachment>> {
    state.confluence()?.attachments(&page).await
}

#[tauri::command]
pub async fn wiki_recent(
    state: State<'_, AppState>,
    limit: Option<u32>,
) -> Result<Vec<RecentPage>> {
    wiki_ops::wiki_recent(&state.ctx, limit.unwrap_or(30)).await
}

#[tauri::command]
pub async fn wiki_versions(state: State<'_, AppState>, page: String) -> Result<Vec<VersionInfo>> {
    state.confluence()?.versions(&page).await
}

#[tauri::command]
pub async fn wiki_diff(
    state: State<'_, AppState>,
    page: String,
    from: u64,
    to: u64,
) -> Result<String> {
    wiki_ops::wiki_diff(&state.ctx, &page, from, to).await
}

#[tauri::command]
pub async fn wiki_version_html(
    state: State<'_, AppState>,
    page: String,
    version: u64,
) -> Result<String> {
    state.confluence()?.version_html(&page, version).await
}

#[tauri::command]
pub async fn wiki_page_version(state: State<'_, AppState>, page: String) -> Result<PageVersion> {
    wiki_ops::wiki_page_version(&state.ctx, &page).await
}

#[tauri::command]
pub async fn wiki_comments(state: State<'_, AppState>, page: String) -> Result<Vec<WikiComment>> {
    state.confluence()?.comments(&page).await
}

#[tauri::command]
pub async fn wiki_add_comment(
    state: State<'_, AppState>,
    page: String,
    parent: Option<String>,
    text: String,
    markdown: Option<bool>,
) -> Result<Vec<WikiComment>> {
    wiki_ops::wiki_add_comment(
        &state.ctx,
        &page,
        parent.as_deref(),
        &text,
        markdown.unwrap_or(false),
    )
    .await
}

#[tauri::command]
pub async fn wiki_set_task(
    state: State<'_, AppState>,
    page: String,
    task: String,
    done: bool,
) -> Result<()> {
    wiki_ops::wiki_set_task(&state.ctx, &page, &task, done).await
}

#[tauri::command]
pub async fn wiki_users(
    state: State<'_, AppState>,
    keys: Vec<String>,
) -> Result<HashMap<String, String>> {
    Ok(wiki_ops::wiki_users_map(
        state.confluence()?.user_names(&keys).await?,
    ))
}

#[tauri::command]
pub async fn wiki_search(
    state: State<'_, AppState>,
    query: WikiQuery,
    server: bool,
    start: Option<u32>,
) -> Result<WikiSearchResult> {
    wiki_ops::wiki_search(&state.ctx, query, server, start.unwrap_or(0)).await
}

#[tauri::command]
pub async fn wiki_issue_pages(state: State<'_, AppState>, key: String) -> Result<Vec<WikiHit>> {
    wiki_ops::wiki_issue_pages(&state.ctx, &key).await
}

#[tauri::command]
pub async fn wiki_edit(state: State<'_, AppState>, page: String) -> Result<EditSession> {
    wiki_ops::wiki_edit(&state.ctx, &page).await
}

#[tauri::command]
pub async fn wiki_new_page(
    state: State<'_, AppState>,
    space: String,
    template: Option<String>,
    storage: Option<String>,
) -> Result<EditSession> {
    wiki_ops::wiki_new_page(&state.ctx, space, template, storage).await
}

#[tauri::command]
pub async fn wiki_templates(
    state: State<'_, AppState>,
    space: Option<String>,
) -> Result<Vec<WikiTemplate>> {
    state.confluence()?.templates(space.as_deref()).await
}

#[tauri::command]
pub async fn wiki_preview_save(
    state: State<'_, AppState>,
    page: Option<String>,
    xhtml: String,
    fragments: Vec<String>,
) -> Result<SavePreview> {
    wiki_ops::wiki_preview_save(&state.ctx, page.as_deref(), &xhtml, &fragments).await
}

// Opaque, process-local handle; never send a reusable token digest to the editor.
fn wiki_handle(c: &seevon_application::context::ServiceContext) -> String {
    use sha2::{Digest, Sha256};
    static NONCE: std::sync::LazyLock<uuid::Uuid> = std::sync::LazyLock::new(uuid::Uuid::new_v4);
    format!(
        "{:x}",
        Sha256::digest(format!("{}:{}", *NONCE, crate::transfers::account(c)))
    )
}
#[tauri::command]
pub fn wiki_binding(state: State<'_, AppState>) -> Result<String> {
    Ok(wiki_handle(
        &state.ctx.context(seevon_core::Service::Confluence)?,
    ))
}
fn wiki_context(
    state: &AppState,
    binding: Option<String>,
) -> Result<seevon_application::context::ServiceContext> {
    let c = state.ctx.context(seevon_core::Service::Confluence)?;
    if binding.is_some_and(|b| b != wiki_handle(&c)) {
        return Err(seevon_core::Error::Other(
            "Wiki 连接已更改，请返回原连接继续编辑".into(),
        ));
    }
    Ok(c)
}

#[tauri::command]
#[allow(
    clippy::too_many_arguments,
    reason = "维持现有 Wiki 保存接口的命名参数兼容性"
)]
pub async fn wiki_save(
    binding: Option<String>,
    editor_session: Option<String>,
    app: AppHandle,
    state: State<'_, AppState>,
    page: String,
    title: String,
    xhtml: String,
    fragments: Vec<String>,
    base_version: u64,
    minor_edit: bool,
    message: String,
    attachment_ids: Option<Vec<String>>,
) -> Result<u64> {
    let c = wiki_context(&state, binding)?;
    let acc = crate::transfers::account(&c);
    let title = title.trim();
    if title.is_empty() {
        return Err(seevon_core::Error::Other("页面标题不能为空".into()));
    }
    let storage = seevon_confluence::edit::from_editable(&xhtml, &fragments)?;
    let client = seevon_confluence::ConfluenceClient::new(c.transfer_http, &c.base_url, &c.token);
    if let Some(ids) = attachment_ids.as_deref().filter(|v| !v.is_empty()) {
        let pending =
            wiki_ops::pending_staged(&state.ctx, &client, &page, base_version, ids).await?;
        let files = pending
            .into_iter()
            .map(|(path, file)| crate::transfers::FileInput {
                path: path.to_string_lossy().into_owned(),
                name: file.filename,
                mime: file.mime_type,
            })
            .collect();
        crate::transfers::uploads(
            &app,
            seevon_core::Service::Confluence,
            &page,
            files,
            crate::transfers::UploadMode::Editor(
                editor_session.unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            ),
            &acc,
        )
        .await?;
    }
    crate::transfers::bound(&state.ctx, seevon_core::Service::Confluence, &acc)?;
    let version = seevon_confluence::ConfluenceClient::new(c.http, c.base_url, c.token)
        .save_page(
            &page,
            title,
            &storage,
            base_version,
            minor_edit,
            message.trim(),
        )
        .await?;
    state
        .ctx
        .emit(seevon_application::WIKI_PAGE_CHANGED_EVENT, &page);
    wiki_ops::wake_wiki_index(&state.ctx);
    Ok(version)
}

#[tauri::command]
pub async fn wiki_create(
    binding: Option<String>,
    state: State<'_, AppState>,
    space: String,
    parent: Option<String>,
    title: String,
    xhtml: String,
    fragments: Vec<String>,
) -> Result<String> {
    let c = wiki_context(&state, binding)?;
    let title = title.trim();
    if title.is_empty() {
        return Err(seevon_core::Error::Other("页面标题不能为空".into()));
    }
    let storage = seevon_confluence::edit::from_editable(&xhtml, &fragments)?;
    let id = seevon_confluence::ConfluenceClient::new(c.http, c.base_url, c.token)
        .create_in(&space, parent.as_deref(), title, &storage)
        .await?;
    wiki_ops::wake_wiki_index(&state.ctx);
    Ok(id)
}

#[tauri::command]
pub async fn wiki_prepare_kb_storage(
    state: State<'_, AppState>,
    markdown: String,
    page_id: Option<String>,
) -> Result<serde_json::Value> {
    let (storage, stripped) =
        wiki_ops::clean_or_upload_kb_storage(&state.ctx, &markdown, page_id.as_deref()).await?;
    Ok(serde_json::json!({ "storage": storage, "stripped": stripped }))
}

#[tauri::command]
pub async fn wiki_conflict_diff(
    state: State<'_, AppState>,
    page_id: String,
    draft_html: String,
    draft_fragments: Vec<String>,
) -> Result<wiki_ops::WikiConflictDiff> {
    wiki_ops::wiki_conflict_diff(&state.ctx, &page_id, &draft_html, &draft_fragments).await
}

#[tauri::command]
pub async fn wiki_index_status(state: State<'_, AppState>) -> Result<WikiIndexStatus> {
    wiki_ops::wiki_index_status(&state.ctx).await
}

#[tauri::command]
pub fn wiki_index_sync(state: State<'_, AppState>) {
    wiki_ops::wake_wiki_index(&state.ctx);
}

#[tauri::command]
pub async fn wiki_index_rebuild(state: State<'_, AppState>) -> Result<WikiIndexStatus> {
    wiki_ops::wiki_index_rebuild(&state.ctx).await
}

#[tauri::command]
pub fn wiki_tools_settings(state: State<'_, AppState>) -> WikiToolsConfig {
    state.config().wiki_tools
}

#[tauri::command]
pub async fn wiki_save_tools_settings(
    state: State<'_, AppState>,
    settings: WikiToolsConfig,
) -> Result<WikiToolsConfig> {
    wiki_ops::save_wiki_tools_settings(&state.ctx, settings).await
}

pub async fn sync_loop(app: AppHandle) {
    tokio::time::sleep(STARTUP_DELAY).await;
    loop {
        let ctx = app.state::<AppState>().ctx.clone();
        if ctx.config().wiki_tools.index_enabled && ctx.confluence().is_ok() {
            let _ = wiki_ops::sync_wiki_index_once(&ctx).await;
        }
        let _ = tokio::time::timeout(SYNC_INTERVAL, ctx.wiki_wake_notified()).await;
    }
}
