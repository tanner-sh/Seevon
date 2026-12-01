//! 统一应用层 RPC 分发器：集中承载权限门禁（L0/L1/L2/L3）、本地写操作审计与全业务方法调用。
//!
//! 供以下三类入口共用同一套契约：
//! 1. 本机安全 IPC Socket（桌面端在线时 CLI / MCP 透明转发至此，实时驱动桌面 UI 刷新）；
//! 2. 独立进程直连模式（桌面端未启动时 CLI / MCP 在本进程内直接调用）；
//! 3. 后续企业版 HTTP/JSON-RPC 网关。

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use seevon_confluence::browse::CqlQuery;
use seevon_confluence::index::WikiQuery;
use seevon_core::config::{JiraToolsConfig, WikiToolsConfig};
use seevon_core::{Error, McpAccessConfig, Result, Service};
use seevon_domain::{
    TaskStatus, builtin_workflow_templates, default_provider_policies,
};
use seevon_gitlab::{MergeOptions, MrQuery, MrScope, MrUpdate, NewMergeRequest, NotePosition};
use seevon_jira::CommentVisibility;
use seevon_jira::WorklogInput;
use seevon_jira::index::IndexQuery;
use seevon_workspace::{
    CreateTaskInput, DocInput, DocPatch, SaveAgentProfileInput, TodoInput, TodoPatch,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::context::{ATTENTION_EVENT, AppContext, TASKS_EVENT, WORKSPACE_SYNCED_EVENT};
use crate::policy::{CallerInfo, RiskLevel, enforce_and_audit};
use crate::{
    activity, attention, code_refs, gitlab_ops, jira_ops, search, settings_ops, weekly, wiki_ops,
    worklog, workspace_ops,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RpcErrorPayload {
    pub code: String,
    pub message: String,
}

impl RpcErrorPayload {
    pub fn from_error(err: &Error) -> Self {
        let code = match err {
            Error::NotConfigured(_) => "NOT_CONFIGURED",
            Error::MissingToken(_) => "MISSING_TOKEN",
            Error::SessionRequired(_) => "SESSION_REQUIRED",
            Error::InvalidUrl(_) => "INVALID_URL",
            Error::Unauthorized { .. } => "UNAUTHORIZED",
            Error::Forbidden { .. } => "FORBIDDEN",
            Error::Conflict(_) => "CONFLICT",
            Error::PolicyDenied(_) => "POLICY_DENIED",
            Error::Http { .. } => "HTTP_ERROR",
            Error::Network(_) => "NETWORK_ERROR",
            Error::Keyring(_) => "KEYRING_ERROR",
            Error::Io(_) => "IO_ERROR",
            Error::Json(_) => "JSON_ERROR",
            Error::Other(_) => "ERROR",
        };
        Self {
            code: code.into(),
            message: err.to_string(),
        }
    }

    pub fn into_error(self) -> Error {
        match self.code.as_str() {
            "CONFLICT" => Error::Conflict(self.message),
            "POLICY_DENIED" => Error::PolicyDenied(self.message),
            _ => Error::Other(self.message),
        }
    }
}

fn req_str(params: &Value, key: &str) -> Result<String> {
    params
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| Error::Other(format!("缺少必填字符串参数：{key}")))
}

fn opt_str(params: &Value, key: &str) -> Option<String> {
    params
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn req_u64(params: &Value, key: &str) -> Result<u64> {
    params
        .get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| Error::Other(format!("缺少必填整数参数：{key}")))
}

fn opt_u64(params: &Value, key: &str) -> Option<u64> {
    params.get(key).and_then(Value::as_u64)
}

fn opt_bool(params: &Value, key: &str, default: bool) -> bool {
    params.get(key).and_then(Value::as_bool).unwrap_or(default)
}

fn parse_field<T: serde::de::DeserializeOwned>(params: &Value, key: &str) -> Result<T> {
    let raw = params
        .get(key)
        .cloned()
        .ok_or_else(|| Error::Other(format!("缺少参数：{key}")))?;
    Ok(serde_json::from_value(raw)?)
}

fn out<T: Serialize>(val: T) -> Result<Value> {
    Ok(serde_json::to_value(val)?)
}

/// 分发执行单次业务 RPC 请求，自动完成权限判定与写操作审计。
/// 使用 `Box::pin` 隔离大型异步分支状态机尺寸，防止 Debug 构建下 Tokio 工作线程栈溢出。
pub fn dispatch<'a>(
    ctx: &'a Arc<AppContext>,
    caller: &'a CallerInfo,
    method: &'a str,
    params: Value,
) -> Pin<Box<dyn Future<Output = Result<Value>> + Send + 'a>> {
    Box::pin(dispatch_inner(ctx, caller, method, params))
}

