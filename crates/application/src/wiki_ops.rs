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
use seevon_document::convert::{html_to_markdown, markdown_comment_to_storage, markdown_to_storage};
use seevon_workspace::{AssignedWikiTask, Doc, DocInput};
use serde::{Deserialize, Serialize};
use tokio::fs;
use uuid::Uuid;

use crate::context::{
    ATTENTION_EVENT, AppContext, CachedWikiEdit, WIKI_INDEX_EVENT, WIKI_PAGE_CHANGED_EVENT,
    WORKSPACE_SYNCED_EVENT, WikiSyncState,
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
    ctx.cache_get(Service::Confluence, SPACES_CACHE)
}

pub async fn wiki_spaces(ctx: &AppContext) -> Result<Vec<SpaceOut>> {
    let scope = ctx.cache_scope(Service::Confluence);
    let confluence = ctx.confluence()?;
    let spaces: Vec<SpaceOut> = confluence
        .spaces()
        .await?
        .into_iter()
        .map(SpaceOut::from)
        .collect();
    scope.put(&ctx.cache, SPACES_CACHE, &spaces);
    Ok(spaces)
}

pub async fn wiki_page(ctx: &AppContext, page: &str) -> Result<PageDetail> {
    let scope = ctx.cache_scope(Service::Confluence);
    let confluence = ctx.confluence()?;
    let id = resolve_page_id(ctx, page).await?;
    let cache_key = format!("wiki-page-{id}");
    let detail = match confluence.page_detail(&id).await {
        Ok(detail) => {
            scope.put(&ctx.cache, &cache_key, &detail);
            detail
        }
        // 网络不可用时退回到请求发起时同一身份分区的离线缓存
        Err(e) if e.is_network() => match scope.get::<PageDetail>(&ctx.cache, &cache_key) {
            Some(cached) => PageDetail {
                offline: true,
                can_edit: false,
                ..cached
            },
            None => return Err(e),
        },
        Err(e) => return Err(e),
    };
    let (id, title, space) = (
        detail.id.clone(),
        detail.title.clone(),
        detail.space_name.clone(),
    );
    let _ = ctx
        .run_wiki_index(move |i| i.mark_viewed(&id, &title, &space))
        .await;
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
    Ok(PageVersion {
        title,
        version,
        by,
        when,
    })
}

pub async fn wiki_add_comment(
    ctx: &AppContext,
    page: &str,
    parent: Option<&str>,
    text: &str,
    markdown: bool,
) -> Result<Vec<WikiComment>> {
    if text.trim().is_empty() {
        return Err(Error::Other("评论内容为空".into()));
    }
    let storage = if markdown {
        markdown_comment_to_storage(text)
    } else {
        edit::plain_to_storage(text)
    };
    let c = ctx.confluence()?;
    c.add_comment(page, parent, &storage).await?;
    c.comments(page).await
}

pub async fn wiki_set_task(ctx: &AppContext, page: &str, task: &str, done: bool) -> Result<()> {
    ctx.confluence()?.set_task_status(page, task, done).await?;
    let (p, t) = (page.to_string(), task.to_string());
    ctx.run_wiki_index(move |i| i.set_task_done(&p, &t, done))
        .await?;
    let id = seevon_workspace::wiki_todo_id(page, task);
    let changed = ctx
        .run_ws(move |ws| match ws.todo(&id)? {
            Some(todo) if todo.done != done && !todo.deleted => {
                ws.set_todo_done(&id, done).map(|_| true)
            }
            _ => Ok(false),
        })
        .await?;
    if changed {
        ctx.emit_empty(WORKSPACE_SYNCED_EVENT);
        ctx.emit_empty(ATTENTION_EVENT);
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
    let me = ctx
        .wiki_me()
        .await
        .map(|(_, name)| name)
        .unwrap_or_default();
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
    let use_index =
        ctx.config().wiki_tools.index_enabled && !ctx.run_wiki_index(|i| i.is_empty()).await?;
    let k = key.to_string();
    let mut pages: Vec<WikiHit> = if use_index {
        ctx.run_wiki_index(move |i| i.pages_with_issue(&k, 30))
            .await?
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
    let known = ctx
        .run_wiki_index(move |i| i.titles(&ids))
        .await
        .unwrap_or_default();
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
        (Some(id), _) => {
            edit::strip_template_variables(&ctx.confluence()?.template_storage(&id).await?)
        }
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
    Ok(SavePreview {
        changed,
        diff,
        storage,
    })
}

#[allow(
    clippy::too_many_arguments,
    reason = "维持现有 Wiki 保存接口的命名参数兼容性"
)]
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
        .save_page(
            page,
            title,
            &storage,
            base_version,
            minor_edit,
            message.trim(),
        )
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
    let id = ctx
        .confluence()?
        .create_in(space, parent, title, &storage)
        .await?;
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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WikiConflictDiff {
    pub remote_version: u64,
    pub remote_title: String,
    pub remote_updated_by: String,
    pub remote_updated_when: String,
    pub diff: String,
}

fn storage_diff(old_storage: &str, new_storage: &str) -> String {
    let d = diff::unified(old_storage, new_storage);
    if d.is_empty() && normalize_entities(old_storage) != normalize_entities(new_storage) {
        diff::text_diff(old_storage, new_storage)
    } else {
        d
    }
}

