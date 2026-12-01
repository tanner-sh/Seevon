//! Confluence / Wiki 应用服务：空间与页面浏览、本机 Wiki 库、无损占位编辑（含 Agent 双步安全协议）、草稿附件与知识库剪藏/发布互通。

use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use base64::Engine;
use seevon_confluence::browse::{CqlHit, CqlQuery, PageDetail, Space, WikiComment};
use seevon_confluence::edit::{self, Editable};
use seevon_confluence::index::{WikiHit, WikiIndexStats, WikiQuery, WikiScope, sync};
use seevon_confluence::storage::normalize_entities;
use seevon_confluence::{Ancestor, ConfluenceClient, PageView, diff};
use seevon_core::config::{WikiToolsConfig, parse_page_id};
use seevon_core::http::validate_multipart_filename;
use seevon_core::{Error, Result, Service};
use seevon_document::convert::{html_to_markdown, markdown_to_storage};
use seevon_workspace::{AssignedWikiTask, Doc, DocInput};
use serde::{Deserialize, Serialize};
use tokio::fs;
use uuid::Uuid;

use crate::context::{
    AppContext, CachedWikiEdit, WIKI_INDEX_EVENT, WIKI_PAGE_CHANGED_EVENT, WORKSPACE_SYNCED_EVENT,
    WikiSyncState,
};
use crate::jira_ops;

const SPACES_CACHE: &str = "wiki:spaces";

pub fn wake_wiki_index(ctx: &AppContext) {
    ctx.wiki_wake.notify_one();
}

