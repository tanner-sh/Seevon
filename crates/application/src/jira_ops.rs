//! Jira 应用服务：问题操作、到期与停滞提醒、个人工作统计、本机问题索引及跨系统问题上下文聚合。

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::{Datelike, Duration, Local, NaiveDate};
use seevon_confluence::index::WikiHit;
use seevon_core::config::JiraToolsConfig;
use seevon_core::{Error, Result, Service};
use seevon_document::convert::html_to_markdown;
use seevon_jira::index::{IndexQuery, IndexScope, IndexStats, IssueHit, sync};
use seevon_jira::{
    Attachment, Comment, CommentLevel, CommentVisibility, CreateProject, EpicIssues, FieldInfo,
    IssueDetail, IssueSummary, JiraClient, Priority, SearchResult, UserRef, parse_comment_levels,
    parse_suggested_assignees, parse_time, similar_jql,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::AsyncWriteExt;

use crate::code_refs::{self, CodeRef};
use crate::context::{AppContext, JIRA_INDEX_EVENT, JiraSyncState, TRANSFER_PROGRESS_EVENT};
use crate::wiki_ops;

const FIELDS_CACHE: &str = "jira:fields";
const EPIC_LINK_FIELD_CACHE: &str = "jira:epicLinkField";
const PRIORITIES_CACHE: &str = "jira:priorities";
const CREATE_PROJECTS_CACHE: &str = "jira:createProjects";
/// 按「项目 + 问题类型」缓存的编辑界面字段顺序有效期（24 小时）。
const SCREEN_FIELDS_TTL_MS: i64 = 24 * 60 * 60 * 1000;
/// 某状态或只读项目返回空 `editmeta` 时的短期缓存有效期（30 分钟），避免只读/已关闭工单反复请求 `/editmeta`，
/// 同时不污染同一问题类型在可编辑状态下的界面字段缓存。
const SCREEN_FIELDS_EMPTY_TTL_MS: i64 = 30 * 60 * 1000;
/// 附件在线预览与本地直接预览的最大输入字节数（64 MiB）。
pub const MAX_PREVIEW_INPUT_BYTES: u64 = 64 * 1024 * 1024;
const MY_UNRESOLVED_JQL: &str =
    "assignee = currentUser() AND resolution = Unresolved ORDER BY updated DESC";
const DUE_WORDS: &[&str] = &[
    "到期",
    "截止",
    "期望完成",
    "预期完成",
    "计划完成",
    "完成日期",
    "due",
    "deadline",
];
const MAX_DUE_CANDIDATES: usize = 5;
const SIMILAR_LIMIT: u32 = 10;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferProgress {
    pub id: String,
    pub phase: &'static str,
    pub sent: u64,
    pub total: u64,
    pub fraction: f64,
    pub current_file: String,
    pub index: usize,
    pub count: usize,
}

pub fn search_cache_key(jql: &str, fields: &[String]) -> String {
    if fields.is_empty() {
        format!("jira:search:{jql}")
    } else {
        format!("jira:search:{jql}|{}", fields.join(","))
    }
}

pub fn cached_search(ctx: &AppContext, jql: &str, fields: &[String]) -> Option<SearchResult> {
    ctx.cache_get(Service::Jira, &search_cache_key(jql, fields))
}

pub async fn search(
    ctx: &AppContext,
    jql: &str,
    start_at: u32,
    max_results: u32,
    fields: &[String],
) -> Result<SearchResult> {
    let scope = ctx.cache_scope(Service::Jira);
    let jira = ctx.jira()?;
    let result = jira
        .search_with_fields(jql, start_at, max_results, fields)
        .await?;
    if start_at == 0 {
        scope.put(&ctx.cache, &search_cache_key(jql, fields), &result);
    }
    Ok(result)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorklogSum {
    pub key: String,
    pub summary: String,
    pub seconds: u64,
}

pub async fn my_worklogs(ctx: &AppContext, from: &str, to: &str) -> Result<Vec<WorklogSum>> {
    let me = ctx.jira_username().await?;
    let logs = ctx.jira()?.my_worklogs(&me, from, to).await?;
    Ok(logs
        .into_iter()
        .map(|(issue, logs)| WorklogSum {
            key: issue.key,
            summary: issue.summary,
            seconds: logs.iter().map(|w| w.time_spent_seconds).sum(),
        })
        .collect())
}

pub async fn fields(ctx: &AppContext, refresh: bool) -> Result<Vec<FieldInfo>> {
    let scope = ctx.cache_scope(Service::Jira);
    if !refresh && let Some(cached) = scope.get::<Vec<FieldInfo>>(&ctx.cache, FIELDS_CACHE) {
        return Ok(cached);
    }
    let jira = ctx.jira()?;
    let list = jira.list_fields().await?;
    scope.put(&ctx.cache, FIELDS_CACHE, &list);
    Ok(list)
}

pub async fn priorities(ctx: &AppContext) -> Result<Vec<Priority>> {
    let scope = ctx.cache_scope(Service::Jira);
    if let Some(cached) = scope.get::<Vec<Priority>>(&ctx.cache, PRIORITIES_CACHE) {
        return Ok(cached);
    }
    let jira = ctx.jira()?;
    let list = jira.priorities().await?;
    scope.put(&ctx.cache, PRIORITIES_CACHE, &list);
    Ok(list)
}

pub fn cached_create_projects(ctx: &AppContext) -> Option<Vec<CreateProject>> {
    ctx.cache_get(Service::Jira, CREATE_PROJECTS_CACHE)
}

pub async fn create_projects(ctx: &AppContext) -> Result<Vec<CreateProject>> {
    let scope = ctx.cache_scope(Service::Jira);
    let jira = ctx.jira()?;
    let projects = jira.create_projects().await?;
    scope.put(&ctx.cache, CREATE_PROJECTS_CACHE, &projects);
    Ok(projects)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CachedScreenFields {
    fields: Vec<String>,
    recorded_at_ms: i64,
}

async fn resolve_screen_fields(
    ctx: &AppContext,
    jira: &JiraClient,
    key: &str,
    raw: &Value,
) -> Vec<String> {
    if raw.get("editmeta").is_some() {
        return seevon_jira::parse_screen_fields(&raw["editmeta"]);
    }
    let project_key = raw["fields"]["project"]["key"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| key.rsplit_once('-').map(|(p, _)| p.trim()))
        .unwrap_or_default();
    let issue_type_key = raw["fields"]["issuetype"]["id"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            raw["fields"]["issuetype"]["name"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_default();
    if project_key.is_empty() || issue_type_key.is_empty() {
        return jira.screen_fields(key).await.unwrap_or_default();
    }

    let status_name = raw["fields"]["status"]["name"]
        .as_str()
        .map(str::trim)
        .unwrap_or_default();
    let scope = ctx.cache_scope(Service::Jira);
    let now_ms = chrono::Utc::now().timestamp_millis();
    let type_cache_key = format!("jira:screen-fields:{project_key}:{issue_type_key}");
    if let Some(cached) = scope.get::<CachedScreenFields>(&ctx.cache, &type_cache_key)
        && !cached.fields.is_empty()
        && now_ms.saturating_sub(cached.recorded_at_ms) < SCREEN_FIELDS_TTL_MS
    {
        return cached.fields;
    }

    let empty_cache_key =
        format!("jira:screen-fields-empty:{project_key}:{issue_type_key}:{status_name}");
    if let Some(cached) = scope.get::<CachedScreenFields>(&ctx.cache, &empty_cache_key)
        && now_ms.saturating_sub(cached.recorded_at_ms) < SCREEN_FIELDS_EMPTY_TTL_MS
    {
        return Vec::new();
    }

    match jira.screen_fields(key).await {
        Ok(fields) if !fields.is_empty() => {
            scope.put(
                &ctx.cache,
                &type_cache_key,
                &CachedScreenFields {
                    fields: fields.clone(),
                    recorded_at_ms: now_ms,
                },
            );
            fields
        }
        Ok(_) => {
            scope.put(
                &ctx.cache,
                &empty_cache_key,
                &CachedScreenFields {
                    fields: Vec::new(),
                    recorded_at_ms: now_ms,
                },
            );
            Vec::new()
        }
        Err(_) => Vec::new(),
    }
}

pub async fn load_issue(ctx: &AppContext, jira: &JiraClient, key: &str) -> Result<IssueDetail> {
    let (raw, me) = tokio::join!(jira.issue_raw_without_editmeta(key), ctx.jira_username());
    let raw = raw?;
    let screen = resolve_screen_fields(ctx, jira, key, &raw).await;
    let mut issue = IssueDetail::from_raw_with_screen(raw, &screen)?;
    let me = me.unwrap_or_default();
    issue.comments.iter_mut().for_each(|c| c.mark_mine(&me));
    Ok(issue)
}

/// 查询某个 Epic 下关联的问题列表（缓存「Epic 链接」字段 id 以构造跨语言 JQL）。
pub async fn epic_issues(
    ctx: &AppContext,
    key: &str,
    start_at: u32,
    max_results: u32,
) -> Result<EpicIssues> {
    let scope = ctx.cache_scope(Service::Jira);
    let jira = ctx.jira()?;
    let field_id = match scope.get::<String>(&ctx.cache, EPIC_LINK_FIELD_CACHE) {
        Some(cached) => (!cached.is_empty()).then_some(cached),
        None => match jira.epic_link_field_id().await {
            Ok(Some(id)) => {
                scope.put(&ctx.cache, EPIC_LINK_FIELD_CACHE, &id);
                Some(id)
            }
            Ok(None) => {
                scope.put(&ctx.cache, EPIC_LINK_FIELD_CACHE, &String::new());
                None
            }
            Err(_) => None,
        },
    };
    jira.epic_issues(key, field_id.as_deref(), start_at, max_results)
        .await
}

pub async fn mark_comment_mine(ctx: &AppContext, mut comment: Comment) -> Comment {
    comment.mark_mine(&ctx.jira_username().await.unwrap_or_default());
    comment
}

pub async fn transition_issue(
    ctx: &AppContext,
    key: &str,
    transition_id: &str,
    fields: Value,
    comment: Option<&str>,
    visibility: Option<&CommentVisibility>,
) -> Result<IssueDetail> {
    let jira = ctx.jira()?;
    transition_with_client(&jira, ctx, key, transition_id, fields, comment, visibility).await
}

pub async fn transition_with_client(
    jira: &JiraClient,
    ctx: &AppContext,
    key: &str,
    transition_id: &str,
    fields: Value,
    comment: Option<&str>,
    visibility: Option<&CommentVisibility>,
) -> Result<IssueDetail> {
    jira.transition(key, transition_id, fields).await?;
    if let Some(body) = comment.map(str::trim).filter(|c| !c.is_empty()) {
        jira.add_comment(key, body, visibility).await?;
    }
    load_issue(ctx, jira, key).await
}

pub async fn comment_levels(ctx: &AppContext, key: &str) -> Result<Vec<CommentLevel>> {
    let project = key.rsplit_once('-').map_or(key, |(p, _)| p);
    let cache_key = format!("jira:comment-levels:{project}");
    let scope = ctx.cache_scope(Service::Jira);
    if let Some(cached) = scope.get::<Vec<CommentLevel>>(&ctx.cache, &cache_key) {
        return Ok(cached);
    }
    let issue_id = ctx
        .jira()?
        .get_path(&format!("/rest/api/2/issue/{key}?fields=summary"))
        .await?["id"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let url = ctx.resolve_url(
        Service::Jira,
        &format!("/secure/AddComment!default.jspa?id={issue_id}"),
    )?;
    let html = match ctx.fetch_web(Service::Jira, &url).await {
        Ok((bytes, _)) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(Error::SessionRequired(_)) => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let levels = parse_comment_levels(&html);
    if !levels.is_empty() {
        scope.put(&ctx.cache, &cache_key, &levels);
    }
    Ok(levels)
}

pub async fn suggested_assignees(ctx: &AppContext, key: &str) -> Result<Vec<UserRef>> {
    let issue_id = ctx
        .jira()?
        .get_path(&format!("/rest/api/2/issue/{key}?fields=summary"))
        .await?["id"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let url = ctx.resolve_url(
        Service::Jira,
        &format!("/secure/AssignIssue!default.jspa?id={issue_id}"),
    )?;
    match ctx.fetch_web(Service::Jira, &url).await {
        Ok((bytes, _)) => Ok(parse_suggested_assignees(&String::from_utf8_lossy(&bytes))),
        Err(Error::SessionRequired(_)) => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatedIssue {
    pub key: String,
    pub attachment_error: Option<String>,
}

pub async fn create_issue(
    ctx: &AppContext,
    fields: Value,
    attachments: &[String],
) -> Result<CreatedIssue> {
    let jira = ctx.jira()?;
    let key = jira.create_issue(fields).await?;
    let mut attachment_error = None;
    for path in attachments {
        if let Err(e) = jira.upload_attachment(&key, Path::new(path)).await {
            let name = Path::new(path)
                .file_name()
                .map_or_else(|| path.clone(), |n| n.to_string_lossy().into_owned());
            attachment_error = Some(format!("{name}：{e}"));
            break;
        }
    }
    Ok(CreatedIssue {
        key,
        attachment_error,
    })
}

pub async fn upload_attachments(
    ctx: &Arc<AppContext>,
    key: &str,
    paths: Vec<String>,
    transfer_id: Option<String>,
) -> Result<Vec<Attachment>> {
    let jira = ctx.jira_transfer()?;
    let count = paths.len();
    let sizes: Vec<u64> = paths
        .iter()
        .map(|p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0))
        .collect();
    let grand_total: u64 = sizes.iter().sum::<u64>().max(1);
    let mut completed_bytes: u64 = 0;
    let mut uploaded = Vec::new();

    for (idx, path_str) in paths.into_iter().enumerate() {
        let path = PathBuf::from(&path_str);
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path_str.clone());
        let file_size = sizes[idx];
        let base_bytes = completed_bytes;
        let last_pct = Arc::new(AtomicU64::new(u64::MAX));
        let emit_ctx = ctx.clone();
        let tid = transfer_id.clone();
        let fname = file_name.clone();

        if let Some(id) = &tid {
            emit_ctx.emit(
                TRANSFER_PROGRESS_EVENT,
                &TransferProgress {
                    id: id.clone(),
                    phase: "upload",
                    sent: base_bytes,
                    total: grand_total,
                    fraction: (base_bytes as f64 / grand_total as f64).clamp(0.0, 1.0),
                    current_file: fname.clone(),
                    index: idx,
                    count,
                },
            );
        }

        let added = jira
            .upload_attachment_with_progress(key, &path, move |sent, _file_total| {
                let Some(id) = &tid else { return };
                let overall = (base_bytes + sent).min(grand_total);
                let pct = (overall.saturating_mul(100)) / grand_total;
                let prev = last_pct.swap(pct, Ordering::Relaxed);
                if pct != prev {
                    emit_ctx.emit(
                        TRANSFER_PROGRESS_EVENT,
                        &TransferProgress {
                            id: id.clone(),
                            phase: "upload",
                            sent: overall,
                            total: grand_total,
                            fraction: (overall as f64 / grand_total as f64).clamp(0.0, 1.0),
                            current_file: fname.clone(),
                            index: idx,
                            count,
                        },
                    );
                }
            })
            .await?;
        completed_bytes = (completed_bytes + file_size).min(grand_total);
        uploaded.extend(added);
    }

    if let Some(id) = transfer_id {
        ctx.emit(
            TRANSFER_PROGRESS_EVENT,
            &TransferProgress {
                id,
                phase: "upload",
                sent: grand_total,
                total: grand_total,
                fraction: 1.0,
                current_file: String::new(),
                index: count,
                count,
            },
        );
    }
    Ok(uploaded)
}

#[derive(Default)]
struct DownloadProgress {
    last_pct: Option<u64>,
    last_bytes: Option<u64>,
}

impl DownloadProgress {
    fn changed(&mut self, received: u64, total: u64) -> bool {
        if let Some(pct) = received.saturating_mul(100).checked_div(total) {
            return self.last_pct.replace(pct) != Some(pct);
        }
        if self
            .last_bytes
            .is_some_and(|prev| received.saturating_sub(prev) < 128 * 1024)
        {
            return false;
        }
        self.last_bytes = Some(received);
        true
    }
}

#[test]
fn download_updates_are_bounded_for_unknown_and_known_sizes() {
    let mut unknown = DownloadProgress::default();
    let mut known = DownloadProgress::default();
    assert_eq!(
        (1..=256).filter(|n| unknown.changed(n * 4096, 0)).count(),
        8
    );
    assert_eq!(
        (1..=256)
            .filter(|n| known.changed(n * 4096, 1024 * 1024))
            .count(),
        101
    );
}

pub async fn fetch_with_event(
    ctx: &AppContext,
    service: Service,
    url: &str,
    filename: &str,
    max_bytes: Option<u64>,
    transfer_id: Option<String>,
) -> Result<(Vec<u8>, Option<String>)> {
    let mut progress = DownloadProgress::default();
    let res = ctx
        .fetch_web_with_progress(service, url, max_bytes, |received, total| {
            let Some(id) = &transfer_id else { return };
            if progress.changed(received, total) {
                ctx.emit(
                    TRANSFER_PROGRESS_EVENT,
                    &TransferProgress {
                        id: id.clone(),
                        phase: "download",
                        sent: received,
                        total,
                        fraction: if total > 0 {
                            (received as f64 / total as f64).clamp(0.0, 1.0)
                        } else {
                            0.0
                        },
                        current_file: filename.to_string(),
                        index: 0,
                        count: 1,
                    },
                );
            }
        })
        .await?;
    if let Some(id) = transfer_id {
        let total = res.0.len() as u64;
        ctx.emit(
            TRANSFER_PROGRESS_EVENT,
            &TransferProgress {
                id,
                phase: "download",
                sent: total,
                total,
                fraction: 1.0,
                current_file: filename.to_string(),
                index: 1,
                count: 1,
            },
        );
    }
    Ok(res)
}

pub async fn download_attachment_to_dir(
    ctx: &AppContext,
    url: &str,
    filename: &str,
    service: Service,
    dir: &Path,
    transfer_id: Option<String>,
) -> Result<String> {
    let url = ctx.resolve_url(service, url)?;
    let (bytes, _) = fetch_with_event(ctx, service, &url, filename, None, transfer_id).await?;
    tokio::fs::create_dir_all(dir).await?;
    let path = write_download(dir, filename, &bytes).await?;
    Ok(path.to_string_lossy().into_owned())
}

pub async fn preview_attachment(
    ctx: &AppContext,
    url: &str,
    filename: &str,
    mime: &str,
    service: Service,
    transfer_id: Option<String>,
) -> Result<seevon_preview::Preview> {
    preview_attachment_with_limit(
        ctx,
        url,
        filename,
        mime,
        service,
        transfer_id,
        MAX_PREVIEW_INPUT_BYTES,
    )
    .await
}

pub async fn preview_attachment_with_limit(
    ctx: &AppContext,
    url: &str,
    filename: &str,
    mime: &str,
    service: Service,
    transfer_id: Option<String>,
    max_bytes: u64,
) -> Result<seevon_preview::Preview> {
    let url = ctx.resolve_url(service, url)?;
    let (bytes, _) =
        fetch_with_event(ctx, service, &url, filename, Some(max_bytes), transfer_id).await?;
    let (fname, mime) = (filename.to_string(), mime.to_string());
    tokio::task::spawn_blocking(move || seevon_preview::preview(&fname, &mime, &bytes))
        .await
        .map_err(|e| Error::Other(e.to_string()))
}

async fn write_download(dir: &Path, filename: &str, bytes: &[u8]) -> Result<PathBuf> {
    let name = filename
        .rsplit(['/', '\\'])
        .next()
        .filter(|n| !matches!(*n, "" | "." | ".."))
        .unwrap_or("attachment");
    let name = name.replace('\0', "_");
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => name.split_at(i),
        _ => (name.as_str(), ""),
    };
    for index in 0.. {
        let path = if index == 0 {
            dir.join(&name)
        } else {
            dir.join(format!("{stem} ({index}){ext}"))
        };
        let mut file = match tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .await
        {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        };
        if let Err(error) = file.write_all(bytes).await {
            drop(file);
            let _ = tokio::fs::remove_file(&path).await;
            return Err(error.into());
        }
        return Ok(path);
    }
    unreachable!()
}

// ---------- 到期与停滞提醒 ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DueField {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reminder {
    #[serde(flatten)]
    pub issue: IssueSummary,
    pub kind: String,
    pub due: Option<String>,
    pub days: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reminders {
    pub due_field: Option<DueField>,
    pub items: Vec<Reminder>,
    pub due_dates: BTreeMap<String, String>,
    pub remind: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReminderIssueChange {
    pub key: String,
    pub updated: String,
    pub resolution: Option<String>,
    pub assignee_name: Option<String>,
    pub due_date: Option<String>,
    pub dates: BTreeMap<String, String>,
}

pub async fn save_jira_tools_settings(
    ctx: &AppContext,
    settings: JiraToolsConfig,
) -> Result<JiraToolsConfig> {
    let mut config = ctx.config();
    let old = config.jira_tools.clone();
    let settings = JiraToolsConfig {
        index_jql: settings.index_jql.trim().to_string(),
        due_field: settings.due_field.trim().to_string(),
        ..settings
    };
    config.jira_tools = settings.clone();
    ctx.update_config(config)?;
    if old.index_jql != settings.index_jql || old.index_days != settings.index_days {
        ctx.run_issue_index(|i| i.clear()).await?;
    }
    if settings.index_enabled {
        wake_jira_index(ctx);
    }
    Ok(settings)
}

pub async fn jira_reminders(
    ctx: &AppContext,
    changes: Option<Vec<ReminderIssueChange>>,
) -> Result<Reminders> {
    let config = ctx.config().jira_tools;
    let field_list = fields(ctx, false).await.unwrap_or_default();
    let candidates = due_candidates(&config.due_field, &field_list);
    let extra: Vec<String> = candidates
        .iter()
        .filter(|f| f.id != "duedate")
        .map(|f| f.id.clone())
        .collect();
    let mut issues = ctx
        .jira()?
        .search_with_fields(MY_UNRESOLVED_JQL, 0, 500, &extra)
        .await?
        .issues;
    if let Some(changes) = changes {
        let changes: BTreeMap<_, _> = changes.into_iter().map(|c| (c.key.clone(), c)).collect();
        issues.retain_mut(|issue| {
            let Some(change) = changes.get(&issue.key) else {
                return true;
            };
            if parse_time(&issue.updated) > parse_time(&change.updated) {
                return true;
            }
            if change.resolution.is_some() || issue.assignee_name != change.assignee_name {
                return false;
            }
            issue.updated.clone_from(&change.updated);
            issue.due_date.clone_from(&change.due_date);
            issue.extra.clone_from(&change.dates);
            true
        });
    }

    let due_of = |field: &FieldInfo, issue: &IssueSummary| -> Option<String> {
        let value = if field.id == "duedate" {
            issue.due_date.clone()
        } else {
            issue.extra.get(&field.id).cloned()
        };
        value
            .and_then(|v| v.get(..10).map(str::to_string))
            .filter(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").is_ok())
    };
    let field = if config.due_field.is_empty() {
        candidates
            .iter()
            .find(|f| issues.iter().any(|i| due_of(f, i).is_some()))
    } else {
        candidates.first()
    };

    let today = Local::now().date_naive();
    let mut items = Vec::new();
    let mut due_dates = BTreeMap::new();
    for issue in issues {
        let due = field.and_then(|f| due_of(f, &issue));
        if let Some(d) = &due {
            due_dates.insert(issue.key.clone(), d.clone());
        }
        let due_days = due
            .as_deref()
            .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
            .map(|d| (d - today).num_days());
        let idle_days = parse_time(&issue.updated)
            .map(|t| (today - t.with_timezone(&Local).date_naive()).num_days());
        let (kind, days) = match (due_days, idle_days) {
            (Some(d), _) if d < 0 => ("overdue", d),
            (Some(0), _) => ("today", 0),
            (Some(d), _) if d <= config.due_soon_days as i64 => ("soon", d),
            (_, Some(idle)) if config.stale_days > 0 && idle >= config.stale_days as i64 => {
                ("stale", idle)
            }
            _ => continue,
        };
        items.push(Reminder {
            issue,
            kind: kind.into(),
            due,
            days,
        });
    }
    let rank = |r: &Reminder| match r.kind.as_str() {
        "overdue" => (0, r.days),
        "today" => (1, 0),
        "soon" => (2, r.days),
        _ => (3, -r.days),
    };
    items.sort_by_key(rank);
    Ok(Reminders {
        due_field: field.map(|f| DueField {
            id: f.id.clone(),
            name: f.name.clone(),
        }),
        items,
        due_dates,
        remind: config.remind,
    })
}

fn due_candidates(configured: &str, fields: &[FieldInfo]) -> Vec<FieldInfo> {
    let named = |id: &str| {
        fields
            .iter()
            .find(|f| f.id == id)
            .cloned()
            .unwrap_or_else(|| FieldInfo {
                id: id.into(),
                name: id.into(),
                custom: false,
                kind: "date".into(),
            })
    };
    if !configured.is_empty() {
        return vec![named(configured)];
    }
    let mut list = vec![FieldInfo {
        name: fields
            .iter()
            .find(|f| f.id == "duedate")
            .map_or("到期日".into(), |f| f.name.clone()),
        ..named("duedate")
    }];
    list.extend(
        fields
            .iter()
            .filter(|f| f.custom && matches!(f.kind.as_str(), "date" | "datetime"))
            .filter(|f| {
                let name = f.name.to_lowercase();
                DUE_WORDS.iter().any(|w| name.contains(w))
            })
            .take(MAX_DUE_CANDIDATES)
            .cloned(),
    );
    list
}

// ---------- 本机问题库 ----------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JiraIndexStatus {
    pub enabled: bool,
    #[serde(flatten)]
    pub stats: IndexStats,
    #[serde(flatten)]
    pub sync: JiraSyncState,
}

pub fn wake_jira_index(ctx: &AppContext) {
    ctx.jira_wake.notify_one();
}

pub async fn jira_index_status(ctx: &AppContext) -> Result<JiraIndexStatus> {
    let stats = ctx.run_issue_index(|i| i.stats()).await?;
    Ok(JiraIndexStatus {
        enabled: ctx.config().jira_tools.index_enabled,
        stats,
        sync: ctx.jira_sync_state.lock().unwrap().clone(),
    })
}

pub async fn jira_index_rebuild(ctx: &AppContext) -> Result<JiraIndexStatus> {
    ctx.run_issue_index(|i| i.clear()).await?;
    wake_jira_index(ctx);
    jira_index_status(ctx).await
}

pub async fn jira_index_search(ctx: &AppContext, query: IndexQuery) -> Result<Vec<IssueHit>> {
    let me = if query.mine {
        ctx.jira_username().await?
    } else {
        String::new()
    };
    ctx.run_issue_index(move |i| i.search(&query, &me)).await
}

/// 执行一次本机问题库增量同步（后台循环与 CLI/MCP 同步命令共用）。
pub async fn sync_jira_index_once(ctx: &AppContext) -> Result<usize> {
    let config = ctx.config().jira_tools;
    let client = ctx.jira()?;
    *ctx.jira_sync_state.lock().unwrap() = JiraSyncState {
        running: true,
        progress: None,
        error: None,
    };
    ctx.emit_empty(JIRA_INDEX_EVENT);
    let scope = IndexScope {
        jql: config.index_jql,
        days: config.index_days,
    };
    let result = sync(&client, &ctx.issue_index, &scope, |p| {
        ctx.jira_sync_state.lock().unwrap().progress = Some(p);
        ctx.emit_empty(JIRA_INDEX_EVENT);
    })
    .await;
    let err_msg = result.as_ref().err().map(ToString::to_string);
    *ctx.jira_sync_state.lock().unwrap() = JiraSyncState {
        running: false,
        progress: None,
        error: err_msg,
    };
    ctx.emit_empty(JIRA_INDEX_EVENT);
    result
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SimilarIssues {
    pub jql: Option<String>,
    pub source: &'static str,
    pub issues: Vec<IssueHit>,
}

pub async fn jira_similar_issues(
    ctx: &AppContext,
    key: &str,
    summary: &str,
    resolved_only: bool,
) -> Result<SimilarIssues> {
    let jql = similar_jql(key, summary, resolved_only);
    if ctx.config().jira_tools.index_enabled {
        let (k, s) = (key.to_string(), summary.to_string());
        if let Some(issues) = ctx
            .run_issue_index(move |i| i.similar(&k, &s, resolved_only, SIMILAR_LIMIT))
            .await?
        {
            return Ok(SimilarIssues {
                jql,
                source: "local",
                issues,
            });
        }
    }
    let issues = match &jql {
        Some(q) => ctx.jira()?.similar_hits(q, SIMILAR_LIMIT).await?.1,
        None => Vec::new(),
    };
    Ok(SimilarIssues {
        jql,
        source: "jira",
        issues,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Viewed {
    pub viewed: HashMap<String, i64>,
    pub baseline: i64,
}

pub async fn jira_viewed(ctx: &AppContext, keys: Vec<String>) -> Result<Viewed> {
    let (viewed, baseline) = ctx.run_issue_index(move |i| i.viewed(&keys)).await?;
    Ok(Viewed { viewed, baseline })
}

pub async fn jira_mark_viewed(
    ctx: &AppContext,
    key: String,
    updated: Option<String>,
) -> Result<Option<i64>> {
    let now = chrono::Utc::now().timestamp_millis();
    let at = updated
        .as_deref()
        .and_then(parse_time)
        .map_or(now, |t| now.max(t.timestamp_millis()));
    ctx.run_issue_index(move |i| i.mark_viewed(&key, at)).await
}

// ---------- 个人统计（下沉自前端 StatsPage.tsx） ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BucketCount {
    pub name: String,
    pub count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JiraPersonalStats {
    pub period: String,
    pub from: String,
    pub to: String,
    pub handled_total: u32,
    pub resolved_total: u32,
    pub assigned_total: u32,
    pub unresolved_total: u32,
    pub worklog_seconds: Option<u64>,
    pub median_resolution_days: Option<f64>,
    pub by_project: Vec<BucketCount>,
    pub by_type: Vec<BucketCount>,
    pub by_component: Vec<BucketCount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handled_issues: Option<Vec<IssueSummary>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_issues: Option<Vec<IssueSummary>>,
}

pub fn resolve_stats_period(period: &str) -> Result<(NaiveDate, NaiveDate)> {
    let today = Local::now().date_naive();
    let monday = today - Duration::days(today.weekday().num_days_from_monday() as i64);
    let first_of_month = NaiveDate::from_ymd_opt(today.year(), today.month(), 1).unwrap();
    match period {
        "thisWeek" | "this-week" => Ok((monday, today)),
        "lastWeek" | "last-week" => Ok((monday - Duration::days(7), monday - Duration::days(1))),
        "thisMonth" | "this-month" => Ok((first_of_month, today)),
        "lastMonth" | "last-month" => {
            let prev_end = first_of_month - Duration::days(1);
            let prev_start = NaiveDate::from_ymd_opt(prev_end.year(), prev_end.month(), 1).unwrap();
            Ok((prev_start, prev_end))
        }
        "last90" | "last-90" => Ok((today - Duration::days(89), today)),
        "thisYear" | "this-year" => {
            Ok((NaiveDate::from_ymd_opt(today.year(), 1, 1).unwrap(), today))
        }
        _ => {
            if let Some((a, b)) = period.split_once("..") {
                let from = NaiveDate::parse_from_str(a.trim(), "%Y-%m-%d")
                    .map_err(|_| Error::Other(format!("起始日期无效：{a}")))?;
                let to = NaiveDate::parse_from_str(b.trim(), "%Y-%m-%d")
                    .map_err(|_| Error::Other(format!("结束日期无效：{b}")))?;
                Ok((from, to))
            } else {
                Err(Error::Other(format!(
                    "不支持的统计周期：{period}（可选 this-week / last-week / this-month / last-month / last-90 / this-year 或 YYYY-MM-DD..YYYY-MM-DD）"
                )))
            }
        }
    }
}

async fn search_all_cap(
    jira: &JiraClient,
    jql: &str,
    max_issues: usize,
) -> Result<(Vec<IssueSummary>, u32)> {
    let extra = vec!["components".to_string(), "resolutiondate".to_string()];
    let mut all = Vec::new();
    let total;
    loop {
        let page = jira
            .search_with_fields(jql, all.len() as u32, 100, &extra)
            .await?;
        let page_total = page.total;
        let n = page.issues.len();
        all.extend(page.issues);
        if n == 0 || all.len() >= max_issues.min(page_total as usize) {
            total = page_total;
            break;
        }
    }
    Ok((all, total))
}

fn parse_jira_timestamp_ms(s: &str) -> Option<i64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    parse_time(s)
        .or_else(|| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.timestamp_millis())
        .or_else(|| {
            s.get(..10)
                .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
                .and_then(|d| d.and_hms_opt(0, 0, 0))
                .map(|dt| dt.and_utc().timestamp_millis())
        })
}

fn compute_median_resolution_days(resolved_issues: &[IssueSummary]) -> Option<f64> {
    let mut durations: Vec<f64> = resolved_issues
        .iter()
        .filter_map(|issue| {
            let created_ms = parse_jira_timestamp_ms(&issue.created)?;
            let resolved_ms = issue
                .extra
                .get("resolutiondate")
                .and_then(|r| parse_jira_timestamp_ms(r))?;
            Some(((resolved_ms - created_ms).max(0) as f64) / 86_400_000.0)
        })
        .collect();
    if durations.is_empty() {
        return None;
    }
    durations.sort_by(|a, b| a.total_cmp(b));
    let mid = durations.len() / 2;
    let raw = if durations.len() % 2 == 1 {
        durations[mid]
    } else {
        (durations[mid - 1] + durations[mid]) / 2.0
    };
    Some((raw * 100.0).round() / 100.0)
}

fn tally_component_buckets(issues: &[IssueSummary]) -> HashMap<String, usize> {
    let mut comp_counts: HashMap<String, usize> = HashMap::new();
    for issue in issues {
        let parts: Vec<&str> = issue
            .extra
            .get("components")
            .map(|s| {
                s.split('、')
                    .map(str::trim)
                    .filter(|c| !c.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        if parts.is_empty() {
            *comp_counts.entry("未设置模块".to_string()).or_default() += 1;
        } else {
            for comp in parts {
                *comp_counts.entry(comp.to_string()).or_default() += 1;
            }
        }
    }
    comp_counts
}

pub async fn jira_personal_stats(
    ctx: &AppContext,
    period: &str,
    include_issues: bool,
) -> Result<JiraPersonalStats> {
    let (from, to) = resolve_stats_period(period)?;
    let end = to + Duration::days(1);
    let during = format!("DURING (\"{from}\", \"{end}\")");
    let q_handled = format!("status changed by currentUser() {during} ORDER BY updated DESC");
    let q_resolved = format!(
        "resolved >= \"{from}\" AND resolved < \"{end}\" AND (assignee = currentUser() OR status changed by currentUser() {during}) ORDER BY resolved DESC"
    );
    let q_assigned = format!("assignee changed to currentUser() {during}");
    let jira = ctx.jira()?;
    let (from_s, to_s) = (from.to_string(), to.to_string());
    let cap = if include_issues { 1000 } else { 500 };

    let (handled, resolved, assigned, unresolved, worklogs) = tokio::join!(
        search_all_cap(&jira, &q_handled, cap),
        search_all_cap(&jira, &q_resolved, cap),
        jira.search(&q_assigned, 0, 1),
        jira.search(MY_UNRESOLVED_JQL, 0, 1),
        my_worklogs(ctx, &from_s, &to_s),
    );
    let (handled_issues, handled_total) = handled?;
    let (resolved_issues, resolved_total) = resolved?;
    let assigned_total = assigned?.total;
    let unresolved_total = unresolved?.total;
    let worklog_seconds = worklogs
        .ok()
        .map(|list| list.into_iter().map(|w| w.seconds).sum());

    let mut proj_counts: HashMap<String, usize> = HashMap::new();
    let mut type_counts: HashMap<String, usize> = HashMap::new();
    for issue in &handled_issues {
        *proj_counts.entry(issue.project.name.clone()).or_default() += 1;
        *type_counts
            .entry(issue.issue_type.name.clone())
            .or_default() += 1;
    }
    let comp_counts = tally_component_buckets(&handled_issues);
    let median_resolution_days = compute_median_resolution_days(&resolved_issues);

    let to_buckets = |m: HashMap<String, usize>| {
        let mut list: Vec<BucketCount> = m
            .into_iter()
            .map(|(name, count)| BucketCount { name, count })
            .collect();
        list.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.name.cmp(&b.name)));
        list
    };

    Ok(JiraPersonalStats {
        period: period.to_string(),
        from: from_s,
        to: to_s,
        handled_total,
        resolved_total,
        assigned_total,
        unresolved_total,
        worklog_seconds,
        median_resolution_days,
        by_project: to_buckets(proj_counts),
        by_type: to_buckets(type_counts),
        by_component: to_buckets(comp_counts),
        handled_issues: include_issues.then_some(handled_issues),
        resolved_issues: include_issues.then_some(resolved_issues),
    })
}

// ---------- 面向 Agent 的单据全链路上下文聚合 ----------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueContextBundle {
    pub issue: IssueDetail,
    pub description_markdown: String,
    pub similar_resolved: Vec<IssueHit>,
    pub wiki_pages: Vec<WikiHit>,
    pub code_refs: Vec<CodeRef>,
}

/// 单次调用聚合：Jira 问题详情（含 Markdown 化描述）+ 相似已解决问题 + 关联 Wiki 页面 + 关联 GitLab 代码。
pub async fn jira_issue_context(ctx: &AppContext, key: &str) -> Result<IssueContextBundle> {
    let jira = ctx.jira()?;
    let base_url = ctx
        .config()
        .base_url(Service::Jira)
        .unwrap_or_default()
        .to_string();
    let issue = load_issue(ctx, &jira, key).await?;
    let description_markdown = html_to_markdown(
        issue.description_html.as_deref().unwrap_or_default(),
        &base_url,
    );
    let texts = code_refs::texts_from_issue(&issue);
    let summary = issue.summary.summary.clone();

    let (similar, wiki_pages, refs) = tokio::join!(
        async {
            jira_similar_issues(ctx, key, &summary, true)
                .await
                .map(|s| s.issues)
                .unwrap_or_default()
        },
        async {
            wiki_ops::wiki_issue_pages(ctx, key)
                .await
                .unwrap_or_default()
        },
        async {
            code_refs::issue_code_refs(ctx, key, &texts)
                .await
                .unwrap_or_default()
        },
    );

    Ok(IssueContextBundle {
        issue,
        description_markdown,
        similar_resolved: similar,
        wiki_pages,
        code_refs: refs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::NoopEventSink;
    use seevon_core::AppPaths;
    use seevon_core::secrets::{Secret, Store};
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn personal_stats_computes_components_median_days_and_optional_issue_lists() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let srv = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let body = if first_line.starts_with("GET /rest/api/2/myself") {
                    serde_json::to_string(&json!({ "name": "alice", "displayName": "Alice" }))
                        .unwrap()
                } else if first_line.contains("resolved+%3E%3D")
                    || first_line.contains("resolved%20%3E%3D")
                {
                    // resolved issues: 2.0 days and 4.0 days -> median = 3.0
                    serde_json::to_string(&json!({
                        "total": 2,
                        "issues": [
                            {
                                "id": "1", "key": "PRJ-1",
                                "fields": {
                                    "summary": "修复订单锁",
                                    "status": { "name": "已解决", "statusCategory": { "key": "done" } },
                                    "issuetype": { "name": "缺陷" },
                                    "project": { "name": "交易系统" },
                                    "created": "2026-11-01T10:00:00.000+0800",
                                    "updated": "2026-11-03T10:00:00.000+0800",
                                    "resolutiondate": "2026-11-03T10:00:00.000+0800",
                                    "components": [{ "name": "订单中心" }, { "name": "支付网关" }]
                                }
                            },
                            {
                                "id": "2", "key": "PRJ-2",
                                "fields": {
                                    "summary": "优化对账脚本",
                                    "status": { "name": "已解决", "statusCategory": { "key": "done" } },
                                    "issuetype": { "name": "任务" },
                                    "project": { "name": "交易系统" },
                                    "created": "2026-11-01T10:00:00.000+0800",
                                    "updated": "2026-11-05T10:00:00.000+0800",
                                    "resolutiondate": "2026-11-05T10:00:00.000+0800",
                                    "components": []
                                }
                            }
                        ]
                    }))
                    .unwrap()
                } else if first_line.contains("status+changed+by")
                    || first_line.contains("status%20changed%20by")
                {
                    serde_json::to_string(&json!({
                        "total": 2,
                        "issues": [
                            {
                                "id": "1", "key": "PRJ-1",
                                "fields": {
                                    "summary": "修复订单锁",
                                    "status": { "name": "已解决", "statusCategory": { "key": "done" } },
                                    "issuetype": { "name": "缺陷" },
                                    "project": { "name": "交易系统" },
                                    "created": "2026-11-01T10:00:00.000+0800",
                                    "updated": "2026-11-03T10:00:00.000+0800",
                                    "components": [{ "name": "订单中心" }, { "name": "支付网关" }]
                                }
                            },
                            {
                                "id": "2", "key": "PRJ-2",
                                "fields": {
                                    "summary": "优化对账脚本",
                                    "status": { "name": "进行中", "statusCategory": { "key": "indeterminate" } },
                                    "issuetype": { "name": "任务" },
                                    "project": { "name": "交易系统" },
                                    "created": "2026-11-01T10:00:00.000+0800",
                                    "updated": "2026-11-05T10:00:00.000+0800"
                                }
                            }
                        ]
                    }))
                    .unwrap()
                } else {
                    serde_json::to_string(&json!({ "total": 0, "issues": [] })).unwrap()
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::from_home(dir.path());
        let ctx = AppContext::open(
            paths.clone(),
            Store::File(paths.dev_credentials_file()),
            Arc::new(NoopEventSink),
            false,
        )
        .unwrap();
        let mut cfg = ctx.config();
        cfg.jira.base_url = base;
        ctx.update_config(cfg).unwrap();
        ctx.set_secret(Service::Jira, Secret::Token, "pat").unwrap();

        let compact = jira_personal_stats(&ctx, "2026-11-01..2026-11-30", false)
            .await
            .unwrap();
        assert_eq!(compact.median_resolution_days, Some(3.0));
        assert!(compact.handled_issues.is_none());
        assert!(compact.resolved_issues.is_none());
        let compact_json = serde_json::to_value(&compact).unwrap();
        assert!(compact_json.get("handledIssues").is_none());
        assert!(compact_json.get("resolvedIssues").is_none());
        assert_eq!(compact.by_component.len(), 3);
        assert!(
            compact
                .by_component
                .iter()
                .any(|b| b.name == "订单中心" && b.count == 1)
        );
        assert!(
            compact
                .by_component
                .iter()
                .any(|b| b.name == "支付网关" && b.count == 1)
        );
        assert!(
            compact
                .by_component
                .iter()
                .any(|b| b.name == "未设置模块" && b.count == 1)
        );

        let detailed = jira_personal_stats(&ctx, "2026-11-01..2026-11-30", true)
            .await
            .unwrap();
        assert_eq!(detailed.handled_issues.as_ref().unwrap().len(), 2);
        assert_eq!(detailed.resolved_issues.as_ref().unwrap().len(), 2);

        srv.abort();
    }

    #[tokio::test]
    async fn epic_issues_caches_epic_link_field_id_and_queries_epic_children() {
        let field_hits = Arc::new(AtomicU64::new(0));
        let field_hits_srv = field_hits.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let srv = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let body = if first_line.starts_with("GET /rest/api/2/field") {
                    field_hits_srv.fetch_add(1, Ordering::Relaxed);
                    serde_json::to_string(&json!([
                        { "id": "customfield_10200", "name": "Epic 链接", "schema": { "custom": "com.pyxis.greenhopper.jira:gh-epic-link" } }
                    ]))
                    .unwrap()
                } else if first_line.starts_with("GET /rest/agile/1.0/epic/PRJ-100/issue") {
                    serde_json::to_string(&json!({
                        "total": 2,
                        "issues": [
                            {
                                "key": "PRJ-101",
                                "fields": {
                                    "summary": "子任务一",
                                    "status": { "name": "已完成", "statusCategory": { "key": "done" } },
                                    "issuetype": { "name": "任务" },
                                    "project": { "name": "测试项目" },
                                    "created": "2026-12-01T10:00:00.000+0800",
                                    "updated": "2026-12-02T10:00:00.000+0800"
                                }
                            },
                            {
                                "key": "PRJ-102",
                                "fields": {
                                    "summary": "子任务二",
                                    "status": { "name": "进行中", "statusCategory": { "key": "indeterminate" } },
                                    "issuetype": { "name": "缺陷" },
                                    "project": { "name": "测试项目" },
                                    "created": "2026-12-01T10:00:00.000+0800",
                                    "updated": "2026-12-03T10:00:00.000+0800"
                                }
                            }
                        ]
                    }))
                    .unwrap()
                } else {
                    serde_json::to_string(&json!({ "total": 0, "issues": [] })).unwrap()
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::from_home(dir.path());
        let ctx = AppContext::open(
            paths.clone(),
            Store::File(paths.dev_credentials_file()),
            Arc::new(NoopEventSink),
            false,
        )
        .unwrap();
        let mut cfg = ctx.config();
        cfg.jira.base_url = base;
        ctx.update_config(cfg).unwrap();
        ctx.set_secret(Service::Jira, Secret::Token, "pat").unwrap();

        let first = epic_issues(&ctx, "PRJ-100", 0, 100).await.unwrap();
        assert_eq!(first.total, 2);
        assert_eq!(first.issues.len(), 2);
        assert_eq!(first.jql, r#"cf[10200] = "PRJ-100" ORDER BY updated DESC"#);
        assert_eq!(field_hits.load(Ordering::Relaxed), 1);

        // 第二次调用应命中缓存，不再请求 /rest/api/2/field
        let second = epic_issues(&ctx, "PRJ-100", 0, 100).await.unwrap();
        assert_eq!(second.total, 2);
        assert_eq!(second.jql, first.jql);
        assert_eq!(field_hits.load(Ordering::Relaxed), 1);

        srv.abort();
    }

    #[tokio::test]
    async fn load_issue_caches_screen_fields_without_expanding_editmeta_on_detail() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");

        let editmeta_hits = Arc::new(AtomicUsize::new(0));
        let editmeta_hits_srv = editmeta_hits.clone();
        let detail_expanded_editmeta = Arc::new(AtomicUsize::new(0));
        let detail_expanded_editmeta_srv = detail_expanded_editmeta.clone();

        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = vec![0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let body = if first_line.starts_with("GET /rest/api/2/myself") {
                    serde_json::to_string(&json!({ "name": "alice", "displayName": "Alice" }))
                        .unwrap()
                } else if first_line.starts_with("GET /rest/api/2/issue/PRJ-1/editmeta") {
                    editmeta_hits_srv.fetch_add(1, Ordering::Relaxed);
                    // 已关闭工单返回空 editmeta，不应污染可编辑工单的界面字段缓存
                    serde_json::to_string(&json!({ "fields": {} })).unwrap()
                } else if first_line.starts_with("GET /rest/api/2/issue/PRJ-2/editmeta")
                    || first_line.starts_with("GET /rest/api/2/issue/PRJ-3/editmeta")
                {
                    editmeta_hits_srv.fetch_add(1, Ordering::Relaxed);
                    serde_json::to_string(&json!({
                        "fields": {
                            "summary": { "name": "概要" },
                            "customfield_10010": { "name": "模块负责人" }
                        }
                    }))
                    .unwrap()
                } else if first_line.starts_with("GET /rest/api/2/issue/PRJ-") {
                    if first_line.contains("editmeta") {
                        detail_expanded_editmeta_srv.fetch_add(1, Ordering::Relaxed);
                    }
                    let is_closed = first_line.contains("/PRJ-1?");
                    let key = if is_closed {
                        "PRJ-1"
                    } else if first_line.contains("/PRJ-2?") {
                        "PRJ-2"
                    } else {
                        "PRJ-3"
                    };
                    serde_json::to_string(&json!({
                        "id": "100",
                        "key": key,
                        "fields": {
                            "summary": "测试详情缓存",
                            "status": {
                                "name": if is_closed { "已关闭" } else { "处理中" },
                                "statusCategory": { "key": if is_closed { "done" } else { "indeterminate" } }
                            },
                            "issuetype": { "id": "10101", "name": "缺陷" },
                            "project": { "key": "PRJ", "name": "测试项目" },
                            "created": "2026-12-01T10:00:00.000+0800",
                            "updated": "2026-12-02T10:00:00.000+0800",
                            "customfield_10010": "张三",
                            "customfield_10099": "界面外默认字段"
                        },
                        "names": {
                            "customfield_10010": "模块负责人",
                            "customfield_10099": "隐藏默认值"
                        },
                        "schema": {},
                        "renderedFields": {}
                    }))
                    .unwrap()
                } else {
                    "{}".into()
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::from_home(dir.path());
        let ctx = AppContext::open(
            paths.clone(),
            Store::File(paths.dev_credentials_file()),
            Arc::new(NoopEventSink),
            false,
        )
        .unwrap();
        let mut cfg = ctx.config();
        cfg.jira.base_url = base;
        ctx.update_config(cfg).unwrap();
        ctx.set_secret(Service::Jira, Secret::Token, "pat").unwrap();
        let jira = ctx.jira().unwrap();

        // 1. 已关闭工单返回空 editmeta：不污染该问题类型缓存，且同状态再次访问命中短期空缓存
        let closed1 = load_issue(&ctx, &jira, "PRJ-1").await.unwrap();
        assert_eq!(editmeta_hits.load(Ordering::Relaxed), 1);
        assert!(closed1.fields.iter().all(|f| !f.hidden));
        let _closed2 = load_issue(&ctx, &jira, "PRJ-1").await.unwrap();
        assert_eq!(editmeta_hits.load(Ordering::Relaxed), 1);

        // 2. 同一（项目 + 问题类型）的可编辑工单获取并缓存真实界面字段列表
        let open2 = load_issue(&ctx, &jira, "PRJ-2").await.unwrap();
        assert_eq!(editmeta_hits.load(Ordering::Relaxed), 2);
        assert!(
            !open2
                .fields
                .iter()
                .find(|f| f.id == "customfield_10010")
                .unwrap()
                .hidden
        );
        assert!(
            open2
                .fields
                .iter()
                .find(|f| f.id == "customfield_10099")
                .unwrap()
                .hidden
        );

        // 3. 后续同类型工单（以及已关闭工单）直接复用界面字段缓存，不再请求 /editmeta
        let open3 = load_issue(&ctx, &jira, "PRJ-3").await.unwrap();
        let closed_after = load_issue(&ctx, &jira, "PRJ-1").await.unwrap();
        assert_eq!(editmeta_hits.load(Ordering::Relaxed), 2);
        assert_eq!(detail_expanded_editmeta.load(Ordering::Relaxed), 0);
        assert!(
            open3
                .fields
                .iter()
                .find(|f| f.id == "customfield_10099")
                .unwrap()
                .hidden
        );
        assert!(
            closed_after
                .fields
                .iter()
                .find(|f| f.id == "customfield_10099")
                .unwrap()
                .hidden
        );

        srv.abort();
    }
}