fn truncate_conflict_diff(s: &str, max_chars: usize) -> String {
    match s.char_indices().nth(max_chars) {
        Some((idx, _)) => format!("{}…", &s[..idx]),
        None => s.to_string(),
    }
}

fn build_wiki_conflict_error(
    base_version: u64,
    remote: &seevon_confluence::Page,
    local_storage: &str,
) -> Error {
    let summary = truncate_conflict_diff(storage_diff(&remote.storage, local_storage).trim(), 1200);
    let by = if remote.modified_by.trim().is_empty() {
        "其他协作者"
    } else {
        remote.modified_by.trim()
    };
    let diff_part = if summary.is_empty() {
        "（正文内容与远端最新版本一致）".to_string()
    } else {
        format!(
            "\n冲突差异摘要（远端 v{} vs 本地草稿）：\n{}",
            remote.version, summary
        )
    };
    Error::Conflict(format!(
        "远端页面版本冲突：远端最新版本为 v{}（由 {} 更新），本地编辑基准为 v{}。请刷新或重新准备编辑会话后再提交。{}",
        remote.version, by, base_version, diff_part
    ))
}

const WIKI_EDIT_TTL_MS: i64 = 2 * 3600 * 1000;

fn wiki_edit_sessions_dir(ctx: &AppContext) -> PathBuf {
    ctx.paths.cache_dir.join("wiki-edit-sessions")
}

