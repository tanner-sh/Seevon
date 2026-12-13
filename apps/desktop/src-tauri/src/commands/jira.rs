//! Jira 桌面端命令封装（核心服务位于 `seevon_application::jira_ops`）。

use std::path::Path;

use seevon_application::jira_ops::{self, CreatedIssue, WorklogSum};
use seevon_core::{Result, Service};
use seevon_jira::{
    Attachment, Comment, CommentLevel, CommentVisibility, CreateProject, EpicIssues, FieldInfo,
    FieldMeta, Filter, HistoryEntry, IssueDetail, IssueRef, IssueSummary, LinkType, Priority,
    SearchResult, Transition, UserRef, Votes, Watchers, Worklog, WorklogInput,
};
use serde_json::Value;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_opener::OpenerExt;

use crate::state::AppState;

const MAX_COPY_BYTES: u64 = 200 * 1024 * 1024;

#[tauri::command]
pub async fn jira_cached_search(
    state: State<'_, AppState>,
    jql: String,
    fields: Option<Vec<String>>,
) -> Result<Option<SearchResult>> {
    Ok(jira_ops::cached_search(
        &state.ctx,
        &jql,
        &fields.unwrap_or_default(),
    ))
}

#[tauri::command]
pub async fn jira_search(
    state: State<'_, AppState>,
    jql: String,
    start_at: u32,
    max_results: u32,
    fields: Option<Vec<String>>,
) -> Result<SearchResult> {
    jira_ops::search(
        &state.ctx,
        &jql,
        start_at,
        max_results,
        &fields.unwrap_or_default(),
    )
    .await
}

#[tauri::command]
pub async fn jira_lookup_issue(
    state: State<'_, AppState>,
    key: String,
    fields: Option<Vec<String>>,
) -> Result<Option<IssueSummary>> {
    state
        .jira()?
        .lookup_issue(&key, &fields.unwrap_or_default())
        .await
}

#[tauri::command]
pub async fn jira_my_worklogs(
    state: State<'_, AppState>,
    from: String,
    to: String,
) -> Result<Vec<WorklogSum>> {
    jira_ops::my_worklogs(&state.ctx, &from, &to).await
}

#[tauri::command]
pub async fn jira_fields(state: State<'_, AppState>, refresh: bool) -> Result<Vec<FieldInfo>> {
    jira_ops::fields(&state.ctx, refresh).await
}

#[tauri::command]
pub async fn jira_issue(state: State<'_, AppState>, key: String) -> Result<IssueDetail> {
    jira_ops::load_issue(&state.ctx, &state.jira()?, &key).await
}

#[tauri::command]
pub async fn jira_me(state: State<'_, AppState>) -> Result<String> {
    state.jira_username().await
}