pub async fn resolve_page_id(ctx: &AppContext, page: &str) -> Result<String> {
    if !page.is_empty() && page.chars().all(|c| c.is_ascii_digit()) {
        return Ok(page.to_string());
    }
    ctx.confluence()?
        .resolve_page(page)
        .await?
        .ok_or_else(|| Error::Other(format!("无法识别的 Wiki 页面地址：{page}")))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpaceOut {
    pub key: String,
    pub name: String,
    pub homepage_id: Option<String>,
    pub description: String,
}

impl From<Space> for SpaceOut {
    fn from(s: Space) -> Self {
        Self {
            key: s.key,
            name: s.name,
            homepage_id: s.homepage_id,
            description: s.description,
        }
    }
}

pub fn cached_spaces(ctx: &AppContext) -> Option<Vec<SpaceOut>> {
    ctx.cache.get(SPACES_CACHE)
}

pub async fn wiki_spaces(ctx: &AppContext) -> Result<Vec<SpaceOut>> {
    let spaces: Vec<SpaceOut> = ctx
        .confluence()?
        .spaces()
        .await?
        .into_iter()
        .map(SpaceOut::from)
        .collect();
    ctx.cache.put(SPACES_CACHE, &spaces);
    Ok(spaces)
}

pub async fn wiki_page(ctx: &AppContext, page: &str) -> Result<PageDetail> {
    let id = resolve_page_id(ctx, page).await?;
    let cache_key = format!("wiki-page-{id}");
    let detail = match ctx.confluence()?.page_detail(&id).await {
        Ok(detail) => {
            ctx.cache.put(&cache_key, &detail);
            detail
        }
        // 网络不可用时退回到上次打开过的内容，界面以只读的离线状态显示
        Err(e) if e.is_network() => match ctx.cache.get::<PageDetail>(&cache_key) {
            Some(cached) => PageDetail { offline: true, can_edit: false, ..cached },
            None => return Err(e),
        },
        Err(e) => return Err(e),
    };
    let (id, title, space) = (detail.id.clone(), detail.title.clone(), detail.space_name.clone());
    let _ = ctx.run_wiki_index(move |i| i.mark_viewed(&id, &title, &space)).await;
    Ok(detail)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentPage {
    pub id: String,
    pub title: String,
    pub space: String,
    pub at: i64,
    pub source: String,
}

pub async fn wiki_recent(ctx: &AppContext, limit: u32) -> Result<Vec<RecentPage>> {
    let local = ctx.run_wiki_index(move |i| i.recent(limit)).await?;
    let web = match ctx.confluence() {
        Ok(c) => c.recently_viewed(limit).await.unwrap_or_default(),
        Err(_) => Vec::new(),
    };
    let mut list: Vec<RecentPage> = local
        .into_iter()
        .map(|v| RecentPage {
            id: v.id,
            title: v.title,
            space: v.space_key,
            at: v.at,
            source: "app".into(),
        })
        .collect();
    for (id, title, space, at) in web {
        match list.iter_mut().find(|p| p.id == id) {
            Some(existing) if at > existing.at => existing.at = at,
            Some(_) => {}
            None => list.push(RecentPage {
                id,
                title,
                space,
                at,
                source: "web".into(),
            }),
        }
    }
    list.sort_by_key(|p| std::cmp::Reverse(p.at));
    list.truncate(limit as usize);
    Ok(list)
}

pub async fn wiki_diff(ctx: &AppContext, page: &str, from: u64, to: u64) -> Result<String> {
    let c = ctx.confluence()?;
    let (old, new) = tokio::try_join!(c.version_storage(page, from), c.version_storage(page, to))?;
    Ok(diff::unified(&old, &new))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageVersion {
    pub title: String,
    pub version: u64,
    pub by: String,
    pub when: String,
}

pub async fn wiki_page_version(ctx: &AppContext, page: &str) -> Result<PageVersion> {
    let (title, version, by, when) = ctx.confluence()?.page_version(page).await?;
    Ok(PageVersion { title, version, by, when })
}

pub async fn wiki_add_comment(
    ctx: &AppContext,
    page: &str,
    parent: Option<&str>,
    text: &str,
) -> Result<Vec<WikiComment>> {
    if text.trim().is_empty() {
        return Err(Error::Other("评论内容为空".into()));
    }
    let c = ctx.confluence()?;
    c.add_comment(page, parent, &edit::plain_to_storage(text)).await?;
    c.comments(page).await
}

pub async fn wiki_set_task(ctx: &AppContext, page: &str, task: &str, done: bool) -> Result<()> {
    ctx.confluence()?.set_task_status(page, task, done).await?;
    let (p, t) = (page.to_string(), task.to_string());
    ctx.run_wiki_index(move |i| i.set_task_done(&p, &t, done)).await?;
    let id = seevon_workspace::wiki_todo_id(page, task);
    let changed = ctx
        .run_ws(move |ws| match ws.todo(&id)? {
            Some(todo) if todo.done != done && !todo.deleted => ws.set_todo_done(&id, done).map(|_| true),
            _ => Ok(false),
        })
        .await?;
    if changed {
        ctx.emit_empty(WORKSPACE_SYNCED_EVENT);
    }
    Ok(())
}

// ---------- 搜索 ----------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WikiSearchResult {
    pub source: &'static str,
    pub total: u32,
    pub hits: Vec<WikiHit>,
}

fn from_cql(h: CqlHit) -> WikiHit {
    WikiHit {
        id: h.id,
        kind: h.kind,
        title: h.title,
        space_key: h.space_key,
        space_name: h.space_name,
        ancestors: h.ancestors,
        author_name: h.author_name,
        modified: h.modified,
        snippet: h.snippet,
    }
}

pub async fn wiki_search(
    ctx: &AppContext,
    query: WikiQuery,
    server: bool,
    start: u32,
) -> Result<WikiSearchResult> {
    let local = ctx.config().wiki_tools.index_enabled
        && !server
        && !ctx.run_wiki_index(|i| i.is_empty()).await?;
    if local {
        let me = ctx.wiki_me().await.map(|(key, _)| key).unwrap_or_default();
        let hits = ctx.run_wiki_index(move |i| i.search(&query, &me)).await?;
        return Ok(WikiSearchResult {
            source: "local",
            total: hits.len() as u32,
            hits,
        });
    }
    let me = ctx.wiki_me().await.map(|(_, name)| name).unwrap_or_default();
    let cql = CqlQuery {
        text: query.text,
        space: query.space,
        mine: query.mine,
        days: query.days,
        kind: query.kind,
        label: String::new(),
        start,
        limit: query.limit,
    };
    let (total, hits) = ctx.confluence()?.cql_search(&cql, &me).await?;
    Ok(WikiSearchResult {
        source: "server",
        total,
        hits: hits.into_iter().map(from_cql).collect(),
    })
}

pub async fn wiki_issue_pages(ctx: &AppContext, key: &str) -> Result<Vec<WikiHit>> {
    let confluence = ctx.confluence()?;
    let linked = match ctx.jira() {
        Ok(jira) => jira.wiki_page_links(key).await.unwrap_or_default(),
        Err(_) => Vec::new(),
    };
    let use_index = ctx.config().wiki_tools.index_enabled && !ctx.run_wiki_index(|i| i.is_empty()).await?;
    let k = key.to_string();
    let mut pages: Vec<WikiHit> = if use_index {
        ctx.run_wiki_index(move |i| i.pages_with_issue(&k, 30)).await?
    } else {
        let q = CqlQuery {
            text: key.to_string(),
            limit: 20,
            ..Default::default()
        };
        confluence
            .cql_search(&q, "")
            .await
            .map(|(_, h)| h.into_iter().map(from_cql).collect())
            .unwrap_or_default()
    };
    let missing: Vec<String> = linked
        .into_iter()
        .filter(|id| !pages.iter().any(|p| &p.id == id))
        .collect();
    let ids = missing.clone();
    let known = ctx.run_wiki_index(move |i| i.titles(&ids)).await.unwrap_or_default();
    for id in missing {
        let found = known.iter().find(|(k, _, _)| *k == id);
        let (title, space) = match found {
            Some((_, title, space)) => (title.clone(), space.clone()),
            None => match confluence.page_version(&id).await {
                Ok((title, ..)) => (title, String::new()),
                Err(_) => continue,
            },
        };
        pages.push(WikiHit {
            id,
            kind: "page".into(),
            title,
            space_key: String::new(),
            space_name: space,
            ancestors: Vec::<Ancestor>::new(),
            author_name: String::new(),
            modified: String::new(),
            snippet: String::new(),
        });
    }
    Ok(pages)
}

// ---------- 无损编辑（兼容桌面端 + Agent 双步防呆编辑会话） ----------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditSession {
    pub page_id: Option<String>,
    pub title: String,
    pub space_key: String,
    pub version: u64,
    #[serde(flatten)]
    pub editable: Editable,
}

pub async fn wiki_edit(ctx: &AppContext, page: &str) -> Result<EditSession> {
    let id = resolve_page_id(ctx, page).await?;
    let p = ctx.confluence()?.page(&id).await?;
    Ok(EditSession {
        page_id: Some(p.id),
        title: p.title,
        space_key: p.space_key,
        version: p.version,
        editable: edit::to_editable(&p.storage)?,
    })
}

pub async fn wiki_new_page(
    ctx: &AppContext,
    space: String,
    template: Option<String>,
    storage: Option<String>,
) -> Result<EditSession> {
    let body = match (template, storage) {
        (Some(id), _) => edit::strip_template_variables(&ctx.confluence()?.template_storage(&id).await?),
        (None, Some(s)) => s,
        (None, None) => "<p></p>".into(),
    };
    Ok(EditSession {
        page_id: None,
        title: String::new(),
        space_key: space,
        version: 0,
        editable: edit::to_editable(&body)?,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavePreview {
    pub storage: String,
    pub diff: String,
    pub changed: bool,
}

pub async fn wiki_preview_save(
    ctx: &AppContext,
    page: Option<&str>,
    xhtml: &str,
    fragments: &[String],
) -> Result<SavePreview> {
    let storage = edit::from_editable(xhtml, fragments)?;
    let Some(page) = page else {
        return Ok(SavePreview {
            diff: String::new(),
            changed: true,
            storage,
        });
    };
    let current = ctx.confluence()?.page(page).await?;
    let diff = diff::unified(&current.storage, &storage);
    let changed = normalize_entities(&current.storage) != normalize_entities(&storage);
    Ok(SavePreview { changed, diff, storage })
}

pub async fn wiki_save(
    ctx: &AppContext,
    page: &str,
    title: &str,
    xhtml: &str,
    fragments: &[String],
    base_version: u64,
    minor_edit: bool,
    message: &str,
    attachment_ids: Option<&[String]>,
) -> Result<u64> {
    let title = title.trim();
    if title.is_empty() {
        return Err(Error::Other("页面标题不能为空".into()));
    }
    let storage = edit::from_editable(xhtml, fragments)?;
    if let Some(ids) = attachment_ids.filter(|ids| !ids.is_empty()) {
        let transfer = ctx.confluence_transfer()?;
        upload_staged(ctx, &transfer, page, base_version, ids).await?;
    }
    let version = ctx
        .confluence()?
        .save_page(page, title, &storage, base_version, minor_edit, message.trim())
        .await?;
    ctx.emit(WIKI_PAGE_CHANGED_EVENT, &page);
    wake_wiki_index(ctx);
    Ok(version)
}

pub async fn wiki_create(
    ctx: &AppContext,
    space: &str,
    parent: Option<&str>,
    title: &str,
    xhtml: &str,
    fragments: &[String],
) -> Result<String> {
    let title = title.trim();
    if title.is_empty() {
        return Err(Error::Other("页面标题不能为空".into()));
    }
    let storage = edit::from_editable(xhtml, fragments)?;
    let id = ctx.confluence()?.create_in(space, parent, title, &storage).await?;
    wake_wiki_index(ctx);
    Ok(id)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentPreparedEdit {
    pub edit_token: String,
    pub page_id: String,
    pub title: String,
    pub space_key: String,
    pub base_version: u64,
    pub editable_xhtml: String,
    pub placeholder_count: usize,
    pub instructions: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCommitResult {
    pub dry_run: bool,
    pub changed: bool,
    pub diff: String,
    pub new_version: Option<u64>,
    pub url: String,
}

/// 面向 Agent 的第一步：准备无损可编辑会话，将复杂宏隐藏为不可变占位标签并缓存还原表。
pub async fn wiki_agent_prepare_edit(ctx: &AppContext, page: &str) -> Result<AgentPreparedEdit> {
    let id = resolve_page_id(ctx, page).await?;
    let p = ctx.confluence()?.page(&id).await?;
    let editable = edit::to_editable(&p.storage)?;
    let token = Uuid::new_v4().simple().to_string();
    let placeholder_count = editable.fragments.len();
    let now = chrono::Utc::now().timestamp_millis();
    {
        let mut cache = ctx.wiki_edit_tokens.lock().unwrap();
        // 清理超过 2 小时的过期编辑会话
        cache.retain(|_, v| now - v.created_at_ms < 2 * 3600 * 1000);
        cache.insert(
            token.clone(),
            CachedWikiEdit {
                page_id: p.id.clone(),
                title: p.title.clone(),
                space_key: p.space_key.clone(),
                base_version: p.version,
                fragments: editable.fragments,
                created_at_ms: now,
            },
        );
    }
    Ok(AgentPreparedEdit {
        edit_token: token,
        page_id: p.id,
        title: p.title,
        space_key: p.space_key,
        base_version: p.version,
        editable_xhtml: editable.html,
        placeholder_count,
        instructions: "请仅修改需要调整的 XHTML 段落，完整保留所有带有 data-nwz-fragment 属性的占位标签不删改；先以 dry_run=true 调用提交工具核对 diff，确认无误后再以 dry_run=false 保存。".into(),
    })
}

/// 面向 Agent 的第二步：凭 `edit_token` 还原字节级无损 Storage，支持 `dry_run` 预览与乐观锁提交。
pub async fn wiki_agent_commit_edit(
    ctx: &AppContext,
    edit_token: &str,
    title: Option<&str>,
    editable_xhtml: &str,
    minor_edit: bool,
    message: &str,
    dry_run: bool,
) -> Result<AgentCommitResult> {
    let cached = ctx
        .wiki_edit_tokens
        .lock()
        .unwrap()
        .get(edit_token)
        .cloned()
        .ok_or_else(|| Error::Other("编辑会话（editToken）不存在或已过期，请重新执行 wiki_edit_prepare".into()))?;
    let preview = wiki_preview_save(ctx, Some(&cached.page_id), editable_xhtml, &cached.fragments).await?;
    let confluence = ctx.confluence()?;
    let url = confluence.page_url(&cached.page_id);
    if dry_run {
        return Ok(AgentCommitResult {
            dry_run: true,
            changed: preview.changed,
            diff: preview.diff,
            new_version: None,
            url,
        });
    }
    let final_title = title.map(str::trim).filter(|t| !t.is_empty()).unwrap_or(&cached.title);
    let version = wiki_save(
        ctx,
        &cached.page_id,
        final_title,
        editable_xhtml,
        &cached.fragments,
        cached.base_version,
        minor_edit,
        message,
        None,
    )
    .await?;
    ctx.wiki_edit_tokens.lock().unwrap().remove(edit_token);
    Ok(AgentCommitResult {
        dry_run: false,
        changed: preview.changed,
        diff: preview.diff,
        new_version: Some(version),
        url,
    })
}

// ---------- 草稿附件管理 ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum AttachmentSource {
    File { path: String },
    Clipboard { data: String, mime_type: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StagedAttachment {
    pub id: String,
    pub filename: String,
    pub original_name: String,
    pub mime_type: String,
}

fn draft_file_dir(ctx: &AppContext, id: &str) -> Result<PathBuf> {
    let id = Uuid::parse_str(id).map_err(|_| Error::Other("无法识别草稿附件".into()))?;
    Ok(ctx.paths.wiki_draft_files_dir().join(id.simple().to_string()))
}

fn file_name(path: &Path) -> Result<String> {
    let name = path
        .file_name()
        .ok_or_else(|| Error::Other("请选择文件".into()))?
        .to_string_lossy();
    validate_multipart_filename(&name)?;
    Ok(name.into_owned())
}

fn image_extension(mime: &str) -> Option<&'static str> {
    match mime {
        "image/png" => Some("png"),
        "image/jpeg" => Some("jpg"),
        "image/gif" => Some("gif"),
        "image/webp" => Some("webp"),
        "image/bmp" => Some("bmp"),
        "image/tiff" => Some("tiff"),
        "image/avif" => Some("avif"),
        _ => None,
    }
}

fn staged_filename(name: &str, id: &str) -> String {
    let (stem, ext) = name
        .rsplit_once('.')
        .filter(|(stem, ext)| !stem.is_empty() && ext.len() <= 16)
        .unwrap_or((name, ""));
    let suffix = format!("-{}", &id[..12]);
    let ext = if ext.is_empty() { String::new() } else { format!(".{ext}") };
    let stem = stem
        .chars()
        .scan(255 - suffix.len() - ext.len(), |remaining, ch| {
            *remaining = remaining.checked_sub(ch.len_utf8())?;
            Some(ch)
        })
        .collect::<String>();
    format!("{stem}{suffix}{ext}")
}

async fn write_staged(dir: &Path, file: &StagedAttachment, source: AttachmentSource) -> Result<()> {
    match source {
        AttachmentSource::File { path } => {
            if !fs::metadata(&path).await?.is_file() {
                return Err(Error::Other("请选择文件".into()));
            }
            fs::copy(path, dir.join("content")).await?;
        }
        AttachmentSource::Clipboard { data, .. } => {
            let bytes = tokio::task::spawn_blocking(move || base64::engine::general_purpose::STANDARD.decode(data))
                .await
                .map_err(|e| Error::Other(e.to_string()))?
                .map_err(|_| Error::Other("剪贴板中的图片无法读取".into()))?;
            fs::write(dir.join("content"), bytes).await?;
        }
    }
    fs::write(dir.join("metadata.json"), serde_json::to_vec(file)?).await?;
    Ok(())
}

pub async fn stage_attachment(ctx: &AppContext, source: AttachmentSource) -> Result<StagedAttachment> {
    let (original_name, mime_type) = match &source {
        AttachmentSource::File { path } => {
            let path = Path::new(path);
            (
                file_name(path)?,
                mime_guess::from_path(path).first_or_octet_stream().to_string(),
            )
        }
        AttachmentSource::Clipboard { mime_type, .. } => {
            let ext = image_extension(mime_type)
                .ok_or_else(|| Error::Other("无法识别剪贴板中的图片格式".into()))?;
            (format!("截图.{ext}"), mime_type.clone())
        }
    };
    let id = Uuid::new_v4().simple().to_string();
    let filename = staged_filename(&original_name, &id);
    let dir = draft_file_dir(ctx, &id)?;
    let file = StagedAttachment {
        id,
        filename,
        original_name,
        mime_type,
    };
    fs::create_dir_all(dir.parent().expect("草稿附件目录有上级目录")).await?;
    fs::create_dir(&dir).await?;
    if let Err(error) = write_staged(&dir, &file, source).await {
        let _ = fs::remove_dir_all(&dir).await;
        return Err(error);
    }
    Ok(file)
}

async fn staged(ctx: &AppContext, id: &str) -> Result<(PathBuf, StagedAttachment)> {
    let dir = draft_file_dir(ctx, id)?;
    let meta = fs::read(dir.join("metadata.json")).await.map_err(|e| {
        if e.kind() == ErrorKind::NotFound {
            Error::Other("本机草稿附件已找不到，请重新插入文件".into())
        } else {
            e.into()
        }
    })?;
    Ok((dir.join("content"), serde_json::from_slice(&meta)?))
}

pub async fn preview_staged(ctx: &AppContext, id: &str) -> Result<(Vec<u8>, Option<String>)> {
    let (path, file) = staged(ctx, id).await?;
    if image_extension(&file.mime_type).is_none() {
        return Err(Error::Other("此附件不能作为图片预览".into()));
    }
    Ok((fs::read(path).await?, Some(file.mime_type)))
}

pub async fn discard_attachments(ctx: &AppContext, ids: &[String]) -> Result<()> {
    for id in ids {
        let path = draft_file_dir(ctx, id)?;
        if let Err(error) = fs::remove_dir_all(path).await
            && error.kind() != ErrorKind::NotFound
        {
            return Err(error.into());
        }
    }
    Ok(())
}

pub async fn upload_staged(
    ctx: &AppContext,
    client: &ConfluenceClient,
    page: &str,
    base_version: u64,
    ids: &[String],
) -> Result<()> {
    client.page_at_version(page, base_version).await?;
    let mut pending = Vec::with_capacity(ids.len());
    for id in ids {
        pending.push(staged(ctx, id).await?);
    }
    let mut existing: HashSet<_> = client.attachment_names(page).await?.into_iter().collect();
    for (path, file) in pending {
        if existing.insert(file.filename.clone()) {
            client
                .attach_file(page, &file.filename, &file.mime_type, &path)
                .await
                .map_err(|error| Error::Other(format!("上传「{}」失败：{error}", file.original_name)))?;
        }
    }
    Ok(())
}

pub async fn upload_attachment(ctx: &AppContext, page: &str, path: &str) -> Result<()> {
    if page.is_empty() || !page.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(Error::Other("无法识别附件所属页面".into()));
    }
    let path = Path::new(path);
    let name = file_name(path)?;
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    ctx.confluence_transfer()?
        .attach_file(page, &name, mime.essence_str(), path)
        .await
}

// ---------- 本机 Wiki 索引库 ----------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WikiIndexStatus {
    pub enabled: bool,
    #[serde(flatten)]
    pub stats: WikiIndexStats,
    #[serde(flatten)]
    pub sync: WikiSyncState,
}

pub async fn wiki_index_status(ctx: &AppContext) -> Result<WikiIndexStatus> {
    let stats = ctx.run_wiki_index(|i| i.stats()).await?;
    Ok(WikiIndexStatus {
        enabled: ctx.config().wiki_tools.index_enabled,
        stats,
        sync: ctx.wiki_sync_state.lock().unwrap().clone(),
    })
}

pub async fn wiki_index_rebuild(ctx: &AppContext) -> Result<WikiIndexStatus> {
    ctx.run_wiki_index(|i| i.clear()).await?;
    wake_wiki_index(ctx);
    wiki_index_status(ctx).await
}

pub async fn save_wiki_tools_settings(
    ctx: &AppContext,
    settings: WikiToolsConfig,
) -> Result<WikiToolsConfig> {
    let mut config = ctx.config();
    let clean = |list: Vec<String>| -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for s in list.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
            if !out.contains(&s) {
                out.push(s);
            }
        }
        out
    };
    let settings = WikiToolsConfig {
        index_spaces: clean(settings.index_spaces),
        muted_pages: clean(settings.muted_pages),
        ..settings
    };
    config.wiki_tools = settings.clone();
    ctx.update_config(config)?;
    if settings.index_enabled {
        wake_wiki_index(ctx);
    }
    if !settings.task_todos {
        ctx.emit_empty(WIKI_INDEX_EVENT);
    }
    Ok(settings)
}

pub async fn sync_wiki_index_once(ctx: &AppContext) -> Result<usize> {
    let config = ctx.config().wiki_tools;
    let client = ctx.confluence()?;
    *ctx.wiki_sync_state.lock().unwrap() = WikiSyncState {
        running: true,
        progress: None,
        error: None,
    };
    ctx.emit_empty(WIKI_INDEX_EVENT);
    let scope = WikiScope {
        spaces: config.index_spaces.clone(),
    };
    let result = sync(&client, &ctx.wiki_index, &scope, |p| {
        ctx.wiki_sync_state.lock().unwrap().progress = Some(p);
        ctx.emit_empty(WIKI_INDEX_EVENT);
    })
    .await;
    let err_msg = result.as_ref().err().map(ToString::to_string);
    if err_msg.is_none() && config.task_todos {
        let _ = refresh_wiki_task_todos(ctx).await;
    }
    *ctx.wiki_sync_state.lock().unwrap() = WikiSyncState {
        running: false,
        progress: None,
        error: err_msg,
    };
    ctx.emit_empty(WIKI_INDEX_EVENT);
    result
}

pub async fn refresh_wiki_task_todos(ctx: &AppContext) -> Result<()> {
    let (me, _) = ctx.wiki_me().await?;
    let tasks = ctx.run_wiki_index(move |i| i.assigned_tasks(&me)).await?;
    let items: Vec<AssignedWikiTask> = tasks
        .into_iter()
        .map(|t| AssignedWikiTask {
            page_id: t.page_id,
            page_title: t.page_title,
            task_id: t.task.task_id,
            text: t.task.text,
            due: t.task.due,
        })
        .collect();
    let report = ctx.run_ws(move |ws| ws.sync_wiki_todos(&items)).await?;
    if report.added + report.completed + report.reopened > 0 {
        ctx.emit_empty(WORKSPACE_SYNCED_EVENT);
    }
    Ok(())
}

// ---------- 知识库 ↔ Jira / Wiki 沉淀与发布互通 ----------

pub async fn ws_wiki_page(ctx: &AppContext, page: &str) -> Result<PageView> {
    let id = parse_page_id(page).ok_or_else(|| Error::Other("无法识别的页面地址".into()))?;
    ctx.confluence()?.page_view(&id).await
}

pub fn asset_filename(id: &str, mime: &str) -> String {
    let ext = match mime {
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/svg+xml" => "svg",
        _ => "png",
    };
    format!("{id}.{ext}")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Published {
    pub url: String,
    pub updated: bool,
    pub doc: Option<Doc>,
}

fn published_url(confluence: &ConfluenceClient, page_id: &str, version: u64) -> String {
    format!("{}&pageVersion={version}", confluence.page_url(page_id))
}

fn parse_published(url: &str) -> Option<(String, u64)> {
    let id = parse_page_id(url)?;
    let version = url
        .split("pageVersion=")
        .nth(1)?
        .split(['&', '#'])
        .next()?
        .parse()
        .ok()?;
    Some((id, version))
}

/// 将前端已转换（或 Rust 转换）的 Storage 发布到 Wiki。
pub async fn ws_publish_to_wiki(
    ctx: &AppContext,
    doc_id: Option<String>,
    mode: Option<String>,
    parent: String,
    title: String,
    storage: String,
    assets: Vec<String>,
) -> Result<Published> {
    let confluence = ctx.confluence()?;
    let mode = mode.unwrap_or_else(|| "create".into());
    let mut storage = storage;
    let mut files = Vec::new();
    for id in assets {
        let lookup = id.clone();
        if let Some((mime, data)) = ctx.run_ws(move |ws| ws.asset(&lookup)).await? {
            let filename = asset_filename(&id, &mime);
            storage = storage.replace(&format!("ws-asset:{id}"), &filename);
            files.push((filename, mime, data));
        }
    }
    let (page_id, version, updated) = if mode == "create" {
        let parent_id = parse_page_id(&parent).ok_or_else(|| Error::Other("无法识别的上级页面地址".into()))?;
        let id = confluence.create_page(&parent_id, title.trim(), &storage).await?;
        (id, 1, false)
    } else {
        let id = doc_id.clone().ok_or_else(|| Error::Other("缺少知识库页面".into()))?;
        let doc = ctx
            .run_ws(move |ws| ws.doc(&id))
            .await?
            .ok_or_else(|| Error::Other("知识库页面不存在".into()))?;
        let (page_id, published_version) = doc
            .published_url
            .as_deref()
            .and_then(parse_published)
            .ok_or_else(|| Error::Other("这篇知识库页面还没有发布过".into()))?;
        let base = if mode == "overwrite" {
            confluence.page(&page_id).await?.version
        } else {
            published_version
        };
        let message = "从 Seevon 知识库更新";
        let version = confluence
            .save_page(&page_id, title.trim(), &storage, base, false, message)
            .await?;
        (page_id, version, true)
    };
    let existing = if updated {
        confluence.attachment_names(&page_id).await.unwrap_or_default()
    } else {
        Vec::new()
    };
    for (filename, mime, data) in files.into_iter().filter(|(name, ..)| !existing.contains(name)) {
        confluence.attach(&page_id, &filename, &mime, data).await?;
    }
    let url = published_url(&confluence, &page_id, version);
    let doc = match doc_id {
        Some(id) => {
            let u = url.clone();
            let updated_doc = ctx.run_ws(move |ws| ws.set_published(&id, &u)).await?;
            ctx.emit_empty(WORKSPACE_SYNCED_EVENT);
            Some(updated_doc)
        }
        None => None,
    };
    Ok(Published {
        url: confluence.page_url(&page_id),
        updated,
        doc,
    })
}

/// 纯后端一键发布知识库 Markdown 文档到 Confluence（供 CLI / MCP 直接调用）。
pub async fn publish_kb_doc_to_wiki(
    ctx: &AppContext,
    doc_id: &str,
    mode: &str,
    parent: Option<&str>,
) -> Result<Published> {
    let id_lookup = doc_id.to_string();
    let doc = ctx
        .run_ws(move |ws| ws.doc(&id_lookup))
        .await?
        .filter(|d| !d.deleted)
        .ok_or_else(|| Error::Other(format!("知识库文档不存在：{doc_id}")))?;
    let (storage, assets) = markdown_to_storage(&doc.content);
    ws_publish_to_wiki(
        ctx,
        Some(doc.id),
        Some(mode.to_string()),
        parent.unwrap_or_default().to_string(),
        doc.title,
        storage,
        assets,
    )
    .await
}

/// 将 Jira 问题（描述、自定义富文本字段、讨论评论）完整剪藏沉淀为知识库 Markdown 页面（下沉自 `kbImport.ts`）。
pub async fn clip_jira_to_kb(
    ctx: &AppContext,
    key: &str,
    parent_id: Option<String>,
) -> Result<Doc> {
    let jira = ctx.jira()?;
    let jira_base = ctx.config().base_url(Service::Jira)?.to_string();
    let (issue, editable) = tokio::join!(
        jira_ops::load_issue(ctx, &jira, key),
        async { jira.edit_fields(key).await.unwrap_or_default() },
    );
    let issue = issue?;
    let textareas: HashSet<String> = editable
        .into_iter()
        .filter(|f| f.kind == "textarea" && f.key != "description")
        .map(|f| f.key)
        .collect();
    let url = format!("{jira_base}/browse/{}", issue.summary.key);
    let res_suffix = issue
        .summary
        .resolution
        .as_deref()
        .map(|r| format!(" · {r}"))
        .unwrap_or_default();
    let mut parts = vec![format!(
        "> 来源：[{} {}]({}) · {} · {}{}",
        issue.summary.key,
        issue.summary.summary,
        url,
        issue.summary.issue_type.name,
        issue.summary.status.name,
        res_suffix
    )];
    if let Some(desc_html) = issue.description_html.as_deref().filter(|s| !s.is_empty()) {
        parts.push("## 问题描述".into());
        parts.push(html_to_markdown(desc_html, &jira_base));
    }
    for field in issue.fields.iter().filter(|f| f.html.is_some() || textareas.contains(&f.id)) {
        parts.push(format!("## {}", field.name));
        match &field.html {
            Some(html) => parts.push(html_to_markdown(html, &jira_base)),
            None => parts.push(field.text.clone()),
        }
    }
    if !issue.comments.is_empty() {
        parts.push("## 讨论记录".into());
        for c in &issue.comments {
            parts.push(format!("**{}** · {}", c.author, c.created));
            parts.push(html_to_markdown(&c.body_html, &jira_base));
        }
    }
    let input = DocInput {
        id: None,
        kind: "page".into(),
        title: issue.summary.summary,
        content: parts.join("\n\n"),
        parent_id,
        tags: Vec::new(),
        pinned: false,
        source_system: Some("jira".into()),
        source_key: Some(issue.summary.key),
        source_url: Some(url),
        published_url: None,
    };
    let doc = ctx.run_ws(move |ws| ws.save_doc(input)).await?;
    ctx.emit_empty(WORKSPACE_SYNCED_EVENT);
    Ok(doc)
}

/// 将 Confluence Wiki 页面剪藏（或更新剪藏 `reclip_doc_id`）为知识库 Markdown 页面（下沉自 `kbImport.ts`）。
pub async fn clip_wiki_to_kb(
    ctx: &AppContext,
    page: &str,
    parent_id: Option<String>,
    reclip_doc_id: Option<String>,
) -> Result<Doc> {
    let wiki_base = ctx.config().base_url(Service::Confluence)?.to_string();
    let page_id = resolve_page_id(ctx, page).await?;
    let view = ctx.confluence()?.page_view(&page_id).await?;
    let content = format!(
        "> 剪藏自 Wiki：[{}]({})\n\n{}",
        view.title,
        view.url,
        html_to_markdown(&view.html, &wiki_base)
    );
    let source_url = format!("{}&pageVersion={}", view.url, view.version);

    let input = if let Some(existing_id) = reclip_doc_id {
        let lookup = existing_id.clone();
        let old = ctx
            .run_ws(move |ws| ws.doc(&lookup))
            .await?
            .ok_or_else(|| Error::Other(format!("目标知识库文档不存在：{existing_id}")))?;
        DocInput {
            id: Some(old.id),
            kind: old.kind,
            title: old.title,
            content,
            parent_id: old.parent_id,
            tags: old.tags,
            pinned: old.pinned,
            source_system: Some("wiki".into()),
            source_key: Some(view.id),
            source_url: Some(source_url),
            published_url: old.published_url,
        }
    } else {
        DocInput {
            id: None,
            kind: "page".into(),
            title: view.title,
            content,
            parent_id,
            tags: Vec::new(),
            pinned: false,
            source_system: Some("wiki".into()),
            source_key: Some(view.id),
            source_url: Some(source_url),
            published_url: None,
        }
    };
    let doc = ctx.run_ws(move |ws| ws.save_doc(input)).await?;
    ctx.emit_empty(WORKSPACE_SYNCED_EVENT);
    Ok(doc)
}

pub fn wiki_users_map(list: Vec<(String, String)>) -> HashMap<String, String> {
    list.into_iter().collect()
}