fn valid_edit_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= 64
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn store_wiki_edit_session(
    ctx: &AppContext,
    token: &str,
    session: &CachedWikiEdit,
    now_ms: i64,
) -> Result<()> {
    let dir = wiki_edit_sessions_dir(ctx);
    std::fs::create_dir_all(&dir)?;
    // 顺手清理超过 2 小时的过期会话文件
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let expired = std::fs::read_to_string(&path)
                .ok()
                .and_then(|raw| serde_json::from_str::<CachedWikiEdit>(&raw).ok())
                .is_none_or(|s| now_ms - s.created_at_ms >= WIKI_EDIT_TTL_MS);
            if expired {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
    let path = dir.join(format!("{token}.json"));
    let tmp = dir.join(format!(".{token}.json.tmp"));
    let text = serde_json::to_string(session)?;
    {
        use std::io::Write;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        let mut f = opts.open(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, &path)?;
    ctx.wiki_edit_tokens
        .lock()
        .unwrap()
        .insert(token.to_string(), session.clone());
    Ok(())
}

fn load_wiki_edit_session(ctx: &AppContext, token: &str) -> Result<CachedWikiEdit> {
    if !valid_edit_token(token) {
        return Err(Error::Other("非法的编辑会话令牌（editToken）".into()));
    }
    let now_ms = chrono::Utc::now().timestamp_millis();
    let current_base = ctx.config().base_url(Service::Confluence)?.to_string();
    let path = wiki_edit_sessions_dir(ctx).join(format!("{token}.json"));
    let from_disk = std::fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<CachedWikiEdit>(&raw).ok());
    let session = match from_disk {
        Some(s) => s,
        None => ctx
            .wiki_edit_tokens
            .lock()
            .unwrap()
            .get(token)
            .cloned()
            .ok_or_else(|| {
                Error::Other(
                    "编辑会话（editToken）不存在或已过期，请重新执行 wiki_edit_prepare".into(),
                )
            })?,
    };
    if now_ms - session.created_at_ms >= WIKI_EDIT_TTL_MS {
        let _ = remove_wiki_edit_session(ctx, token);
        return Err(Error::Other(
            "编辑会话（editToken）已超过 2 小时有效期，请重新执行 wiki_edit_prepare".into(),
        ));
    }
    if !session.base_url.is_empty() && session.base_url != current_base {
        return Err(Error::Conflict(
            "当前 Confluence 实例地址已变更，原编辑会话失效，请重新执行 wiki_edit_prepare".into(),
        ));
    }
    Ok(session)
}

fn remove_wiki_edit_session(ctx: &AppContext, token: &str) -> Result<()> {
    ctx.wiki_edit_tokens.lock().unwrap().remove(token);
    if valid_edit_token(token) {
        let path = wiki_edit_sessions_dir(ctx).join(format!("{token}.json"));
        let _ = std::fs::remove_file(path);
    }
    Ok(())
}

/// 面向 Agent / CLI 的第一步：准备无损可编辑会话，将复杂宏隐藏为不可变占位标签并落盘短期还原表。
pub async fn wiki_agent_prepare_edit(ctx: &AppContext, page: &str) -> Result<AgentPreparedEdit> {
    let id = resolve_page_id(ctx, page).await?;
    let confluence = ctx.confluence()?;
    let base_url = confluence.base_url().trim_end_matches('/').to_string();
    let p = confluence.page(&id).await?;
    let editable = edit::to_editable(&p.storage)?;
    let token = Uuid::new_v4().simple().to_string();
    let placeholder_count = editable.fragments.len();
    let now = chrono::Utc::now().timestamp_millis();
    store_wiki_edit_session(
        ctx,
        &token,
        &CachedWikiEdit {
            base_url,
            page_id: p.id.clone(),
            title: p.title.clone(),
            space_key: p.space_key.clone(),
            base_version: p.version,
            fragments: editable.fragments,
            created_at_ms: now,
        },
        now,
    )?;
    Ok(AgentPreparedEdit {
        edit_token: token,
        page_id: p.id,
        title: p.title,
        space_key: p.space_key,
        base_version: p.version,
        editable_xhtml: editable.html,
        placeholder_count,
        instructions: "请仅修改需要调整的普通 XHTML 段落，完整保留所有带有 data-sv / data-sv-open / data-sv-close 属性的受保护占位标签（或 <!--seevon:N--> 标记）不删改；先以 dry_run=true 预览核对 diff，确认无误后再以 dry_run=false 保存。".into(),
    })
}

fn render_agent_preview_storage(input: &str, fragments: &[String]) -> Result<String> {
    let trimmed = input.trim_start();
    let looks_like_xhtml = input.contains("data-sv")
        || (trimmed.starts_with('<') && !trimmed.starts_with("<!--seevon:"));
    if looks_like_xhtml {
        return edit::from_editable_preserving_all(input, fragments);
    }
    let (converted, _) = markdown_to_storage(input);
    let (cleaned, _) = seevon_document::strip_ws_asset_placeholders(&converted);
    let unescaped = cleaned
        .replace("<p>&lt;!--seevon:", "<!--seevon:")
        .replace("--&gt;</p>", "-->")
        .replace("&lt;!--seevon:", "<!--seevon:")
        .replace("--&gt;", "-->");
    edit::from_editable_preserving_all(&unescaped, fragments)
}

/// 面向 Agent / CLI 的只读编辑预览：复用 `wiki_edit_tokens` 缓存会话生成新 XHTML Storage 与段落统一 Diff，不向 Confluence 发起保存写请求。
pub async fn agent_preview_edit(
    ctx: &AppContext,
    edit_token: &str,
    markdown: &str,
) -> Result<AgentCommitResult> {
    let cached = load_wiki_edit_session(ctx, edit_token)?;
    let storage = render_agent_preview_storage(markdown, &cached.fragments)?;
    let confluence = ctx.confluence()?;
    let current = confluence.page(&cached.page_id).await?;
    let diff_text = storage_diff(&current.storage, &storage);
    let changed = normalize_entities(&current.storage) != normalize_entities(&storage);
    let url = confluence.page_url(&cached.page_id);
    Ok(AgentCommitResult {
        dry_run: true,
        changed,
        diff: diff_text,
        new_version: None,
        url,
    })
}

/// 拉取远端最新 Wiki 页面，将用户本地草稿重建为 Storage 后与远端最新 Storage 做段落/文本冲突差异对比。
pub async fn wiki_conflict_diff(
    ctx: &AppContext,
    page_id: &str,
    draft_html: &str,
    draft_fragments: &[String],
) -> Result<WikiConflictDiff> {
    let id = resolve_page_id(ctx, page_id).await?;
    let draft_storage = edit::from_editable(draft_html, draft_fragments)?;
    let remote = ctx.confluence()?.page(&id).await?;
    let diff_text = storage_diff(&remote.storage, &draft_storage);
    Ok(WikiConflictDiff {
        remote_version: remote.version,
        remote_title: remote.title,
        remote_updated_by: remote.modified_by,
        remote_updated_when: remote.modified_at,
        diff: diff_text,
    })
}

/// 面向 Agent / CLI 的第二步：凭 `edit_token` 还原字节级无损 Storage，支持跨进程 `dry_run` 预览与乐观锁提交。
pub async fn wiki_agent_commit_edit(
    ctx: &AppContext,
    edit_token: &str,
    title: Option<&str>,
    editable_xhtml: &str,
    minor_edit: bool,
    message: &str,
    dry_run: bool,
) -> Result<AgentCommitResult> {
    let cached = load_wiki_edit_session(ctx, edit_token)?;
    let storage = edit::from_editable_preserving_all(editable_xhtml, &cached.fragments)?;
    let confluence = ctx.confluence()?;
    let current = confluence.page(&cached.page_id).await?;
    let diff_text = storage_diff(&current.storage, &storage);
    let changed = normalize_entities(&current.storage) != normalize_entities(&storage);
    let url = confluence.page_url(&cached.page_id);
    if dry_run {
        return Ok(AgentCommitResult {
            dry_run: true,
            changed,
            diff: diff_text,
            new_version: None,
            url,
        });
    }
    if current.version != cached.base_version {
        return Err(build_wiki_conflict_error(
            cached.base_version,
            &current,
            &storage,
        ));
    }
    let final_title = title
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .unwrap_or(&cached.title);
    if final_title.trim().is_empty() {
        return Err(Error::Other("页面标题不能为空".into()));
    }
    let version = match confluence
        .save_page(
            &cached.page_id,
            final_title.trim(),
            &storage,
            cached.base_version,
            minor_edit,
            message.trim(),
        )
        .await
    {
        Ok(ver) => ver,
        Err(Error::Conflict(raw_msg)) => {
            if let Ok(latest) = confluence.page(&cached.page_id).await {
                return Err(build_wiki_conflict_error(
                    cached.base_version,
                    &latest,
                    &storage,
                ));
            }
            return Err(Error::Conflict(raw_msg));
        }
        Err(other) => return Err(other),
    };
    ctx.emit(WIKI_PAGE_CHANGED_EVENT, &cached.page_id);
    wake_wiki_index(ctx);
    let _ = remove_wiki_edit_session(ctx, edit_token);
    Ok(AgentCommitResult {
        dry_run: false,
        changed,
        diff: diff_text,
        new_version: Some(version),
        url,
    })
}

// ---------- 草稿附件管理 ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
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
    Ok(ctx
        .paths
        .wiki_draft_files_dir()
        .join(id.simple().to_string()))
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
    let ext = if ext.is_empty() {
        String::new()
    } else {
        format!(".{ext}")
    };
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
            let bytes = tokio::task::spawn_blocking(move || {
                base64::engine::general_purpose::STANDARD.decode(data)
            })
            .await
            .map_err(|e| Error::Other(e.to_string()))?
            .map_err(|_| Error::Other("剪贴板中的图片无法读取".into()))?;
            fs::write(dir.join("content"), bytes).await?;
        }
    }
    fs::write(dir.join("metadata.json"), serde_json::to_vec(file)?).await?;
    Ok(())
}