async fn dispatch_inner(
    ctx: &Arc<AppContext>,
    caller: &CallerInfo,
    method: &str,
    params: Value,
) -> Result<Value> {
    let guard = |risk: RiskLevel, resource: &str, detail: &str| -> Result<()> {
        enforce_and_audit(ctx, caller, method, resource, risk, detail)
    };

    match method {
        // ==================== 系统诊断与设置 ====================
        "ping" => {
            guard(RiskLevel::ReadOnly, "system", "")?;
            out(json!({ "ok": true, "pid": std::process::id(), "deviceId": ctx.workspace.device_id() }))
        }
        "doctor" => {
            guard(RiskLevel::ReadOnly, "system", "")?;
            let probe = opt_bool(&params, "probeNetwork", true);
            out(settings_ops::doctor_report(ctx, probe).await?)
        }
        "get_settings" => {
            guard(RiskLevel::ReadOnly, "settings", "")?;
            out(settings_ops::get_settings(ctx)?)
        }
        "save_settings" => {
            let input: settings_ops::SettingsInput = parse_field(&params, "input")?;
            guard(RiskLevel::PrivilegedAdmin, "settings", "更新连接器设置与凭据")?;
            out(settings_ops::save_settings(ctx, input)?)
        }
        "clear_token" => {
            let service: Service = parse_field(&params, "service")?;
            guard(RiskLevel::PrivilegedAdmin, service.key(), "清除服务凭据")?;
            out(settings_ops::clear_token(ctx, service)?)
        }
        "test_connection" => {
            let service: Service = parse_field(&params, "service")?;
            guard(RiskLevel::ReadOnly, service.key(), "")?;
            out(settings_ops::test_connection(ctx, service).await?)
        }
        "web_access_status" => {
            guard(RiskLevel::ReadOnly, "session", "")?;
            out(settings_ops::web_access_status(ctx).await?)
        }
        "mcp_get_settings" => {
            guard(RiskLevel::ReadOnly, "mcp", "")?;
            out(settings_ops::get_mcp_settings(ctx))
        }
        "mcp_save_settings" => {
            let settings: McpAccessConfig = parse_field(&params, "settings")?;
            guard(RiskLevel::PrivilegedAdmin, "mcp", "更新 MCP 访问控制策略")?;
            out(settings_ops::save_mcp_settings(ctx, settings)?)
        }
        "audit_logs" => {
            guard(RiskLevel::ReadOnly, "audit", "")?;
            let limit = opt_u64(&params, "limit").unwrap_or(50) as usize;
            out(ctx.run_ws(move |ws| ws.list_audit_logs(limit)).await?)
        }

        // ==================== 全局感知（Today / Search / Worklog / Activity） ====================
        "today_attention" => {
            guard(RiskLevel::ReadOnly, "today", "")?;
            out(attention::today_attention(ctx).await?)
        }
        "global_search" => {
            guard(RiskLevel::ReadOnly, "search", "")?;
            let query = req_str(&params, "query")?;
            let options = params
                .get("options")
                .filter(|v| !v.is_null())
                .cloned()
                .map(serde_json::from_value)
                .transpose()?;
            out(search::global_search(ctx, &query, options).await?)
        }
        "ws_worklog" => {
            guard(RiskLevel::ReadOnly, "worklog", "")?;
            let day = opt_str(&params, "day")
                .unwrap_or_else(|| chrono::Local::now().format("%Y-%m-%d").to_string());
            out(worklog::daily_worklog(ctx, &day).await?)
        }
        "jira_activity" => {
            guard(RiskLevel::ReadOnly, "activity", "")?;
            out(activity::get_activity(ctx))
        }
        "jira_activity_poll" => {
            guard(RiskLevel::ReadOnly, "activity", "")?;
            out(activity::poll_activity(ctx).await?)
        }
        "jira_activity_read" => {
            let ids: Option<Vec<String>> = params
                .get("ids")
                .filter(|v| !v.is_null())
                .cloned()
                .map(serde_json::from_value)
                .transpose()?;
            guard(RiskLevel::WorkspaceWrite, "activity", "标记动态已读")?;
            let feed = activity::mark_activity_read(ctx, ids).await?;
            ctx.emit_empty(ATTENTION_EVENT);
            out(feed)
        }

        // ==================== 工作空间（待办、笔记、日记、知识库、同步） ====================
        "ws_todos" => {
            guard(RiskLevel::ReadOnly, "todos", "")?;
            out(ctx.run_ws(|ws| ws.todos()).await?)
        }
        "ws_todo_get" => {
            guard(RiskLevel::ReadOnly, "todos", "")?;
            let id = req_str(&params, "id")?;
            out(ctx.run_ws(move |ws| ws.todo(&id)).await?)
        }
        "ws_save_todo" => {
            let input: TodoInput = parse_field(&params, "input")?;
            let res_id = input.id.clone().unwrap_or_else(|| "new".into());
            guard(RiskLevel::WorkspaceWrite, &format!("todo:{res_id}"), &input.title)?;
            let saved = ctx.run_ws(move |ws| ws.save_todo(input)).await?;
            ctx.emit_empty(WORKSPACE_SYNCED_EVENT);
            ctx.emit_empty(ATTENTION_EVENT);
            out(saved)
        }
        "ws_patch_todo" => {
            let id = req_str(&params, "id")?;
            let patch: TodoPatch = parse_field(&params, "patch")?;
            let detail = patch.title.as_deref().unwrap_or("局部更新待办");
            guard(RiskLevel::WorkspaceWrite, &format!("todo:{id}"), detail)?;
            let saved = ctx.run_ws(move |ws| ws.patch_todo(&id, patch)).await?;
            ctx.emit_empty(WORKSPACE_SYNCED_EVENT);
            ctx.emit_empty(ATTENTION_EVENT);
            out(saved)
        }
        "ws_set_todo_done" => {
            let id = req_str(&params, "id")?;
            let done = opt_bool(&params, "done", true);
            let action_desc = if done { "完成待办" } else { "取消完成待办" };
            let lookup = id.clone();
            let existing = ctx.run_ws(move |ws| ws.todo(&lookup)).await?;
            if let Some(todo) = existing.as_ref().filter(|t| workspace_ops::is_wiki_inline_todo(t))
                && let Some(page) = todo.ref_key.as_deref()
            {
                guard(
                    RiskLevel::ExternalWrite(Service::Confluence),
                    &format!("wiki:{page}"),
                    &format!("{action_desc}（同步 Confluence 页面内联任务）"),
                )?;
            } else {
                guard(RiskLevel::WorkspaceWrite, &format!("todo:{id}"), action_desc)?;
            }
            let updated = workspace_ops::set_todo_done_with_loaded(ctx, &id, existing, done).await?;
            ctx.emit_empty(ATTENTION_EVENT);
            out(updated)
        }
        "ws_move_todo" => {
            let id = req_str(&params, "id")?;
            let sort = params.get("sort").and_then(Value::as_f64).unwrap_or(0.0);
            guard(RiskLevel::WorkspaceWrite, &format!("todo:{id}"), "调整排序")?;
            ctx.run_ws(move |ws| ws.move_todo(&id, sort)).await?;
            ctx.emit_empty(WORKSPACE_SYNCED_EVENT);
            out(Value::Null)
        }
        "ws_delete_todo" => {
            let id = req_str(&params, "id")?;
            guard(RiskLevel::WorkspaceWrite, &format!("todo:{id}"), "软删除待办")?;
            ctx.run_ws(move |ws| ws.delete_todo(&id)).await?;
            ctx.emit_empty(WORKSPACE_SYNCED_EVENT);
            ctx.emit_empty(ATTENTION_EVENT);
            out(Value::Null)
        }
        "ws_restore_todo" => {
            let id = req_str(&params, "id")?;
            guard(RiskLevel::WorkspaceWrite, &format!("todo:{id}"), "恢复已删待办")?;
            let restored = ctx.run_ws(move |ws| ws.restore_todo(&id)).await?;
            ctx.emit_empty(WORKSPACE_SYNCED_EVENT);
            out(restored)
        }
        "ws_deleted_todos" => {
            guard(RiskLevel::ReadOnly, "todos", "")?;
            let days = params.get("days").and_then(Value::as_i64).unwrap_or(30);
            let since = chrono::Utc::now().timestamp_millis() - days * 86_400_000;
            out(ctx.run_ws(move |ws| ws.deleted_todos(since)).await?)
        }
        "ws_refresh_jira_todos" => {
            guard(RiskLevel::WorkspaceWrite, "todos:jira", "从 Jira 同步未解决待办")?;
            out(workspace_ops::refresh_jira_todos(ctx).await?)
        }
        "ws_docs" => {
            guard(RiskLevel::ReadOnly, "docs", "")?;
            let kind = req_str(&params, "kind")?;
            out(ctx.run_ws(move |ws| ws.docs(&kind)).await?)
        }
        "ws_full_docs" => {
            guard(RiskLevel::ReadOnly, "docs", "")?;
            let kind = req_str(&params, "kind")?;
            out(ctx.run_ws(move |ws| ws.full_docs(&kind)).await?)
        }
        "ws_doc" => {
            guard(RiskLevel::ReadOnly, "docs", "")?;
            let id = req_str(&params, "id")?;
            out(ctx.run_ws(move |ws| ws.doc(&id).map(|d| d.filter(|d| !d.deleted))).await?)
        }
        "ws_daily" => {
            guard(RiskLevel::ReadOnly, "daily", "")?;
            let day = opt_str(&params, "day")
                .unwrap_or_else(|| chrono::Local::now().format("%Y-%m-%d").to_string());
            out(ctx.run_ws(move |ws| ws.daily(&day)).await?)
        }
        "ws_daily_days" => {
            guard(RiskLevel::ReadOnly, "daily", "")?;
            out(ctx.run_ws(|ws| ws.daily_days()).await?)
        }
        "ws_save_doc" => {
            let input: DocInput = parse_field(&params, "input")?;
            let res_id = input.id.clone().unwrap_or_else(|| "new".into());
            guard(RiskLevel::WorkspaceWrite, &format!("doc:{res_id}"), &format!("[{}] {}", input.kind, input.title))?;
            let doc = ctx.run_ws(move |ws| ws.save_doc(input)).await?;
            ctx.emit_empty(WORKSPACE_SYNCED_EVENT);
            out(doc)
        }
        "ws_patch_doc" => {
            let id = req_str(&params, "id")?;
            let patch: DocPatch = parse_field(&params, "patch")?;
            let detail = patch.title.as_deref().unwrap_or("局部更新文档");
            guard(RiskLevel::WorkspaceWrite, &format!("doc:{id}"), detail)?;
            let doc = ctx.run_ws(move |ws| ws.patch_doc(&id, patch)).await?;
            ctx.emit_empty(WORKSPACE_SYNCED_EVENT);
            out(doc)
        }
        "ws_move_doc" => {
            let id = req_str(&params, "id")?;
            let parent_id = opt_str(&params, "parentId");
            let sort = params.get("sort").and_then(Value::as_f64).unwrap_or(0.0);
            guard(RiskLevel::WorkspaceWrite, &format!("doc:{id}"), "移动文档位置")?;
            let doc = ctx.run_ws(move |ws| ws.move_doc(&id, parent_id.as_deref(), sort)).await?;
            ctx.emit_empty(WORKSPACE_SYNCED_EVENT);
            out(doc)
        }
        "ws_delete_doc" => {
            let id = req_str(&params, "id")?;
            guard(RiskLevel::WorkspaceWrite, &format!("doc:{id}"), "软删除文档")?;
            let n = ctx.run_ws(move |ws| ws.delete_doc(&id)).await?;
            ctx.emit_empty(WORKSPACE_SYNCED_EVENT);
            out(n)
        }
        "ws_deleted_docs" => {
            guard(RiskLevel::ReadOnly, "docs", "")?;
            let kind = opt_str(&params, "kind");
            let days = params.get("days").and_then(Value::as_i64).unwrap_or(30);
            let since = chrono::Utc::now().timestamp_millis() - days * 86_400_000;
            out(ctx.run_ws(move |ws| ws.deleted_docs(kind.as_deref(), since)).await?)
        }
        "ws_restore_doc" => {
            let id = req_str(&params, "id")?;
            guard(RiskLevel::WorkspaceWrite, &format!("doc:{id}"), "恢复已删文档")?;
            let n = ctx.run_ws(move |ws| ws.restore_doc(&id)).await?;
            ctx.emit_empty(WORKSPACE_SYNCED_EVENT);
            out(n)
        }
        "ws_tags" => {
            guard(RiskLevel::ReadOnly, "tags", "")?;
            out(workspace_ops::tags(ctx).await?)
        }
        "ws_backlinks" => {
            guard(RiskLevel::ReadOnly, "backlinks", "")?;
            let system = req_str(&params, "system")?;
            let key = req_str(&params, "key")?;
            out(ctx.run_ws(move |ws| ws.backlinks(&system, &key)).await?)
        }
        "ws_search" => {
            guard(RiskLevel::ReadOnly, "workspace", "")?;
            let query = req_str(&params, "query")?;
            let limit = opt_u64(&params, "limit").unwrap_or(30) as usize;
            out(ctx.run_ws(move |ws| ws.search(&query, limit)).await?)
        }
        "ws_preview_asset" => {
            guard(RiskLevel::ReadOnly, "asset", "")?;
            let id = req_str(&params, "id")?;
            let filename = opt_str(&params, "filename").unwrap_or_else(|| id.clone());
            out(workspace_ops::preview_asset(ctx, id, filename).await?)
        }
        "ws_settings" => {
            guard(RiskLevel::ReadOnly, "workspace", "")?;
            out(workspace_ops::workspace_settings(ctx, None))
        }
        "ws_sync" => {
            guard(RiskLevel::WorkspaceWrite, "workspace:sync", "触发 Seevon/v1 同步")?;
            out(workspace_ops::sync_now(ctx).await?)
        }
        "kb_clip_jira" => {
            let key = req_str(&params, "key")?;
            let parent_id = opt_str(&params, "parentId");
            guard(RiskLevel::WorkspaceWrite, &format!("jira:{key}"), "沉淀 Jira 问题到知识库")?;
            out(wiki_ops::clip_jira_to_kb(ctx, &key, parent_id).await?)
        }
        "kb_clip_wiki" => {
            let page = req_str(&params, "page")?;
            let parent_id = opt_str(&params, "parentId");
            let reclip_doc_id = opt_str(&params, "reclipDocId");
            guard(RiskLevel::WorkspaceWrite, &format!("wiki:{page}"), "剪藏 Wiki 页面到知识库")?;
            out(wiki_ops::clip_wiki_to_kb(ctx, &page, parent_id, reclip_doc_id).await?)
        }
        "kb_publish_to_wiki" => {
            let doc_id = req_str(&params, "docId")?;
            let mode = opt_str(&params, "mode").unwrap_or_else(|| "create".into());
            let parent = opt_str(&params, "parent");
            guard(RiskLevel::ExternalWrite(Service::Confluence), &format!("doc:{doc_id}"), &format!("发布知识库文档到 Wiki ({mode})"))?;
            out(wiki_ops::publish_kb_doc_to_wiki(ctx, &doc_id, &mode, parent.as_deref()).await?)
        }

        // ==================== 周报中心 ====================
        "weekly_load" => {
            guard(RiskLevel::ReadOnly, "weekly", "")?;
            let section = opt_str(&params, "section");
            out(weekly::weekly_load(ctx, section.as_deref()).await?)
        }
        "weekly_draft" => {
            guard(RiskLevel::ReadOnly, "weekly", "")?;
            let section = opt_str(&params, "section");
            out(weekly::weekly_draft(ctx, section).await?)
        }
        "weekly_create_week" => {
            guard(RiskLevel::ExternalWrite(Service::Confluence), "weekly", "创建本周周报小节")?;
            out(weekly::weekly_create_week(ctx).await?)
        }
        "weekly_save" => {
            let input: weekly::SaveWeeklyInput = parse_field(&params, "input")?;
            guard(RiskLevel::ExternalWrite(Service::Confluence), "weekly", &format!("保存周报小节 {}", input.section))?;
            out(weekly::weekly_save(ctx, input).await?)
        }

        // ==================== Jira 与本机问题库 ====================
        "jira_me" => {
            guard(RiskLevel::ReadOnly, "jira", "")?;
            out(ctx.jira_username().await?)
        }
        "jira_search" => {
            guard(RiskLevel::ReadOnly, "jira", "")?;
            let jql = req_str(&params, "jql")?;
            let start_at = opt_u64(&params, "startAt").unwrap_or(0) as u32;
            let max_results = opt_u64(&params, "maxResults").unwrap_or(50) as u32;
            let fields: Vec<String> = params
                .get("fields")
                .filter(|v| !v.is_null())
                .cloned()
                .map(serde_json::from_value)
                .transpose()?
                .unwrap_or_default();
            out(jira_ops::search(ctx, &jql, start_at, max_results, &fields).await?)
        }
        "jira_issue" => {
            guard(RiskLevel::ReadOnly, "jira", "")?;
            let key = req_str(&params, "key")?;
            out(jira_ops::load_issue(ctx, &ctx.jira()?, &key).await?)
        }
        "jira_issue_context" => {
            guard(RiskLevel::ReadOnly, "jira", "")?;
            let key = req_str(&params, "key")?;
            out(jira_ops::jira_issue_context(ctx, &key).await?)
        }
        "jira_transitions" => {
            guard(RiskLevel::ReadOnly, "jira", "")?;
            let key = req_str(&params, "key")?;
            out(ctx.jira()?.transitions(&key).await?)
        }
        "jira_transition" => {
            let key = req_str(&params, "key")?;
            let transition_id = req_str(&params, "transitionId")?;
            let fields = params.get("fields").cloned().unwrap_or_else(|| json!({}));
            let comment = opt_str(&params, "comment");
            let visibility: Option<CommentVisibility> = params
                .get("visibility")
                .filter(|v| !v.is_null())
                .cloned()
                .map(serde_json::from_value)
                .transpose()?;
            guard(RiskLevel::ExternalWrite(Service::Jira), &key, &format!("流转状态 -> {transition_id}"))?;
            out(jira_ops::transition_issue(ctx, &key, &transition_id, fields, comment.as_deref(), visibility.as_ref()).await?)
        }
        "jira_add_comment" => {
            let key = req_str(&params, "key")?;
            let body = req_str(&params, "body")?;
            let visibility: Option<CommentVisibility> = params
                .get("visibility")
                .filter(|v| !v.is_null())
                .cloned()
                .map(serde_json::from_value)
                .transpose()?;
            guard(RiskLevel::ExternalWrite(Service::Jira), &key, "添加 Jira 评论")?;
            let c = ctx.jira()?.add_comment(&key, &body, visibility.as_ref()).await?;
            out(jira_ops::mark_comment_mine(ctx, c).await)
        }
        "jira_update_comment" => {
            let key = req_str(&params, "key")?;
            let id = req_str(&params, "id")?;
            let body = req_str(&params, "body")?;
            let visibility: Option<CommentVisibility> = params
                .get("visibility")
                .filter(|v| !v.is_null())
                .cloned()
                .map(serde_json::from_value)
                .transpose()?;
            guard(RiskLevel::ExternalWrite(Service::Jira), &key, &format!("修改评论 {id}"))?;
            let c = ctx.jira()?.update_comment(&key, &id, &body, visibility.as_ref()).await?;
            out(jira_ops::mark_comment_mine(ctx, c).await)
        }
        "jira_delete_comment" => {
            let key = req_str(&params, "key")?;
            let id = req_str(&params, "id")?;
            guard(RiskLevel::ExternalWrite(Service::Jira), &key, &format!("删除评论 {id}"))?;
            ctx.jira()?.delete_comment(&key, &id).await?;
            out(Value::Null)
        }
        "jira_assign" => {
            let key = req_str(&params, "key")?;
            let assignee = opt_str(&params, "assignee");
            guard(RiskLevel::ExternalWrite(Service::Jira), &key, &format!("分配经办人 {:?}", assignee))?;
            let jira = ctx.jira()?;
            jira.assign(&key, assignee.as_deref()).await?;
            out(jira_ops::load_issue(ctx, &jira, &key).await?)
        }
        "jira_priorities" => {
            guard(RiskLevel::ReadOnly, "jira", "")?;
            out(jira_ops::priorities(ctx).await?)
        }
        "jira_set_priority" => {
            let key = req_str(&params, "key")?;
            let priority_id = req_str(&params, "priorityId")?;
            guard(RiskLevel::ExternalWrite(Service::Jira), &key, &format!("设置优先级 {priority_id}"))?;
            let jira = ctx.jira()?;
            jira.update_issue(&key, json!({ "priority": { "id": priority_id } })).await?;
            out(jira_ops::load_issue(ctx, &jira, &key).await?)
        }
        "jira_create_projects" => {
            guard(RiskLevel::ReadOnly, "jira", "")?;
            out(jira_ops::create_projects(ctx).await?)
        }
        "jira_create_fields" => {
            guard(RiskLevel::ReadOnly, "jira", "")?;
            let project_key = req_str(&params, "projectKey")?;
            let issue_type_id = req_str(&params, "issueTypeId")?;
            out(ctx.jira()?.create_fields(&project_key, &issue_type_id).await?)
        }
        "jira_edit_fields" => {
            guard(RiskLevel::ReadOnly, "jira", "")?;
            let key = req_str(&params, "key")?;
            out(ctx.jira()?.edit_fields(&key).await?)
        }
        "jira_create_issue" => {
            let fields = params.get("fields").cloned().ok_or_else(|| Error::Other("缺少 fields".into()))?;
            let attachments: Vec<String> = params
                .get("attachments")
                .filter(|v| !v.is_null())
                .cloned()
                .map(serde_json::from_value)
                .transpose()?
                .unwrap_or_default();
            guard(RiskLevel::ExternalWrite(Service::Jira), "jira:new", "创建 Jira 问题")?;
            out(jira_ops::create_issue(ctx, fields, &attachments).await?)
        }
        "jira_update_issue" => {
            let key = req_str(&params, "key")?;
            let fields = params.get("fields").cloned().ok_or_else(|| Error::Other("缺少 fields".into()))?;
            guard(RiskLevel::ExternalWrite(Service::Jira), &key, "更新 Jira 问题字段")?;
            let jira = ctx.jira()?;
            jira.update_issue(&key, fields).await?;
            out(jira_ops::load_issue(ctx, &jira, &key).await?)
        }
        "jira_link_types" => {
            guard(RiskLevel::ReadOnly, "jira", "")?;
            out(ctx.jira()?.link_types().await?)
        }
        "jira_add_link" => {
            let key = req_str(&params, "key")?;
            let type_id = req_str(&params, "typeId")?;
            let other = req_str(&params, "other")?;
            let outward = opt_bool(&params, "outward", true);
            guard(RiskLevel::ExternalWrite(Service::Jira), &key, &format!("关联问题 {other}"))?;
            let jira = ctx.jira()?;
            jira.add_link(&key, &type_id, &other, outward).await?;
            out(jira_ops::load_issue(ctx, &jira, &key).await?)
        }
        "jira_delete_link" => {
            let key = req_str(&params, "key")?;
            let link_id = req_str(&params, "linkId")?;
            guard(RiskLevel::ExternalWrite(Service::Jira), &key, &format!("删除关联 {link_id}"))?;
            let jira = ctx.jira()?;
            jira.delete_link(&link_id).await?;
            out(jira_ops::load_issue(ctx, &jira, &key).await?)
        }
        "jira_worklogs" => {
            guard(RiskLevel::ReadOnly, "jira", "")?;
            let key = req_str(&params, "key")?;
            out(ctx.jira()?.worklogs(&key).await?)
        }
        "jira_my_worklogs" => {
            guard(RiskLevel::ReadOnly, "jira", "")?;
            let from = req_str(&params, "from")?;
            let to = req_str(&params, "to")?;
            out(jira_ops::my_worklogs(ctx, &from, &to).await?)
        }
        "jira_save_worklog" => {
            let key = req_str(&params, "key")?;
            let id = opt_str(&params, "id");
            let input: WorklogInput = parse_field(&params, "input")?;
            guard(RiskLevel::ExternalWrite(Service::Jira), &key, &format!("登记/修改工时 {}", input.time_spent))?;
            let jira = ctx.jira()?;
            match id {
                Some(id) => jira.update_worklog(&key, &id, &input).await?,
                None => jira.add_worklog(&key, &input).await?,
            }
            out(jira.worklogs(&key).await?)
        }
        "jira_delete_worklog" => {
            let key = req_str(&params, "key")?;
            let id = req_str(&params, "id")?;
            guard(RiskLevel::ExternalWrite(Service::Jira), &key, &format!("删除工时 {id}"))?;
            let jira = ctx.jira()?;
            jira.delete_worklog(&key, &id).await?;
            out(jira.worklogs(&key).await?)
        }
        "jira_history" => {
            guard(RiskLevel::ReadOnly, "jira", "")?;
            let key = req_str(&params, "key")?;
            out(ctx.jira()?.history(&key).await?)
        }
        "jira_find_users" => {
            guard(RiskLevel::ReadOnly, "jira", "")?;
            let query = req_str(&params, "query")?;
            let field = opt_str(&params, "field").unwrap_or_default();
            let issue_key = opt_str(&params, "issueKey");
            let project_key = opt_str(&params, "projectKey");
            out(ctx.jira()?.find_users(&query, &field, issue_key.as_deref(), project_key.as_deref()).await?)
        }
        "jira_reminders" => {
            guard(RiskLevel::ReadOnly, "jira", "")?;
            out(jira_ops::jira_reminders(ctx, None).await?)
        }
        "jira_stats" => {
            guard(RiskLevel::ReadOnly, "jira", "")?;
            let period = opt_str(&params, "period").unwrap_or_else(|| "this-month".into());
            out(jira_ops::jira_personal_stats(ctx, &period).await?)
        }
        "jira_similar_issues" => {
            guard(RiskLevel::ReadOnly, "jira", "")?;
            let key = req_str(&params, "key")?;
            let summary = match opt_str(&params, "summary").filter(|s| !s.trim().is_empty()) {
                Some(s) => s,
                None => ctx.jira()?.issue(&key).await?.summary.summary,
            };
            let resolved_only = opt_bool(&params, "resolvedOnly", true);
            out(jira_ops::jira_similar_issues(ctx, &key, &summary, resolved_only).await?)
        }
        "jira_preview_attachment" => {
            guard(RiskLevel::ReadOnly, "attachment", "")?;
            let url = req_str(&params, "url")?;
            let filename = req_str(&params, "filename")?;
            let mime = opt_str(&params, "mime").unwrap_or_else(|| "application/octet-stream".into());
            let service: Service = params
                .get("service")
                .filter(|v| !v.is_null())
                .cloned()
                .map(serde_json::from_value)
                .transpose()?
                .unwrap_or(Service::Jira);
            out(jira_ops::preview_attachment(ctx, &url, &filename, &mime, service, None).await?)
        }
        "jira_download_attachment" => {
            guard(RiskLevel::ReadOnly, "attachment", "")?;
            let url = req_str(&params, "url")?;
            let filename = req_str(&params, "filename")?;
            let service: Service = params
                .get("service")
                .filter(|v| !v.is_null())
                .cloned()
                .map(serde_json::from_value)
                .transpose()?
                .unwrap_or(Service::Jira);
            let out_dir = opt_str(&params, "outDir")
                .map(std::path::PathBuf::from)
                .or_else(dirs::download_dir)
                .unwrap_or_else(std::env::temp_dir);
            out(jira_ops::download_attachment_to_dir(ctx, &url, &filename, service, &out_dir, None).await?)
        }
        "jira_upload_attachments" => {
            let key = req_str(&params, "key")?;
            let paths: Vec<String> = parse_field(&params, "paths")?;
            guard(RiskLevel::ExternalWrite(Service::Jira), &key, &format!("上传 {} 个附件", paths.len()))?;
            out(jira_ops::upload_attachments(ctx, &key, paths, None).await?)
        }
        "jira_index_status" => {
            guard(RiskLevel::ReadOnly, "jira-index", "")?;
            out(jira_ops::jira_index_status(ctx).await?)
        }
        "jira_index_sync" => {
            guard(RiskLevel::WorkspaceWrite, "jira-index", "同步本机问题索引")?;
            let wait = opt_bool(&params, "wait", true);
            if wait {
                let changed = jira_ops::sync_jira_index_once(ctx).await?;
                out(json!({ "changed": changed, "status": jira_ops::jira_index_status(ctx).await? }))
            } else {
                jira_ops::wake_jira_index(ctx);
                out(json!({ "scheduled": true }))
            }
        }
        "jira_index_rebuild" => {
            guard(RiskLevel::WorkspaceWrite, "jira-index", "重建本机问题索引")?;
            out(jira_ops::jira_index_rebuild(ctx).await?)
        }
        "jira_index_search" => {
            guard(RiskLevel::ReadOnly, "jira-index", "")?;
            let query: IndexQuery = parse_field(&params, "query")?;
            out(jira_ops::jira_index_search(ctx, query).await?)
        }
        "jira_tools_settings" => {
            guard(RiskLevel::ReadOnly, "jira-tools", "")?;
            out(ctx.config().jira_tools)
        }
        "jira_save_tools_settings" => {
            let settings: JiraToolsConfig = parse_field(&params, "settings")?;
            guard(RiskLevel::PrivilegedAdmin, "jira-tools", "修改 Jira 增强配置")?;
            out(jira_ops::save_jira_tools_settings(ctx, settings).await?)
        }

        // ==================== Confluence / Wiki 与无损编辑 ====================
        "wiki_spaces" => {
            guard(RiskLevel::ReadOnly, "wiki", "")?;
            out(wiki_ops::wiki_spaces(ctx).await?)
        }
        "wiki_space_roots" => {
            guard(RiskLevel::ReadOnly, "wiki", "")?;
            let space = req_str(&params, "space")?;
            out(ctx.confluence()?.space_roots(&space).await?)
        }
        "wiki_children" => {
            guard(RiskLevel::ReadOnly, "wiki", "")?;
            let page = req_str(&params, "page")?;
            out(ctx.confluence()?.children(&page).await?)
        }
        "wiki_page" => {
            guard(RiskLevel::ReadOnly, "wiki", "")?;
            let page = req_str(&params, "page")?;
            let format = opt_str(&params, "format");
            let detail = wiki_ops::wiki_page(ctx, &page).await?;
            if format.as_deref() == Some("markdown") {
                let cfg = ctx.config();
                let base = cfg.base_url(Service::Confluence).unwrap_or_default();
                let md = seevon_document::convert::html_to_markdown(&detail.html, base);
                out(json!({
                    "id": detail.id,
                    "title": detail.title,
                    "spaceKey": detail.space_key,
                    "spaceName": detail.space_name,
                    "version": detail.version,
                    "modified": detail.modified,
                    "modifiedBy": detail.modified_by,
                    "canEdit": detail.can_edit,
                    "url": detail.url,
                    "markdown": md,
                }))
            } else {
                out(detail)
            }
        }
        "wiki_resolve" => {
            guard(RiskLevel::ReadOnly, "wiki", "")?;
            let input = req_str(&params, "input")?;
            out(ctx.confluence()?.resolve_page(&input).await?)
        }
        "wiki_recent" => {
            guard(RiskLevel::ReadOnly, "wiki", "")?;
            let limit = opt_u64(&params, "limit").unwrap_or(30) as u32;
            out(wiki_ops::wiki_recent(ctx, limit).await?)
        }
        "wiki_versions" => {
            guard(RiskLevel::ReadOnly, "wiki", "")?;
            let page = req_str(&params, "page")?;
            let id = wiki_ops::resolve_page_id(ctx, &page).await?;
            out(ctx.confluence()?.versions(&id).await?)
        }
        "wiki_diff" => {
            guard(RiskLevel::ReadOnly, "wiki", "")?;
            let page = req_str(&params, "page")?;
            let id = wiki_ops::resolve_page_id(ctx, &page).await?;
            let from = req_u64(&params, "from")?;
            let to = req_u64(&params, "to")?;
            out(wiki_ops::wiki_diff(ctx, &id, from, to).await?)
        }
        "wiki_comments" => {
            guard(RiskLevel::ReadOnly, "wiki", "")?;
            let page = req_str(&params, "page")?;
            let id = wiki_ops::resolve_page_id(ctx, &page).await?;
            out(ctx.confluence()?.comments(&id).await?)
        }
        "wiki_add_comment" => {
            let page = req_str(&params, "page")?;
            let id = wiki_ops::resolve_page_id(ctx, &page).await?;
            let parent = opt_str(&params, "parent");
            let text = req_str(&params, "text")?;
            guard(RiskLevel::ExternalWrite(Service::Confluence), &id, "发表 Wiki 评论")?;
            out(wiki_ops::wiki_add_comment(ctx, &id, parent.as_deref(), &text).await?)
        }
        "wiki_set_task" => {
            let page = req_str(&params, "page")?;
            let id = wiki_ops::resolve_page_id(ctx, &page).await?;
            let task = req_str(&params, "task")?;
            let done = opt_bool(&params, "done", true);
            guard(RiskLevel::ExternalWrite(Service::Confluence), &id, &format!("更新内联任务 #{task} -> {done}"))?;
            wiki_ops::wiki_set_task(ctx, &id, &task, done).await?;
            out(Value::Null)
        }
        "wiki_search" => {
            guard(RiskLevel::ReadOnly, "wiki", "")?;
            let query: WikiQuery = parse_field(&params, "query")?;
            let server = opt_bool(&params, "server", false);
            let start = opt_u64(&params, "start").unwrap_or(0) as u32;
            out(wiki_ops::wiki_search(ctx, query, server, start).await?)
        }
        "wiki_cql" => {
            guard(RiskLevel::ReadOnly, "wiki", "")?;
            let cql: CqlQuery = parse_field(&params, "query")?;
            let me = ctx.wiki_me().await.map(|(_, name)| name).unwrap_or_default();
            let (total, hits) = ctx.confluence()?.cql_search(&cql, &me).await?;
            out(json!({ "total": total, "hits": hits }))
        }
        "wiki_issue_pages" => {
            guard(RiskLevel::ReadOnly, "wiki", "")?;
            let key = req_str(&params, "key")?;
            out(wiki_ops::wiki_issue_pages(ctx, &key).await?)
        }
        "wiki_attachments" => {
            guard(RiskLevel::ReadOnly, "wiki", "")?;
            let page = req_str(&params, "page")?;
            let id = wiki_ops::resolve_page_id(ctx, &page).await?;
            out(ctx.confluence()?.attachments(&id).await?)
        }
        "wiki_upload_attachment" => {
            let page = req_str(&params, "page")?;
            let id = wiki_ops::resolve_page_id(ctx, &page).await?;
            let path = req_str(&params, "path")?;
            guard(RiskLevel::ExternalWrite(Service::Confluence), &id, &format!("上传附件 {path}"))?;
            wiki_ops::upload_attachment(ctx, &id, &path).await?;
            out(Value::Null)
        }
        "wiki_templates" => {
            guard(RiskLevel::ReadOnly, "wiki", "")?;
            let space = opt_str(&params, "space");
            out(ctx.confluence()?.templates(space.as_deref()).await?)
        }
        "wiki_edit" => {
            guard(RiskLevel::ReadOnly, "wiki", "")?;
            let page = req_str(&params, "page")?;
            out(wiki_ops::wiki_edit(ctx, &page).await?)
        }
        "wiki_preview_save" => {
            guard(RiskLevel::ReadOnly, "wiki", "")?;
            let page = opt_str(&params, "page");
            let xhtml = req_str(&params, "xhtml")?;
            let fragments: Vec<String> = parse_field(&params, "fragments")?;
            out(wiki_ops::wiki_preview_save(ctx, page.as_deref(), &xhtml, &fragments).await?)
        }
        "wiki_save" => {
            let page = req_str(&params, "page")?;
            let id = wiki_ops::resolve_page_id(ctx, &page).await?;
            let title = req_str(&params, "title")?;
            let xhtml = req_str(&params, "xhtml")?;
            let fragments: Vec<String> = params
                .get("fragments")
                .filter(|v| !v.is_null())
                .cloned()
                .map(serde_json::from_value)
                .transpose()?
                .unwrap_or_default();
            let base_version = req_u64(&params, "baseVersion")?;
            let minor_edit = opt_bool(&params, "minorEdit", false);
            let message = opt_str(&params, "message").unwrap_or_default();
            guard(RiskLevel::ExternalWrite(Service::Confluence), &id, &format!("保存页面《{title}》基准 v{base_version}"))?;
            out(wiki_ops::wiki_save(ctx, &id, &title, &xhtml, &fragments, base_version, minor_edit, &message, None).await?)
        }
        "wiki_create_markdown" => {
            let space = req_str(&params, "space")?;
            let parent = opt_str(&params, "parent");
            let title = req_str(&params, "title")?;
            let markdown = req_str(&params, "markdown")?;
            guard(RiskLevel::ExternalWrite(Service::Confluence), &format!("space:{space}"), &format!("新建页面《{title}》"))?;
            let (storage, _assets) = seevon_document::convert::markdown_to_storage(&markdown);
            let id = ctx.confluence()?.create_in(&space, parent.as_deref(), title.trim(), &storage).await?;
            wiki_ops::wake_wiki_index(ctx);
            out(json!({ "id": id, "url": ctx.confluence()?.page_url(&id) }))
        }
        "wiki_agent_prepare_edit" => {
            guard(RiskLevel::ReadOnly, "wiki", "")?;
            let page = req_str(&params, "page")?;
            out(wiki_ops::wiki_agent_prepare_edit(ctx, &page).await?)
        }
        "wiki_agent_commit_edit" => {
            let edit_token = req_str(&params, "editToken")?;
            let title = opt_str(&params, "title");
            let editable_xhtml = req_str(&params, "editableXhtml")?;
            let minor_edit = opt_bool(&params, "minorEdit", false);
            let message = opt_str(&params, "message").unwrap_or_default();
            let dry_run = opt_bool(&params, "dryRun", true);
            if dry_run {
                guard(RiskLevel::ReadOnly, "wiki", "")?;
            } else {
                guard(RiskLevel::ExternalWrite(Service::Confluence), &format!("token:{edit_token}"), "Agent 无损提交 Wiki 页面修改")?;
            }
            out(wiki_ops::wiki_agent_commit_edit(ctx, &edit_token, title.as_deref(), &editable_xhtml, minor_edit, &message, dry_run).await?)
        }
        "wiki_index_status" => {
            guard(RiskLevel::ReadOnly, "wiki-index", "")?;
            out(wiki_ops::wiki_index_status(ctx).await?)
        }
        "wiki_index_sync" => {
            guard(RiskLevel::WorkspaceWrite, "wiki-index", "同步本机 Wiki 索引")?;
            let wait = opt_bool(&params, "wait", true);
            if wait {
                let changed = wiki_ops::sync_wiki_index_once(ctx).await?;
                out(json!({ "changed": changed, "status": wiki_ops::wiki_index_status(ctx).await? }))
            } else {
                wiki_ops::wake_wiki_index(ctx);
                out(json!({ "scheduled": true }))
            }
        }
        "wiki_index_rebuild" => {
            guard(RiskLevel::WorkspaceWrite, "wiki-index", "重建本机 Wiki 索引")?;
            out(wiki_ops::wiki_index_rebuild(ctx).await?)
        }
        "wiki_tools_settings" => {
            guard(RiskLevel::ReadOnly, "wiki-tools", "")?;
            out(ctx.config().wiki_tools)
        }
        "wiki_save_tools_settings" => {
            let settings: WikiToolsConfig = parse_field(&params, "settings")?;
            guard(RiskLevel::PrivilegedAdmin, "wiki-tools", "修改 Wiki 增强配置")?;
            out(wiki_ops::save_wiki_tools_settings(ctx, settings).await?)
        }

        // ==================== GitLab 代码与合并请求 ====================
        "gl_me" => {
            guard(RiskLevel::ReadOnly, "gitlab", "")?;
            out(ctx.gitlab()?.current_user().await?)
        }
        "gl_projects" => {
            guard(RiskLevel::ReadOnly, "gitlab", "")?;
            let search = opt_str(&params, "search");
            out(gitlab_ops::projects(ctx, search.as_deref()).await?)
        }
        "gl_project" => {
            guard(RiskLevel::ReadOnly, "gitlab", "")?;
            if let Some(id) = opt_u64(&params, "id") {
                out(ctx.gitlab()?.project(id).await?)
            } else {
                let path = req_str(&params, "path")?;
                out(ctx.gitlab()?.project_by_path(&path).await?)
            }
        }
        "gl_branches" => {
            guard(RiskLevel::ReadOnly, "gitlab", "")?;
            let project = req_u64(&params, "project")?;
            let search = opt_str(&params, "search");
            out(ctx.gitlab()?.branches(project, search.as_deref()).await?)
        }
        "gl_tree" => {
            guard(RiskLevel::ReadOnly, "gitlab", "")?;
            let project = req_u64(&params, "project")?;
            let git_ref = req_str(&params, "gitRef")?;
            let path = opt_str(&params, "path").unwrap_or_default();
            out(ctx.gitlab()?.tree(project, &git_ref, &path).await?)
        }
        "gl_file" => {
            guard(RiskLevel::ReadOnly, "gitlab", "")?;
            let project = req_u64(&params, "project")?;
            let git_ref = req_str(&params, "gitRef")?;
            let path = req_str(&params, "path")?;
            out(ctx.gitlab()?.file(project, &git_ref, &path).await?)
        }
        "gl_commits" => {
            guard(RiskLevel::ReadOnly, "gitlab", "")?;
            let project = req_u64(&params, "project")?;
            let git_ref = req_str(&params, "gitRef")?;
            let path = opt_str(&params, "path");
            let page = opt_u64(&params, "page").unwrap_or(1) as u32;
            out(ctx.gitlab()?.commits(project, &git_ref, path.as_deref(), page).await?)
        }
        "gl_commit" => {
            guard(RiskLevel::ReadOnly, "gitlab", "")?;
            let project = req_u64(&params, "project")?;
            let sha = req_str(&params, "sha")?;
            out(ctx.gitlab()?.commit(project, &sha).await?)
        }
        "gl_compare" => {
            guard(RiskLevel::ReadOnly, "gitlab", "")?;
            let project = req_u64(&params, "project")?;
            let from = req_str(&params, "from")?;
            let to = req_str(&params, "to")?;
            out(ctx.gitlab()?.compare(project, &from, &to).await?)
        }
        "gl_merge_requests" => {
            guard(RiskLevel::ReadOnly, "gitlab", "")?;
            let scope: MrScope = parse_field(&params, "scope")?;
            let query: MrQuery = params
                .get("query")
                .filter(|v| !v.is_null())
                .cloned()
                .map(serde_json::from_value)
                .transpose()?
                .unwrap_or_default();
            out(ctx.gitlab()?.merge_requests(scope, &query).await?)
        }
        "gl_project_merge_requests" => {
            guard(RiskLevel::ReadOnly, "gitlab", "")?;
            let project = req_str(&params, "project")?;
            let query: MrQuery = params
                .get("query")
                .filter(|v| !v.is_null())
                .cloned()
                .map(serde_json::from_value)
                .transpose()?
                .unwrap_or_default();
            out(ctx.gitlab()?.project_merge_requests(&project, &query).await?)
        }
        "gl_merge_request" => {
            guard(RiskLevel::ReadOnly, "gitlab", "")?;
            let project = req_str(&params, "project")?;
            let iid = req_u64(&params, "iid")?;
            out(ctx.gitlab()?.merge_request(&project, iid).await?)
        }
        "gl_mr_context" => {
            guard(RiskLevel::ReadOnly, "gitlab", "")?;
            let project = req_str(&params, "project")?;
            let iid = req_u64(&params, "iid")?;
            out(gitlab_ops::gitlab_mr_context(ctx, &project, iid).await?)
        }
        "gl_mr_changes" => {
            guard(RiskLevel::ReadOnly, "gitlab", "")?;
            let project = req_str(&params, "project")?;
            let iid = req_u64(&params, "iid")?;
            out(ctx.gitlab()?.mr_changes(&project, iid).await?)
        }
        "gl_mr_commits" => {
            guard(RiskLevel::ReadOnly, "gitlab", "")?;
            let project = req_str(&params, "project")?;
            let iid = req_u64(&params, "iid")?;
            out(ctx.gitlab()?.mr_commits(&project, iid).await?)
        }
        "gl_mr_discussions" => {
            guard(RiskLevel::ReadOnly, "gitlab", "")?;
            let project = req_str(&params, "project")?;
            let iid = req_u64(&params, "iid")?;
            out(ctx.gitlab()?.mr_discussions(&project, iid).await?)
        }
        "gl_mr_approvals" => {
            guard(RiskLevel::ReadOnly, "gitlab", "")?;
            let project = req_str(&params, "project")?;
            let iid = req_u64(&params, "iid")?;
            out(ctx.gitlab()?.mr_approvals(&project, iid).await?)
        }
        "gl_mr_add_note" => {
            let project = req_str(&params, "project")?;
            let iid = req_u64(&params, "iid")?;
            let body = req_str(&params, "body")?;
            let position: Option<NotePosition> = params
                .get("position")
                .filter(|v| !v.is_null())
                .cloned()
                .map(serde_json::from_value)
                .transpose()?;
            guard(RiskLevel::ExternalWrite(Service::Gitlab), &format!("{project}!{iid}"), "发表 MR 审查评论")?;
            let gitlab = ctx.gitlab()?;
            match position {
                Some(pos) => out(gitlab.mr_add_diff_note(&project, iid, &body, &pos).await?),
                None => out(gitlab.mr_add_note(&project, iid, &body).await?),
            }
        }
        "gl_mr_reply" => {
            let project = req_str(&params, "project")?;
            let iid = req_u64(&params, "iid")?;
            let discussion = req_str(&params, "discussion")?;
            let body = req_str(&params, "body")?;
            guard(RiskLevel::ExternalWrite(Service::Gitlab), &format!("{project}!{iid}"), &format!("回复讨论 {discussion}"))?;
            out(ctx.gitlab()?.mr_reply(&project, iid, &discussion, &body).await?)
        }
        "gl_mr_edit_note" => {
            let project = req_str(&params, "project")?;
            let iid = req_u64(&params, "iid")?;
            let note = req_u64(&params, "note")?;
            let body = req_str(&params, "body")?;
            guard(RiskLevel::ExternalWrite(Service::Gitlab), &format!("{project}!{iid}"), &format!("编辑评论 {note}"))?;
            out(ctx.gitlab()?.mr_edit_note(&project, iid, note, &body).await?)
        }
        "gl_mr_delete_note" => {
            let project = req_str(&params, "project")?;
            let iid = req_u64(&params, "iid")?;
            let note = req_u64(&params, "note")?;
            guard(RiskLevel::ExternalWrite(Service::Gitlab), &format!("{project}!{iid}"), &format!("删除评论 {note}"))?;
            ctx.gitlab()?.mr_delete_note(&project, iid, note).await?;
            out(Value::Null)
        }
        "gl_mr_resolve" => {
            let project = req_str(&params, "project")?;
            let iid = req_u64(&params, "iid")?;
            let discussion = req_str(&params, "discussion")?;
            let resolved = opt_bool(&params, "resolved", true);
            guard(RiskLevel::ExternalWrite(Service::Gitlab), &format!("{project}!{iid}"), &format!("解决讨论 {discussion}={resolved}"))?;
            out(ctx.gitlab()?.mr_resolve(&project, iid, &discussion, resolved).await?)
        }
        "gl_mr_approve" => {
            let project = req_str(&params, "project")?;
            let iid = req_u64(&params, "iid")?;
            let approve = opt_bool(&params, "approve", true);
            guard(RiskLevel::ExternalWrite(Service::Gitlab), &format!("{project}!{iid}"), &format!("Approve MR={approve}"))?;
            out(ctx.gitlab()?.mr_approve(&project, iid, approve).await?)
        }
        "gl_mr_create" => {
            let project = req_str(&params, "project")?;
            let mr: NewMergeRequest = parse_field(&params, "mr")?;
            guard(RiskLevel::ExternalWrite(Service::Gitlab), &project, &format!("创建 MR {} -> {}", mr.source_branch, mr.target_branch))?;
            out(ctx.gitlab()?.mr_create(&project, &mr).await?)
        }
        "gl_mr_update" => {
            let project = req_str(&params, "project")?;
            let iid = req_u64(&params, "iid")?;
            let update: MrUpdate = parse_field(&params, "update")?;
            guard(RiskLevel::ExternalWrite(Service::Gitlab), &format!("{project}!{iid}"), "更新 MR 元数据")?;
            out(ctx.gitlab()?.mr_update(&project, iid, &update).await?)
        }
        "gl_mr_merge" => {
            let project = req_str(&params, "project")?;
            let iid = req_u64(&params, "iid")?;
            let options: MergeOptions = parse_field(&params, "options")?;
            // PRD D-10：合并 MR 属于 L3 特权动作，MCP 一律拦截，仅限桌面端或 CLI 人工确认触发
            guard(RiskLevel::PrivilegedAdmin, &format!("{project}!{iid}"), "合并 Merge Request")?;
            out(ctx.gitlab()?.mr_merge(&project, iid, &options).await?)
        }

        // ==================== 问题 ↔ 代码双向关联 ====================
        "issue_code_refs" => {
            guard(RiskLevel::ReadOnly, "coderef", "")?;
            let key = req_str(&params, "key")?;
            let texts: Vec<code_refs::IssueText> = match params.get("texts").filter(|v| !v.is_null()) {
                Some(v) => serde_json::from_value(v.clone())?,
                None => {
                    let issue = ctx.jira()?.issue(&key).await?;
                    code_refs::texts_from_issue(&issue)
                }
            };
            out(code_refs::issue_code_refs(ctx, &key, &texts).await?)
        }
        "code_related_issues" => {
            guard(RiskLevel::ReadOnly, "coderef", "")?;
            let target: code_refs::CodeTarget = parse_field(&params, "target")?;
            out(code_refs::code_related_issues(ctx, target).await?)
        }

        // ==================== 智能空间基线（Task / Workflow / Policy / Profile / Artifact / Link） ====================
        "task_list" => {
            guard(RiskLevel::ReadOnly, "tasks", "")?;
            out(ctx.run_ws(|ws| ws.list_tasks()).await?)
        }
        "task_get" => {
            guard(RiskLevel::ReadOnly, "tasks", "")?;
            let id = req_str(&params, "id")?;
            out(ctx.run_ws(move |ws| ws.get_task(&id)).await?)
        }
        "task_create" => {
            let input: CreateTaskInput = parse_field(&params, "input")?;
            guard(RiskLevel::WorkspaceWrite, "task:new", &input.spec.objective)?;
            let task = ctx.run_ws(move |ws| ws.create_task(input)).await?;
            ctx.emit(TASKS_EVENT, &task.id);
            ctx.emit_empty(ATTENTION_EVENT);
            out(task)
        }
        "task_update_draft" => {
            let id = req_str(&params, "id")?;
            let input: CreateTaskInput = parse_field(&params, "input")?;
            let expected_revision = req_u64(&params, "expectedRevision")? as u32;
            guard(RiskLevel::WorkspaceWrite, &format!("task:{id}"), "更新自主任务草稿")?;
            let task = ctx
                .run_ws(move |ws| ws.update_task_draft(&id, input, expected_revision))
                .await?;
            ctx.emit(TASKS_EVENT, &task.id);
            ctx.emit_empty(ATTENTION_EVENT);
            out(task)
        }
        "task_transition_status" => {
            let id = req_str(&params, "id")?;
            let status: TaskStatus = parse_field(&params, "status")?;
            let expected_revision = opt_u64(&params, "expectedRevision").map(|v| v as u32);
            guard(RiskLevel::WorkspaceWrite, &format!("task:{id}"), &format!("任务状态 -> {}", status.as_str()))?;
            let task = ctx
                .run_ws(move |ws| ws.transition_task_status(&id, status, expected_revision))
                .await?;
            ctx.emit(TASKS_EVENT, &task.id);
            ctx.emit_empty(ATTENTION_EVENT);
            out(task)
        }
        "task_cancel" => {
            let id = req_str(&params, "id")?;
            let expected_revision = match opt_u64(&params, "expectedRevision") {
                Some(rev) => rev as u32,
                None => {
                    let lookup = id.clone();
                    ctx.run_ws(move |ws| ws.get_task(&lookup))
                        .await?
                        .ok_or_else(|| Error::Other("自主任务不存在".into()))?
                        .revision
                }
            };
            guard(RiskLevel::WorkspaceWrite, &format!("task:{id}"), "取消自主任务")?;
            let task = ctx.run_ws(move |ws| ws.cancel_task(&id, expected_revision)).await?;
            ctx.emit(TASKS_EVENT, &task.id);
            ctx.emit_empty(ATTENTION_EVENT);
            out(task)
        }
        "task_delete" => {
            let id = req_str(&params, "id")?;
            guard(RiskLevel::WorkspaceWrite, &format!("task:{id}"), "删除自主任务")?;
            ctx.run_ws(move |ws| ws.delete_task(&id)).await?;
            ctx.emit_empty(TASKS_EVENT);
            ctx.emit_empty(ATTENTION_EVENT);
            out(Value::Null)
        }
        "workflow_templates" => {
            guard(RiskLevel::ReadOnly, "workflows", "")?;
            out(builtin_workflow_templates())
        }
        "provider_policies" => {
            guard(RiskLevel::ReadOnly, "policies", "")?;
            out(default_provider_policies())
        }
        "agent_profiles" => {
            guard(RiskLevel::ReadOnly, "profiles", "")?;
            out(ctx.run_ws(|ws| ws.list_agent_profiles()).await?)
        }
        "agent_profile_save" => {
            let input: SaveAgentProfileInput = parse_field(&params, "input")?;
            guard(RiskLevel::PrivilegedAdmin, "profiles", &format!("保存 Agent Profile {}", input.name))?;
            out(ctx.run_ws(move |ws| ws.save_agent_profile(input)).await?)
        }
        "agent_profile_delete" => {
            let id = req_str(&params, "id")?;
            guard(RiskLevel::PrivilegedAdmin, &format!("profile:{id}"), "删除 Agent Profile")?;
            ctx.run_ws(move |ws| ws.delete_agent_profile(&id)).await?;
            out(Value::Null)
        }
        "task_approvals" => {
            guard(RiskLevel::ReadOnly, "approvals", "")?;
            let task_id = opt_str(&params, "taskId");
            out(ctx.run_ws(move |ws| ws.list_approvals(task_id.as_deref())).await?)
        }
        "artifact_list" => {
            guard(RiskLevel::ReadOnly, "artifacts", "")?;
            let task_id = opt_str(&params, "taskId");
            out(ctx.run_ws(move |ws| ws.list_artifacts(task_id.as_deref())).await?)
        }
        "object_links_for" => {
            guard(RiskLevel::ReadOnly, "links", "")?;
            let object_type = req_str(&params, "objectType")?;
            let object_id = req_str(&params, "objectId")?;
            out(ctx.run_ws(move |ws| ws.object_links_for(&object_type, &object_id)).await?)
        }

        // ==================== 本地文件直接预览辅助 ====================
        "preview_local_file" => {
            if caller.channel == crate::policy::Channel::Mcp {
                return Err(Error::PolicyDenied(
                    "MCP 默认仅允许通过 asset_id 预览工作区已授权资产，禁止直接读取本机文件路径".into(),
                ));
            }
            guard(RiskLevel::ReadOnly, "preview", "")?;
            let path = req_str(&params, "path")?;
            let max_bytes = opt_u64(&params, "maxBytes").unwrap_or(jira_ops::MAX_PREVIEW_INPUT_BYTES);
            let p = std::path::PathBuf::from(&path);
            let filename = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.clone());
            let mime = mime_guess::from_path(&p).first_or_octet_stream().to_string();
            let bytes = read_local_file_bounded(&p, max_bytes).await?;
            let res = tokio::task::spawn_blocking(move || seevon_preview::preview(&filename, &mime, &bytes))
                .await
                .map_err(|e| Error::Other(e.to_string()))?;
            out(res)
        }

        other => Err(Error::Other(format!("未知的应用层方法：{other}"))),
    }
}