#[tauri::command]
pub async fn jira_transitions(state: State<'_, AppState>, key: String) -> Result<Vec<Transition>> {
    state.jira()?.transitions(&key).await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn jira_transition(
    app: AppHandle,
    editor: Option<crate::transfers::EditorFiles>,
    state: State<'_, AppState>,
    key: String,
    transition_id: String,
    fields: Value,
    comment: Option<String>,
    visibility: Option<CommentVisibility>,
) -> Result<IssueDetail> {
    let jira = crate::transfers::editor_client(&app, &state.ctx, &key, editor).await?;
    jira_ops::transition_with_client(
        &jira,
        &state.ctx,
        &key,
        &transition_id,
        fields,
        comment.as_deref(),
        visibility.as_ref(),
    )
    .await
}

#[tauri::command]
pub async fn jira_add_comment(
    app: AppHandle,
    editor: Option<crate::transfers::EditorFiles>,
    state: State<'_, AppState>,
    key: String,
    body: String,
    visibility: Option<CommentVisibility>,
) -> Result<Comment> {
    let jira = crate::transfers::editor_client(&app, &state.ctx, &key, editor).await?;
    let comment = jira.add_comment(&key, &body, visibility.as_ref()).await?;
    Ok(jira_ops::mark_comment_mine(&state.ctx, comment).await)
}

#[tauri::command]
pub async fn jira_update_comment(
    app: AppHandle,
    editor: Option<crate::transfers::EditorFiles>,
    state: State<'_, AppState>,
    key: String,
    id: String,
    body: String,
    visibility: Option<CommentVisibility>,
) -> Result<Comment> {
    let jira = crate::transfers::editor_client(&app, &state.ctx, &key, editor).await?;
    let comment = jira
        .update_comment(&key, &id, &body, visibility.as_ref())
        .await?;
    Ok(jira_ops::mark_comment_mine(&state.ctx, comment).await)
}

#[tauri::command]
pub async fn jira_comment_levels(
    state: State<'_, AppState>,
    key: String,
) -> Result<Vec<CommentLevel>> {
    jira_ops::comment_levels(&state.ctx, &key).await
}

#[tauri::command]
pub async fn jira_suggested_assignees(
    state: State<'_, AppState>,
    key: String,
) -> Result<Vec<UserRef>> {
    jira_ops::suggested_assignees(&state.ctx, &key).await
}

#[tauri::command]
pub async fn jira_delete_comment(
    state: State<'_, AppState>,
    key: String,
    id: String,
) -> Result<()> {
    state.jira()?.delete_comment(&key, &id).await
}

#[tauri::command]
pub async fn jira_assign(
    state: State<'_, AppState>,
    key: String,
    assignee: Option<String>,
) -> Result<IssueDetail> {
    let jira = state.jira()?;
    jira.assign(&key, assignee.as_deref()).await?;
    jira_ops::load_issue(&state.ctx, &jira, &key).await
}

#[tauri::command]
pub async fn jira_watchers(state: State<'_, AppState>, key: String) -> Result<Watchers> {
    state.jira()?.watchers(&key).await
}

#[tauri::command]
pub async fn jira_set_watching(
    state: State<'_, AppState>,
    key: String,
    watching: bool,
) -> Result<Watchers> {
    let jira = state.jira()?;
    jira.set_watching(&key, &state.jira_username().await?, watching)
        .await?;
    jira.watchers(&key).await
}

#[tauri::command]
pub async fn jira_set_watcher(
    state: State<'_, AppState>,
    key: String,
    username: String,
    watching: bool,
) -> Result<Watchers> {
    let jira = state.jira()?;
    jira.set_watching(&key, &username, watching).await?;
    jira.watchers(&key).await
}

#[tauri::command]
pub async fn jira_votes(state: State<'_, AppState>, key: String) -> Result<Votes> {
    state.jira()?.votes(&key).await
}

#[tauri::command]
pub async fn jira_set_vote(state: State<'_, AppState>, key: String, vote: bool) -> Result<Votes> {
    let jira = state.jira()?;
    jira.set_vote(&key, vote).await?;
    jira.votes(&key).await
}

#[tauri::command]
pub async fn jira_priorities(state: State<'_, AppState>) -> Result<Vec<Priority>> {
    jira_ops::priorities(&state.ctx).await
}

#[tauri::command]
pub async fn jira_set_priority(
    state: State<'_, AppState>,
    key: String,
    priority_id: String,
) -> Result<IssueDetail> {
    let jira = state.jira()?;
    jira.update_issue(
        &key,
        serde_json::json!({ "priority": { "id": priority_id } }),
    )
    .await?;
    jira_ops::load_issue(&state.ctx, &jira, &key).await
}

#[tauri::command]
pub async fn jira_favourite_filters(state: State<'_, AppState>) -> Result<Vec<Filter>> {
    state.jira()?.favourite_filters().await
}

#[tauri::command]
pub async fn jira_upload_attachments(
    state: State<'_, AppState>,
    key: String,
    paths: Vec<String>,
    transfer_id: Option<String>,
) -> Result<Vec<Attachment>> {
    jira_ops::upload_attachments(&state.ctx, &key, paths, transfer_id).await
}

#[tauri::command]
pub async fn jira_delete_attachment(state: State<'_, AppState>, id: String) -> Result<()> {
    state.jira()?.delete_attachment(&id).await
}

#[tauri::command]
pub async fn jira_edit_fields(state: State<'_, AppState>, key: String) -> Result<Vec<FieldMeta>> {
    state.jira()?.edit_fields(&key).await
}

#[tauri::command]
pub async fn jira_update_issue(
    app: AppHandle,
    editor: Option<crate::transfers::EditorFiles>,
    state: State<'_, AppState>,
    key: String,
    fields: Value,
) -> Result<IssueDetail> {
    let jira = crate::transfers::editor_client(&app, &state.ctx, &key, editor).await?;

    jira.update_issue(&key, fields).await?;
    jira_ops::load_issue(&state.ctx, &jira, &key).await
}

#[tauri::command]
pub async fn jira_cached_create_projects(
    state: State<'_, AppState>,
) -> Result<Option<Vec<CreateProject>>> {
    Ok(jira_ops::cached_create_projects(&state.ctx))
}

#[tauri::command]
pub async fn jira_create_projects(state: State<'_, AppState>) -> Result<Vec<CreateProject>> {
    jira_ops::create_projects(&state.ctx).await
}

#[tauri::command]
pub async fn jira_create_fields(
    state: State<'_, AppState>,
    project_key: String,
    issue_type_id: String,
) -> Result<Vec<FieldMeta>> {
    state
        .jira()?
        .create_fields(&project_key, &issue_type_id)
        .await
}

#[tauri::command]
pub async fn jira_create_issue(
    app: AppHandle,
    state: State<'_, AppState>,
    fields: Value,
    attachments: Vec<String>,
) -> Result<CreatedIssue> {
    let c = state.ctx.context(Service::Jira)?;
    let acc = crate::transfers::account(&c);
    let key = seevon_jira::JiraClient::new(c.http, c.base_url, c.token)
        .create_issue(fields)
        .await?;
    let mut issue = CreatedIssue {
        key,
        attachment_error: None,
    };
    if !attachments.is_empty() {
        issue.attachment_error = crate::transfers::uploads(
            &app,
            Service::Jira,
            &issue.key,
            attachments.into_iter().map(Into::into).collect(),
            crate::transfers::UploadMode::CreatedIssue,
            &acc,
        )
        .await
        .err()
        .map(|e| e.to_string());
    }
    Ok(issue)
}

#[tauri::command]
pub async fn jira_find_users(
    state: State<'_, AppState>,
    query: String,
    field: String,
    issue_key: Option<String>,
    project_key: Option<String>,
) -> Result<Vec<UserRef>> {
    state
        .jira()?
        .find_users(&query, &field, issue_key.as_deref(), project_key.as_deref())
        .await
}

#[tauri::command]
pub async fn jira_suggest_labels(state: State<'_, AppState>, query: String) -> Result<Vec<String>> {
    state.jira()?.suggest_labels(&query).await
}

#[tauri::command]
pub async fn jira_search_epics(
    state: State<'_, AppState>,
    query: String,
    project_key: String,
) -> Result<Vec<IssueRef>> {
    state.jira()?.search_epics(&query, &project_key).await
}

#[tauri::command]
pub async fn jira_epic_issues(
    state: State<'_, AppState>,
    key: String,
    start_at: Option<u32>,
    max_results: Option<u32>,
) -> Result<EpicIssues> {
    jira_ops::epic_issues(
        &state.ctx,
        &key,
        start_at.unwrap_or(0),
        max_results.unwrap_or(100),
    )
    .await
}

#[tauri::command]
pub async fn jira_pick_issues(
    state: State<'_, AppState>,
    query: String,
    project_key: Option<String>,
    standard_only: bool,
) -> Result<Vec<IssueSummary>> {
    state
        .jira()?
        .pick_issues(&query, project_key.as_deref(), standard_only)
        .await
}

#[tauri::command]
pub async fn jira_link_types(state: State<'_, AppState>) -> Result<Vec<LinkType>> {
    state.jira()?.link_types().await
}

#[tauri::command]
pub async fn jira_add_link(
    state: State<'_, AppState>,
    key: String,
    type_id: String,
    other: String,
    outward: bool,
) -> Result<IssueDetail> {
    let jira = state.jira()?;
    jira.add_link(&key, &type_id, &other, outward).await?;
    jira_ops::load_issue(&state.ctx, &jira, &key).await
}

#[tauri::command]
pub async fn jira_delete_link(
    state: State<'_, AppState>,
    key: String,
    link_id: String,
) -> Result<IssueDetail> {
    let jira = state.jira()?;
    jira.delete_link(&link_id).await?;
    jira_ops::load_issue(&state.ctx, &jira, &key).await
}

#[tauri::command]
pub async fn jira_worklogs(state: State<'_, AppState>, key: String) -> Result<Vec<Worklog>> {
    state.jira()?.worklogs(&key).await
}

#[tauri::command]
pub async fn jira_save_worklog(
    state: State<'_, AppState>,
    key: String,
    id: Option<String>,
    input: WorklogInput,
) -> Result<Vec<Worklog>> {
    let jira = state.jira()?;
    match id {
        Some(id) => jira.update_worklog(&key, &id, &input).await?,
        None => jira.add_worklog(&key, &input).await?,
    }
    jira.worklogs(&key).await
}

#[tauri::command]
pub async fn jira_delete_worklog(
    state: State<'_, AppState>,
    key: String,
    id: String,
) -> Result<Vec<Worklog>> {
    let jira = state.jira()?;
    jira.delete_worklog(&key, &id).await?;
    jira.worklogs(&key).await
}

#[tauri::command]
pub async fn jira_history(state: State<'_, AppState>, key: String) -> Result<Vec<HistoryEntry>> {
    state.jira()?.history(&key).await
}

#[tauri::command]
pub async fn jira_render_wiki(
    state: State<'_, AppState>,
    markup: String,
    issue_key: Option<String>,
) -> Result<String> {
    state
        .jira()?
        .render_wiki(&markup, issue_key.as_deref())
        .await
}

#[tauri::command]
pub async fn local_image_preview(path: String) -> Option<String> {
    tauri::async_runtime::spawn_blocking(move || image_data_url(&path))
        .await
        .ok()
        .flatten()
}

fn image_data_url(path: &str) -> Option<String> {
    use base64::Engine;
    const MAX: u64 = 10 * 1024 * 1024;
    let ext = Path::new(path).extension()?.to_str()?.to_ascii_lowercase();
    let mime = match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        _ => return None,
    };
    if std::fs::metadata(path).ok()?.len() > MAX {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    Some(format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}

#[tauri::command]
pub async fn jira_save_pasted_image(
    app: AppHandle,
    data: String,
    filename: String,
) -> Result<String> {
    use base64::Engine;
    let bytes = tauri::async_runtime::spawn_blocking(move || {
        base64::engine::general_purpose::STANDARD.decode(data.as_bytes())
    })
    .await
    .map_err(|e| seevon_core::Error::Other(e.to_string()))?
    .map_err(|_| seevon_core::Error::Other("图片数据格式不正确".into()))?;
    let name: String = filename
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .collect();
    let dir = app
        .path()
        .app_cache_dir()
        .map_err(std::io::Error::other)?
        .join("pasted");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(if name.is_empty() {
        "image.png".into()
    } else {
        name
    });
    std::fs::write(&path, bytes)?;
    Ok(path.to_string_lossy().into_owned())
}

#[tauri::command]
pub async fn jira_open_attachment(
    app: AppHandle,
    state: State<'_, AppState>,
    url: String,
    filename: String,
    service: Option<Service>,
    transfer_id: Option<String>,
) -> Result<String> {
    let path =
        jira_download_attachment(app.clone(), state, url, filename, service, transfer_id).await?;
    app.opener()
        .open_path(&path, None::<&str>)
        .map_err(std::io::Error::other)?;
    Ok(path)
}

#[tauri::command]
pub async fn jira_download_attachment(
    app: AppHandle,
    state: State<'_, AppState>,
    url: String,
    filename: String,
    service: Option<Service>,
    transfer_id: Option<String>,
) -> Result<String> {
    let dir = app.path().download_dir().map_err(std::io::Error::other)?;
    jira_ops::download_attachment_to_dir(
        &state.ctx,
        &url,
        &filename,
        service.unwrap_or(Service::Jira),
        &dir,
        transfer_id,
    )
    .await
}

#[tauri::command]
pub async fn jira_copy_attachment(
    state: State<'_, AppState>,
    url: String,
    filename: String,
    service: Option<Service>,
    transfer_id: Option<String>,
) -> Result<()> {
    let service = service.unwrap_or(Service::Jira);
    let url = state.resolve_url(service, &url)?;
    let (bytes, content_type) = jira_ops::fetch_with_event(
        &state.ctx,
        service,
        &url,
        &filename,
        Some(MAX_COPY_BYTES),
        transfer_id,
    )
    .await?;
    let safe_name =
        super::sanitize_asset_filename(&filename, content_type.as_deref(), "attachment");
    let copy_id = uuid::Uuid::new_v4().to_string();
    let dir = super::private_temp_dir(&["copied", &copy_id])?;
    let path = dir.join(&safe_name);
    {
        use std::io::Write;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        let mut f = opts.open(&path)?;
        f.write_all(&bytes)?;
    }

    let is_image = content_type
        .as_deref()
        .is_some_and(|ct| ct.to_ascii_lowercase().starts_with("image/"))
        || looks_like_image_name(&safe_name);
    let copy_path = path.clone();
    tauri::async_runtime::spawn_blocking(move || {
        seevon_desktop_os::clipboard::copy_file(&copy_path, is_image.then_some(bytes.as_slice()))
    })
    .await
    .map_err(|e| seevon_core::Error::Other(e.to_string()))?
    .map_err(seevon_core::Error::Other)?;
    Ok(())
}

#[tauri::command]
pub async fn copy_asset_image(
    state: State<'_, AppState>,
    service: Service,
    url: String,
) -> Result<()> {
    let url = state.resolve_url(service, &url)?;
    let (bytes, _) = state
        .fetch_web_with_progress(service, &url, Some(MAX_COPY_BYTES), |_, _| {})
        .await?;
    tauri::async_runtime::spawn_blocking(move || {
        seevon_desktop_os::clipboard::copy_image_bytes(&bytes)
    })
    .await
    .map_err(|e| seevon_core::Error::Other(e.to_string()))?
    .map_err(seevon_core::Error::Other)?;
    Ok(())
}

#[tauri::command]
pub async fn jira_preview_attachment(
    state: State<'_, AppState>,
    url: String,
    filename: String,
    mime: String,
    service: Option<Service>,
    transfer_id: Option<String>,
) -> Result<seevon_preview::Preview> {
    jira_ops::preview_attachment(
        &state.ctx,
        &url,
        &filename,
        &mime,
        service.unwrap_or(Service::Jira),
        transfer_id,
    )
    .await
}

#[tauri::command]
pub async fn jira_personal_stats(
    state: State<'_, AppState>,
    period: String,
    include_issues: Option<bool>,
) -> Result<jira_ops::JiraPersonalStats> {
    jira_ops::jira_personal_stats(&state.ctx, &period, include_issues.unwrap_or(true)).await
}

fn looks_like_image_name(name: &str) -> bool {
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "tif" | "tiff" | "heic" | "avif"
    )
}