pub async fn stage_attachment(
    ctx: &AppContext,
    source: AttachmentSource,
) -> Result<StagedAttachment> {
    let (original_name, mime_type) = match &source {
        AttachmentSource::File { path } => {
            let path = Path::new(path);
            (
                file_name(path)?,
                mime_guess::from_path(path)
                    .first_or_octet_stream()
                    .to_string(),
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

pub async fn pending_staged(
    ctx: &AppContext,
    client: &ConfluenceClient,
    page: &str,
    base_version: u64,
    ids: &[String],
) -> Result<Vec<(PathBuf, StagedAttachment)>> {
    client.page_at_version(page, base_version).await?;
    let mut pending = Vec::with_capacity(ids.len());
    for id in ids {
        pending.push(staged(ctx, id).await?);
    }
    let mut existing: HashSet<_> = client.attachment_names(page).await?.into_iter().collect();
    pending.retain(|(_, file)| existing.insert(file.filename.clone()));
    Ok(pending)
}

pub async fn upload_staged(
    ctx: &AppContext,
    client: &ConfluenceClient,
    page: &str,
    base_version: u64,
    ids: &[String],
) -> Result<()> {
    for (path, file) in pending_staged(ctx, client, page, base_version, ids).await? {
        client
            .attach_file(page, &file.filename, &file.mime_type, &path)
            .await
            .map_err(|error| {
                Error::Other(format!("上传「{}」失败：{error}", file.original_name))
            })?;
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
        for s in list
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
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
        ctx.emit_empty(ATTENTION_EVENT);
    }
    Ok(())
}

// ---------- 知识库 ↔ Jira / Wiki 沉淀与发布互通 ----------

/// 将知识库 Markdown 转为 Confluence Storage：
/// - 若传入已存在的 `page_id`，自动将引用的 `ws://asset/<id>` 本地图片作为附件上传并替换为真实文件名；
/// - 若 `page_id` 为 `None`（新建页面预填阶段），调用 `seevon_document::strip_ws_asset_placeholders` 干净剥离未上传的 `ws-asset:<id>` 标签并返回剥离数量。
pub async fn clean_or_upload_kb_storage(
    ctx: &AppContext,
    markdown: &str,
    page_id: Option<&str>,
) -> Result<(String, usize)> {
    let (mut storage, assets) = markdown_to_storage(markdown);
    let Some(raw_page_id) = page_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(seevon_document::strip_ws_asset_placeholders(&storage));
    };
    if !assets.is_empty() {
        let resolved_id = resolve_page_id(ctx, raw_page_id).await?;
        let confluence = ctx.confluence_transfer()?;
        let mut existing: HashSet<String> = confluence
            .attachment_names(&resolved_id)
            .await?
            .into_iter()
            .collect();
        for id in assets {
            let lookup = id.clone();
            if let Some((mime, data)) = ctx.run_ws(move |ws| ws.asset(&lookup)).await? {
                let filename = asset_filename(&id, &mime);
                if existing.insert(filename.clone()) {
                    confluence
                        .attach(&resolved_id, &filename, &mime, data)
                        .await?;
                }
                storage = storage.replace(&format!("ws-asset:{id}"), &filename);
            }
        }
    }
    Ok(seevon_document::strip_ws_asset_placeholders(&storage))
}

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

fn published_url(
    confluence: &ConfluenceClient,
    page_id: &str,
    version: u64,
    pending_attachments: bool,
) -> String {
    if pending_attachments {
        format!(
            "{}&pageVersion={version}&pendingAttachments=1",
            confluence.page_url(page_id)
        )
    } else {
        format!("{}&pageVersion={version}", confluence.page_url(page_id))
    }
}

fn parse_published(url: &str) -> Option<(String, u64, bool)> {
    let id = parse_page_id(url)?;
    let version = url
        .split("pageVersion=")
        .nth(1)?
        .split(['&', '#'])
        .next()?
        .parse()
        .ok()?;
    let pending = url.contains("pendingAttachments=1");
    Some((id, version, pending))
}

fn matches_confluence_instance(published_url: &str, base_url: &str) -> bool {
    let Ok(pub_root) = seevon_core::config::normalize_base_url(published_url) else {
        return false;
    };
    let Ok(cur_root) = seevon_core::config::normalize_base_url(base_url) else {
        return false;
    };
    !cur_root.is_empty() && pub_root == cur_root
}

async fn persist_doc_published(
    ctx: &AppContext,
    doc_id: &Option<String>,
    url: String,
) -> Result<Option<Doc>> {
    match doc_id {
        Some(id) => {
            let doc_id_owned = id.clone();
            let updated_doc = ctx
                .run_ws(move |ws| ws.set_published(&doc_id_owned, &url))
                .await?;
            ctx.emit_empty(WORKSPACE_SYNCED_EVENT);
            Ok(Some(updated_doc))
        }
        None => Ok(None),
    }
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
    let trimmed_title = title.trim();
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

    let existing_doc = match &doc_id {
        Some(id) => {
            let lookup = id.clone();
            ctx.run_ws(move |ws| ws.doc(&lookup)).await?
        }
        None => None,
    };

    // 若上一次创建页面后在上传附件阶段中断，直接重试 create 时自动衔接到已创建的同实例页面补传附件，避免同名冲突与重复创建
    let resume_incomplete_create = mode == "create"
        && existing_doc
            .as_ref()
            .and_then(|d| d.published_url.as_deref())
            .is_some_and(|u| {
                matches_confluence_instance(u, confluence.base_url())
                    && parse_published(u).is_some_and(|(_, _, pending)| pending)
            });

    let (page_id, version, updated) = if mode == "create" && !resume_incomplete_create {
        let parent_id =
            parse_page_id(&parent).ok_or_else(|| Error::Other("无法识别的上级页面地址".into()))?;
        let id = confluence
            .create_page(&parent_id, trimmed_title, &storage)
            .await?;
        (id, 1, false)
    } else {
        let doc = existing_doc.ok_or_else(|| {
            if doc_id.is_some() {
                Error::Other("知识库页面不存在".into())
            } else {
                Error::Other("缺少知识库页面".into())
            }
        })?;
        let raw_published_url = doc
            .published_url
            .as_deref()
            .ok_or_else(|| Error::Other("这篇知识库页面还没有发布过".into()))?;
        if !matches_confluence_instance(raw_published_url, confluence.base_url()) {
            return Err(Error::Conflict(
                "这篇知识库页面发布在另一个 Confluence 实例，无法直接更新当前实例；请选择新建页面重新发布".into(),
            ));
        }
        let (page_id, published_version, _) = parse_published(raw_published_url)
            .ok_or_else(|| Error::Other("这篇知识库页面还没有发布过".into()))?;
        let remote = confluence.page(&page_id).await?;
        let base = if mode == "overwrite" {
            remote.version
        } else if remote.version != published_version {
            return Err(Error::Conflict(format!(
                "远端页面已更新至版本 {}（本地记录版本 {}），请刷新确认或选择覆盖发布",
                remote.version, published_version
            )));
        } else {
            published_version
        };
        // 若远端正文与标题已与本次提交一致（例如上次仅部分附件失败后的重试），跳过重复保存避免版本号无谓递增
        let version = if remote.title.trim() == trimmed_title
            && normalize_entities(&remote.storage) == normalize_entities(&storage)
        {
            remote.version
        } else {
            let message = "从 Seevon 知识库更新";
            confluence
                .save_page(&page_id, trimmed_title, &storage, base, false, message)
                .await?
        };
        (page_id, version, !resume_incomplete_create)
    };

    // 正文已成功落入远端：在上传附件前先持久化发布记录，确保中途任一附件失败后可安全续传
    let mut saved_doc = if !files.is_empty() {
        persist_doc_published(
            ctx,
            &doc_id,
            published_url(&confluence, &page_id, version, true),
        )
        .await?
    } else {
        None
    };

    if !files.is_empty() {
        let existing = if updated || resume_incomplete_create {
            confluence.attachment_names(&page_id).await?
        } else {
            Vec::new()
        };
        for (filename, mime, data) in files
            .into_iter()
            .filter(|(name, ..)| !existing.contains(name))
        {
            confluence.attach(&page_id, &filename, &mime, data).await?;
        }
    }

    let final_url = published_url(&confluence, &page_id, version, false);
    if doc_id.is_some() {
        saved_doc = persist_doc_published(ctx, &doc_id, final_url).await?;
    }
    Ok(Published {
        url: confluence.page_url(&page_id),
        updated,
        doc: saved_doc,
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
    let (issue, editable) = tokio::join!(jira_ops::load_issue(ctx, &jira, key), async {
        jira.edit_fields(key).await.unwrap_or_default()
    },);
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
    for field in issue
        .fields
        .iter()
        .filter(|f| f.html.is_some() || textareas.contains(&f.id))
    {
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
        attachments: None,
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
            attachments: Some(old.attachments),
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
            attachments: None,
        }
    };
    let doc = ctx.run_ws(move |ws| ws.save_doc(input)).await?;
    ctx.emit_empty(WORKSPACE_SYNCED_EVENT);
    Ok(doc)
}

pub fn wiki_users_map(list: Vec<(String, String)>) -> HashMap<String, String> {
    list.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::NoopEventSink;
    use seevon_core::AppPaths;
    use seevon_core::secrets::{Secret, Store};
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[derive(Default)]
    struct MockWikiState {
        pages: HashMap<String, (String, u64, String)>, // id -> (title, version, storage)
        attachments: HashMap<String, Vec<String>>,     // page_id -> filenames
        created_count: usize,
        fail_second_attach_once: bool,
        attach_calls: usize,
    }

    async fn spawn_mock_confluence(state: Arc<Mutex<MockWikiState>>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let st = state.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut header_end = None;
                    let mut tmp = [0u8; 4096];
                    loop {
                        let Ok(n) = stream.read(&mut tmp).await else {
                            return;
                        };
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        if header_end.is_none()
                            && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                        {
                            header_end = Some(pos + 4);
                        }
                        if let Some(hend) = header_end {
                            let head_str = String::from_utf8_lossy(&buf[..hend]);
                            let cl = head_str
                                .lines()
                                .find_map(|l| {
                                    let (k, v) = l.split_once(':')?;
                                    k.eq_ignore_ascii_case("content-length")
                                        .then(|| v.trim().parse::<usize>().ok())
                                        .flatten()
                                })
                                .unwrap_or(0);
                            if buf.len() >= hend + cl {
                                break;
                            }
                        }
                    }
                    let Some(hend) = header_end else { return };
                    let head_str = String::from_utf8_lossy(&buf[..hend]).into_owned();
                    let req_line = head_str.lines().next().unwrap_or_default();
                    let mut parts = req_line.split_whitespace();
                    let method = parts.next().unwrap_or_default();
                    let full_path = parts.next().unwrap_or_default();
                    let path = full_path.split('?').next().unwrap_or(full_path);
                    let body_bytes = &buf[hend..];

                    let (status, resp_json) = {
                        let mut guard = st.lock().unwrap();
                        if method == "GET" && path.ends_with("/child/attachment") {
                            let page_id = path
                                .trim_start_matches("/rest/api/content/")
                                .trim_end_matches("/child/attachment");
                            let names = guard.attachments.get(page_id).cloned().unwrap_or_default();
                            let results: Vec<Value> = names
                                .into_iter()
                                .enumerate()
                                .map(|(i, name)| json!({ "id": format!("att-{i}"), "title": name }))
                                .collect();
                            ("200 OK", json!({ "results": results }))
                        } else if method == "POST" && path.ends_with("/child/attachment") {
                            let page_id = path
                                .trim_start_matches("/rest/api/content/")
                                .trim_end_matches("/child/attachment")
                                .to_string();
                            guard.attach_calls += 1;
                            if guard.fail_second_attach_once && guard.attach_calls == 2 {
                                guard.fail_second_attach_once = false;
                                (
                                    "500 Internal Server Error",
                                    json!({ "message": "simulated upload failure" }),
                                )
                            } else {
                                let raw_body = String::from_utf8_lossy(body_bytes);
                                if let Some(fname) = raw_body
                                    .split("filename=\"")
                                    .nth(1)
                                    .and_then(|s| s.split('"').next())
                                {
                                    guard
                                        .attachments
                                        .entry(page_id)
                                        .or_default()
                                        .push(fname.to_string());
                                }
                                ("200 OK", json!({ "results": [] }))
                            }
                        } else if method == "GET" && path.starts_with("/rest/api/content/") {
                            let id = path.trim_start_matches("/rest/api/content/");
                            if let Some((title, ver, storage)) = guard.pages.get(id).cloned() {
                                (
                                    "200 OK",
                                    json!({
                                        "id": id,
                                        "title": title,
                                        "space": { "key": "ENG" },
                                        "version": { "number": ver },
                                        "body": { "storage": { "value": storage } }
                                    }),
                                )
                            } else {
                                ("404 Not Found", json!({ "message": "not found" }))
                            }
                        } else if method == "POST" && path == "/rest/api/content" {
                            let payload: Value = serde_json::from_slice(body_bytes).unwrap();
                            guard.created_count += 1;
                            let id = format!("{}", 100 + guard.created_count - 1);
                            let title = payload["title"].as_str().unwrap_or_default().to_string();
                            let storage = payload["body"]["storage"]["value"]
                                .as_str()
                                .unwrap_or_default()
                                .to_string();
                            guard.pages.insert(id.clone(), (title, 1, storage));
                            ("200 OK", json!({ "id": id }))
                        } else if method == "PUT" && path.starts_with("/rest/api/content/") {
                            let id = path.trim_start_matches("/rest/api/content/").to_string();
                            let payload: Value = serde_json::from_slice(body_bytes).unwrap();
                            let ver = payload["version"]["number"].as_u64().unwrap_or(1);
                            let title = payload["title"].as_str().unwrap_or_default().to_string();
                            let storage = payload["body"]["storage"]["value"]
                                .as_str()
                                .unwrap_or_default()
                                .to_string();
                            guard.pages.insert(id.clone(), (title, ver, storage));
                            ("200 OK", json!({ "id": id }))
                        } else {
                            ("404 Not Found", json!({}))
                        }
                    };

                    let body_out = serde_json::to_vec(&resp_json).unwrap();
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body_out.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.write_all(&body_out).await;
                });
            }
        });
        base
    }

    fn open_ctx_with_wiki(paths: AppPaths, base_url: &str) -> Arc<AppContext> {
        let ctx = AppContext::open(
            paths.clone(),
            Store::File(paths.dev_credentials_file()),
            Arc::new(NoopEventSink),
            false,
        )
        .unwrap();
        let mut cfg = ctx.config();
        cfg.confluence.base_url = base_url.to_string();
        ctx.update_config(cfg).unwrap();
        ctx.set_secret(Service::Confluence, Secret::Token, "pat-wiki")
            .unwrap();
        ctx
    }

    #[tokio::test]
    async fn cross_process_agent_wiki_edit_preserves_macros_and_isolates_profiles() {
        let original = r#"<ac:layout><ac:layout-section ac:type="single"><ac:layout-cell><p>旧段落</p><ac:structured-macro ac:name="jira" ac:schema-version="1"><ac:parameter ac:name="key">SV-1</ac:parameter></ac:structured-macro></ac:layout-cell></ac:layout-section></ac:layout>"#;
        let mock_state = Arc::new(Mutex::new(MockWikiState::default()));
        mock_state
            .lock()
            .unwrap()
            .pages
            .insert("55".into(), ("架构规范".into(), 3, original.into()));
        let base_url = spawn_mock_confluence(mock_state.clone()).await;

        let dir = tempfile::tempdir().unwrap();
        let base_paths = AppPaths::from_home(dir.path());
        let p_alpha = base_paths.with_profile("alpha").unwrap();
        let p_beta = base_paths.with_profile("beta").unwrap();

        // 进程 1（Profile alpha）：执行 prepare 后直接释放整个 AppContext
        let prepared = {
            let ctx1 = open_ctx_with_wiki(p_alpha.clone(), &base_url);
            wiki_agent_prepare_edit(&ctx1, "55").await.unwrap()
        };

        // 另一 Profile beta 不得读取 alpha 的编辑会话
        let ctx_beta = open_ctx_with_wiki(p_beta, &base_url);
        assert!(
            wiki_agent_commit_edit(
                &ctx_beta,
                &prepared.edit_token,
                None,
                &prepared.editable_xhtml,
                true,
                "",
                true
            )
            .await
            .is_err()
        );

        // 进程 2（Profile alpha 新实例）：跨进程预览并提交段落修改，原宏与容器逐字节保留
        let ctx2 = open_ctx_with_wiki(p_alpha, &base_url);
        let edited_xhtml = prepared
            .editable_xhtml
            .replacen("<p>旧段落</p>", "<p>新段落</p>", 1);
        let preview = wiki_agent_commit_edit(
            &ctx2,
            &prepared.edit_token,
            None,
            &edited_xhtml,
            true,
            "",
            true,
        )
        .await
        .unwrap();
        assert!(preview.dry_run);
        assert!(preview.changed);

        let committed = wiki_agent_commit_edit(
            &ctx2,
            &prepared.edit_token,
            None,
            &edited_xhtml,
            true,
            "更新段落",
            false,
        )
        .await
        .unwrap();
        assert_eq!(committed.new_version, Some(4));

        let (_, ver, saved_storage) = mock_state.lock().unwrap().pages.get("55").cloned().unwrap();
        assert_eq!(ver, 4);
        assert_eq!(
            saved_storage,
            original.replacen("<p>旧段落</p>", "<p>新段落</p>", 1)
        );
    }

    #[tokio::test]
    async fn publish_to_wiki_resumes_failed_attachment_without_version_bump_and_blocks_cross_instance()
     {
        let state_a = Arc::new(Mutex::new(MockWikiState {
            fail_second_attach_once: true,
            ..Default::default()
        }));
        state_a
            .lock()
            .unwrap()
            .pages
            .insert("10".into(), ("根目录".into(), 1, "<p>root</p>".into()));
        let base_a = spawn_mock_confluence(state_a.clone()).await;

        let state_b = Arc::new(Mutex::new(MockWikiState::default()));
        state_b.lock().unwrap().pages.insert(
            "100".into(),
            ("另一实例同ID页面".into(), 1, "<p>instance-b</p>".into()),
        );
        let base_b = spawn_mock_confluence(state_b.clone()).await;

        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::from_home(dir.path());
        let ctx = open_ctx_with_wiki(paths, &base_a);

        let a1 = ctx.workspace.save_asset("image/png", b"png1").unwrap();
        let a2 = ctx.workspace.save_asset("image/png", b"png2").unwrap();
        let doc = ctx
            .workspace
            .save_doc(DocInput {
                kind: "page".into(),
                title: "发布测试".into(),
                content: "正文".into(),
                ..Default::default()
            })
            .unwrap();
        let storage = format!(
            "<p>图1 <ac:image><ri:attachment ri:filename=\"ws-asset:{}\" /></ac:image> 图2 <ac:image><ri:attachment ri:filename=\"ws-asset:{}\" /></ac:image></p>",
            a1.id, a2.id
        );

        // 第一次发布：页面创建成功 + 附件1成功 + 附件2模拟失败
        let first = ws_publish_to_wiki(
            &ctx,
            Some(doc.id.clone()),
            Some("create".into()),
            "10".into(),
            "发布测试".into(),
            storage.clone(),
            vec![a1.id.clone(), a2.id.clone()],
        )
        .await;
        assert!(first.is_err());
        assert_eq!(state_a.lock().unwrap().created_count, 1);

        // 重试发布：不重复新建页面，正文版本号保持 1 不重复递增，缺失的第 2 个附件成功补齐
        let retried = ws_publish_to_wiki(
            &ctx,
            Some(doc.id.clone()),
            Some("create".into()),
            "10".into(),
            "发布测试".into(),
            storage.clone(),
            vec![a1.id.clone(), a2.id.clone()],
        )
        .await
        .unwrap();
        assert!(retried.url.contains("pageId=100"));
        {
            let guard = state_a.lock().unwrap();
            assert_eq!(guard.created_count, 1, "重试后仍只有一个页面");
            assert_eq!(guard.pages.get("100").unwrap().1, 1, "正文版本不得重复增长");
            assert_eq!(
                guard.attachments.get("100").unwrap().len(),
                2,
                "两个附件均已齐全"
            );
        }

        // 切换至具有相同页面 ID=100 的实例 B 后，更新与覆盖均不得修改实例 B 的页面
        let mut cfg = ctx.config();
        cfg.confluence.base_url = base_b;
        ctx.update_config(cfg).unwrap();
        ctx.set_secret(Service::Confluence, Secret::Token, "pat-b")
            .unwrap();

        for mode in ["update", "overwrite"] {
            let blocked = ws_publish_to_wiki(
                &ctx,
                Some(doc.id.clone()),
                Some(mode.into()),
                String::new(),
                "试图跨实例覆盖".into(),
                "<p>bad</p>".into(),
                vec![],
            )
            .await;
            assert!(matches!(blocked, Err(Error::Conflict(_))));
        }
        assert_eq!(
            state_b.lock().unwrap().pages.get("100").unwrap().2,
            "<p>instance-b</p>"
        );

        // 同主机根路径实例与子路径实例（如 https://host vs https://host/wiki）必须严格区分为不同实例
        assert!(!matches_confluence_instance(
            "https://intranet.example.com/wiki/pages/viewpage.action?pageId=100&pageVersion=1",
            "https://intranet.example.com"
        ));
        assert!(!matches_confluence_instance(
            "https://intranet.example.com/pages/viewpage.action?pageId=100&pageVersion=1",
            "https://intranet.example.com/wiki"
        ));
        assert!(matches_confluence_instance(
            "https://intranet.example.com/wiki/pages/viewpage.action?pageId=100&pageVersion=1",
            "https://intranet.example.com/wiki"
        ));
    }

    #[tokio::test]
    async fn preview_edit_conflict_diff_and_kb_asset_storage_helpers_work() {
        let state = Arc::new(Mutex::new(MockWikiState::default()));
        state.lock().unwrap().pages.insert(
            "77".into(),
            (
                "服务手册".into(),
                2,
                "<p>原始段落</p><p>保持不变</p>".into(),
            ),
        );
        let base = spawn_mock_confluence(state.clone()).await;

        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::from_home(dir.path());
        let ctx = open_ctx_with_wiki(paths, &base);

        // 1. agent_preview_edit：纯只读预览，不写入远端也不消耗 edit_token
        let prepared = wiki_agent_prepare_edit(&ctx, "77").await.unwrap();
        let preview = agent_preview_edit(
            &ctx,
            &prepared.edit_token,
            "# 服务手册\n\n更新段落\n\n保持不变",
        )
        .await
        .unwrap();
        assert!(preview.dry_run);
        assert!(preview.changed);
        assert!(preview.diff.contains("-原始段落"));
        assert!(preview.diff.contains("+更新段落"));
        assert_eq!(state.lock().unwrap().pages.get("77").unwrap().1, 2);

        // 2. 模拟远端被他人并发更新到 v5：wiki_conflict_diff 与 wiki_agent_commit_edit 错误均包含最新版本号与差异摘要
        state.lock().unwrap().pages.insert(
            "77".into(),
            (
                "服务手册".into(),
                5,
                "<p>远端新段落</p><p>保持不变</p>".into(),
            ),
        );

        let cdiff = wiki_conflict_diff(&ctx, "77", "<p>我的本地草稿</p><p>保持不变</p>", &[])
            .await
            .unwrap();
        assert_eq!(cdiff.remote_version, 5);
        assert_eq!(cdiff.remote_title, "服务手册");
        assert!(cdiff.diff.contains("-远端新段落"));
        assert!(cdiff.diff.contains("+我的本地草稿"));

        let edited_xhtml = prepared
            .editable_xhtml
            .replacen("原始段落", "Agent草稿段落", 1);
        let conflict_err = wiki_agent_commit_edit(
            &ctx,
            &prepared.edit_token,
            None,
            &edited_xhtml,
            false,
            "尝试提交",
            false,
        )
        .await
        .unwrap_err();
        let err_msg = conflict_err.to_string();
        assert!(matches!(conflict_err, Error::Conflict(_)));
        assert!(
            err_msg.contains("v5"),
            "错误信息应包含远端版本号：{err_msg}"
        );
        assert!(
            err_msg.contains("Agent草稿段落"),
            "错误信息应包含冲突差异摘要：{err_msg}"
        );

        // 3. clean_or_upload_kb_storage：page_id=None 时剥离未上传占位；有 page_id 时上传本地资产并替换为真实文件名
        let asset = ctx.workspace.save_asset("image/png", b"img-bytes").unwrap();
        let kb_md = format!("说明文字\n\n![架构图](ws://asset/{})\n\n尾部", asset.id);

        let (prefill_storage, stripped) = clean_or_upload_kb_storage(&ctx, &kb_md, None)
            .await
            .unwrap();
        assert_eq!(stripped, 1);
        assert!(!prefill_storage.contains("ws-asset:"));

        let (uploaded_storage, stripped_with_page) =
            clean_or_upload_kb_storage(&ctx, &kb_md, Some("77"))
                .await
                .unwrap();
        assert_eq!(stripped_with_page, 0);
        let expected_file = format!("{}.png", asset.id);
        assert!(uploaded_storage.contains(&expected_file));
        assert!(!uploaded_storage.contains("ws-asset:"));
        assert!(
            state
                .lock()
                .unwrap()
                .attachments
                .get("77")
                .unwrap()
                .contains(&expected_file)
        );
    }
}