async fn read_local_file_bounded(path: &std::path::Path, max_bytes: u64) -> Result<Vec<u8>> {
    use tokio::io::AsyncReadExt;
    let file = tokio::fs::File::open(path).await?;
    let len = file.metadata().await?.len();
    if len > max_bytes {
        return Err(Error::Other(format!(
            "本地文件超过预览读取上限（最大 {} 字节，实际 {} 字节）",
            max_bytes, len
        )));
    }
    let mut bytes = Vec::with_capacity(len.min(8 * 1024 * 1024) as usize);
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() as u64 > max_bytes {
        return Err(Error::Other(format!(
            "本地文件超过预览读取上限（最大 {} 字节）",
            max_bytes
        )));
    }
    Ok(bytes)
}

/// 判断指定 RPC 方法是否为无副作用的只读查询（供本机 IPC 中途断连时决定是否可安全回退重连）。
pub fn is_read_only_method(method: &str) -> bool {
    matches!(
        method,
        "ping"
            | "doctor"
            | "get_settings"
            | "test_connection"
            | "web_access_status"
            | "mcp_get_settings"
            | "audit_logs"
            | "today_attention"
            | "global_search"
            | "ws_worklog"
            | "jira_activity"
            | "jira_activity_poll"
            | "ws_todos"
            | "ws_todo_get"
            | "ws_deleted_todos"
            | "ws_docs"
            | "ws_full_docs"
            | "ws_doc"
            | "ws_daily"
            | "ws_daily_days"
            | "ws_deleted_docs"
            | "ws_tags"
            | "ws_backlinks"
            | "ws_search"
            | "ws_preview_asset"
            | "ws_get_settings"
            | "weekly_load"
            | "weekly_draft"
            | "jira_cached_search"
            | "jira_search"
            | "jira_lookup_issue"
            | "jira_fields"
            | "jira_priorities"
            | "jira_my_worklogs"
            | "jira_issue"
            | "jira_issue_context"
            | "jira_transitions"
            | "jira_comment_levels"
            | "jira_me"
            | "jira_watchers"
            | "jira_votes"
            | "jira_favourite_filters"
            | "jira_similar_issues"
            | "jira_index_status"
            | "jira_index_search"
            | "jira_viewed"
            | "jira_tools_settings"
            | "jira_reminders"
            | "jira_preview_attachment"
            | "jira_edit_fields"
            | "jira_cached_create_projects"
            | "jira_create_projects"
            | "jira_create_fields"
            | "jira_search_users"
            | "jira_suggested_assignees"
            | "jira_issue_history"
            | "jira_worklogs"
            | "jira_my_stats"
            | "wiki_cached_spaces"
            | "wiki_spaces"
            | "wiki_roots"
            | "wiki_children"
            | "wiki_page"
            | "wiki_page_markdown"
            | "wiki_search"
            | "wiki_pages_for_issue"
            | "wiki_recent"
            | "wiki_resolve_link"
            | "wiki_versions"
            | "wiki_version_diff"
            | "wiki_preview_attachment"
            | "wiki_index_status"
            | "wiki_tools_settings"
            | "ws_wiki_page"
            | "gl_cached_projects"
            | "gl_projects"
            | "gl_project"
            | "gl_project_by_path"
            | "gl_merge_requests"
            | "gl_merge_request"
            | "gl_mr_changes"
            | "gl_mr_discussions"
            | "gl_mr_commits"
            | "gl_mr_approvals"
            | "gl_mr_context"
            | "gl_branches"
            | "gl_commits"
            | "gl_commit"
            | "gl_compare"
            | "gl_tree"
            | "gl_file"
            | "gl_search_code"
            | "gl_search_users"
            | "code_for_issue"
            | "code_related_issues"
            | "task_list"
            | "task_get"
            | "task_templates"
            | "agent_profiles"
            | "task_approvals"
            | "artifact_list"
            | "object_links_for"
            | "preview_local_file"
    )
}
