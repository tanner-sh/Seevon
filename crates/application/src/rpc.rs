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
use seevon_core::IntelligenceConfig;
use seevon_core::config::{JiraToolsConfig, WikiToolsConfig};
use seevon_core::{Error, McpAccessConfig, Result, Service, WebhookSettingsConfig};
use seevon_domain::{
    InteractionMode, LineAnnotation, PermissionMode, TaskStatus, builtin_workflow_templates,
};
use seevon_execution::DiffScopeKind;
use seevon_gitlab::{MergeOptions, MrQuery, MrScope, MrUpdate, NewMergeRequest, NotePosition};
use seevon_jira::CommentVisibility;
use seevon_jira::WorklogInput;
use seevon_jira::index::IndexQuery;
use seevon_workspace::{CreateTaskInput, SaveAgentProfileInput};
use seevon_workspace::{DocInput, DocPatch, TodoInput, TodoPatch};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::context::{
    ATTENTION_EVENT, AppContext, JIRA_ISSUE_CHANGED_EVENT, SETTINGS_CHANGED_EVENT,
    WORKSPACE_SYNCED_EVENT,
};
use crate::policy::{
    CallerInfo, Channel, RiskLevel, enforce_and_audit, enforce_privileged_read, record_denied_audit,
};
use crate::{
    activity, attention, code_refs, gitlab_ops, jira_ops, search, settings_ops, webhook, weekly,
    wiki_ops, worklog, workspace_ops,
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
    params.get(key).and_then(Value::as_str).map(str::to_string)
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

fn is_commit_dry_run(params: &Value) -> bool {
    match params.get("dryRun") {
        None | Some(Value::Null) => true,
        Some(Value::Bool(b)) => *b,
        Some(_) => false,
    }
}

fn target_page_id_param(params: &Value) -> Option<String> {
    opt_str(params, "pageId")
        .or_else(|| opt_str(params, "page"))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

enum JiraMarkdownFieldsScope<'a> {
    EditIssue(&'a str),
    CreateIssue,
    Transition(&'a str, &'a str),
}

fn has_custom_string_fields(fields: &Value) -> bool {
    fields.as_object().is_some_and(|map| {
        map.iter()
            .any(|(k, v)| k.starts_with("customfield_") && v.is_string())
    })
}

async fn apply_jira_fields_markdown(
    ctx: &AppContext,
    mut fields: Value,
    markdown: bool,
    scope: JiraMarkdownFieldsScope<'_>,
) -> Value {
    if !markdown {
        return fields;
    }
    let Some(map) = fields.as_object_mut() else {
        return fields;
    };
    for key in ["description", "environment"] {
        if let Some(raw) = map.get(key).and_then(Value::as_str).map(str::to_string) {
            map.insert(
                key.to_string(),
                Value::String(seevon_document::markdown_to_jira_markup(&raw)),
            );
        }
    }
    if !has_custom_string_fields(&Value::Object(map.clone())) {
        return fields;
    }
    // 仅对字段元数据确认属于 textarea 的自定义多行字段做 Markdown 转换，避免误伤日期、Epic 链接或单行文本
    let textarea_keys: std::collections::HashSet<String> = match (ctx.jira(), scope) {
        (Ok(jira), JiraMarkdownFieldsScope::EditIssue(key)) => jira
            .edit_fields(key)
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|f| f.kind == "textarea")
            .map(|f| f.key)
            .collect(),
        (Ok(jira), JiraMarkdownFieldsScope::CreateIssue) => {
            let project_key = map
                .get("project")
                .and_then(|p| p.get("key"))
                .and_then(Value::as_str);
            let issue_type_id = map
                .get("issuetype")
                .and_then(|t| t.get("id"))
                .and_then(Value::as_str);
            match (project_key, issue_type_id) {
                (Some(proj), Some(itype)) => jira
                    .create_fields(proj, itype)
                    .await
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|f| f.kind == "textarea")
                    .map(|f| f.key)
                    .collect(),
                _ => std::collections::HashSet::new(),
            }
        }
        (Ok(jira), JiraMarkdownFieldsScope::Transition(key, transition_id)) => jira
            .transitions(key)
            .await
            .unwrap_or_default()
            .into_iter()
            .find(|t| t.id == transition_id)
            .map(|t| {
                t.fields
                    .into_iter()
                    .filter(|f| f.kind == "textarea")
                    .map(|f| f.key)
                    .collect()
            })
            .unwrap_or_default(),
        _ => std::collections::HashSet::new(),
    };
    for key in textarea_keys {
        if key.starts_with("customfield_")
            && let Some(raw) = map.get(&key).and_then(Value::as_str).map(str::to_string)
        {
            map.insert(
                key,
                Value::String(seevon_document::markdown_to_jira_markup(&raw)),
            );
        }
    }
    fields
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

/// 判断指定 RPC 方法是否属于「智能工作（Beta）」受门控范围。
/// 注：`intelligence_get_settings`、`intelligence_save_settings`、`daemon_status`、`daemon_active_count`、
/// `daemon_stop` 与 `daemon_shutdown_internal` 始终开放，用于开关 Beta 功能或停止残留守护进程。
pub fn is_intelligence_rpc_method(method: &str) -> bool {
    matches!(
        method,
        "task_list"
            | "task_get"
            | "task_source_references"
            | "task_workbench"
            | "task_events"
            | "task_diff"
            | "task_create"
            | "task_update_draft"
            | "task_submit"
            | "task_archive_answer"
            | "task_recover_delivery"
            | "task_transition_status"
            | "task_steer"
            | "task_queue_input"
            | "task_queue_update"
            | "task_queue_remove"
            | "task_interrupt"
            | "task_revert_checkpoint"
            | "task_switch_modes"
            | "task_switch_profile"
            | "task_coordinate"
            | "task_workspace_preview"
            | "task_group_list"
            | "task_group_create"
            | "task_group_retry_failed"
            | "task_provide_input"
            | "task_decide_approval"
            | "task_pause"
            | "task_resume"
            | "task_retry"
            | "task_cancel"
            | "task_delete"
            | "task_run_validation"
            | "task_land_deliverables"
            | "task_apply_patch"
            | "task_open_terminal"
            | "workflow_templates"
            | "agent_providers_discover"
            | "agent_profiles"
            | "agent_profile_probe"
            | "agent_provider_models"
            | "agent_profile_save"
            | "agent_profile_delete"
            | "task_approvals"
            | "artifact_list"
            | "artifact_get"
            | "daemon_start"
    )
}

async fn dispatch_inner(
    ctx: &Arc<AppContext>,
    caller: &CallerInfo,
    method: &str,
    params: Value,
) -> Result<Value> {
    if is_intelligence_rpc_method(method) {
        ctx.require_intelligence_enabled()?;
    }
    let guard = |risk: RiskLevel, resource: &str, detail: &str| -> Result<()> {
        enforce_and_audit(ctx, caller, method, resource, risk, detail)
    };
    let guard_privileged_read = |resource: &str, detail: &str| -> Result<()> {
        enforce_privileged_read(ctx, caller, method, resource, detail)
    };

    match method {
        // ==================== 系统诊断与设置 ====================
        "ping" => {
            guard(RiskLevel::ReadOnly, "system", "")?;
            out(
                json!({ "ok": true, "pid": std::process::id(), "deviceId": ctx.workspace.device_id() }),
            )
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
            guard(
                RiskLevel::PrivilegedAdmin,
                "settings",
                "更新连接器设置与凭据",
            )?;
            out(settings_ops::save_settings(ctx, input)?)
        }
        "clear_token" => {
            let service: Service = parse_field(&params, "service")?;
            guard(RiskLevel::PrivilegedAdmin, service.key(), "清除服务凭据")?;
            out(settings_ops::clear_token(ctx, service)?)
        }
        "auth_use_local_store" => {
            guard(
                RiskLevel::PrivilegedAdmin,
                "credentials",
                "切换并迁移凭据至本机私有 0600 文件存储",
            )?;
            out(ctx.migrate_secrets_to_local_files()?)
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
        "webhook_settings_get" => {
            guard_privileged_read("webhooks", "读取 Webhook 全局轮询设置")?;
            out(webhook::get_webhook_settings(ctx))
        }
        "webhook_settings_save" => {
            let settings: WebhookSettingsConfig = parse_field(&params, "settings")?;
            guard(
                RiskLevel::PrivilegedAdmin,
                "webhooks",
                "更新 Webhook 全局轮询设置",
            )?;
            out(webhook::save_webhook_settings(ctx, settings)?)
        }
        "webhook_endpoints_list" => {
            guard_privileged_read("webhooks", "读取出站 Webhook 端点列表")?;
            out(webhook::list_endpoints(ctx).await?)
        }
        "webhook_endpoint_save" => {
            let input: webhook::SaveWebhookEndpointInput = parse_field(&params, "input")?;
            let res_id = input.id.clone().unwrap_or_else(|| "new".into());
            guard(
                RiskLevel::PrivilegedAdmin,
                &format!("webhook:{res_id}"),
                &format!("保存出站 Webhook {}", input.name),
            )?;
            out(webhook::save_endpoint(ctx, input).await?)
        }
        "webhook_endpoint_delete" => {
            let id = req_str(&params, "id")?;
            guard(
                RiskLevel::PrivilegedAdmin,
                &format!("webhook:{id}"),
                "删除出站 Webhook 端点",
            )?;
            out(json!({ "deleted": webhook::delete_endpoint(ctx, &id).await? }))
        }
        "webhook_endpoint_test" => {
            let id = req_str(&params, "id")?;
            let event_type = opt_str(&params, "eventType");
            guard(
                RiskLevel::PrivilegedAdmin,
                &format!("webhook:{id}"),
                "发送出站 Webhook 连通性测试",
            )?;
            out(webhook::test_endpoint(ctx, &id, event_type.as_deref()).await?)
        }
        "webhook_deliveries_list" => {
            guard_privileged_read("webhooks", "读取出站 Webhook 投递日志")?;
            let endpoint_id = opt_str(&params, "endpointId");
            let limit = opt_u64(&params, "limit").unwrap_or(40) as usize;
            out(webhook::list_deliveries(ctx, endpoint_id, limit).await?)
        }
        "webhook_delivery_retry" => {
            let id = req_str(&params, "id")?;
            guard(
                RiskLevel::PrivilegedAdmin,
                &format!("webhook_delivery:{id}"),
                "手动重放 Webhook 投递记录",
            )?;
            out(webhook::retry_delivery(ctx, &id).await?)
        }
        "webhook_poll_now" => {
            guard(
                RiskLevel::PrivilegedAdmin,
                "webhooks",
                "立即执行增量事件检查与出站 Webhook 投递",
            )?;
            if ctx.is_intelligence_enabled()
                && let Some(res) = crate::intelligence::try_forward_to_external_daemon(
                    ctx,
                    caller,
                    "webhook_poll_now",
                    &params,
                )
                .await
            {
                return res;
            }
            out(webhook::poll_and_dispatch_now(ctx).await?)
        }
        "audit_logs" => {
            guard(RiskLevel::ReadOnly, "audit", "")?;
            let limit = opt_u64(&params, "limit").unwrap_or(50) as usize;
            out(ctx.run_ws(move |ws| ws.list_audit_logs(limit)).await?)
        }
        "audit_record_denied" => {
            let action = req_str(&params, "action")?;
            let resource = opt_str(&params, "resource").unwrap_or_default();
            let risk_level = opt_str(&params, "riskLevel")
                .unwrap_or_else(|| RiskLevel::PrivilegedAdmin.label().into());
            let detail = opt_str(&params, "detail").unwrap_or_default();
            let error = opt_str(&params, "error").unwrap_or_default();
            record_denied_audit(
                ctx,
                caller,
                &action,
                &resource,
                &risk_level,
                &detail,
                &error,
            );
            out(json!({ "recorded": caller.channel != Channel::Desktop }))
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
            out(activity::mark_activity_read(ctx, ids).await?)
        }

        // ==================== 工作空间（待办、笔记、知识库、同步、备份恢复） ====================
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
            guard(
                RiskLevel::WorkspaceWrite,
                &format!("todo:{res_id}"),
                &input.title,
            )?;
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
            let action_desc = if done {
                "完成待办"
            } else {
                "取消完成待办"
            };
            let lookup = id.clone();
            let existing = ctx.run_ws(move |ws| ws.todo(&lookup)).await?;
            if let Some(todo) = existing
                .as_ref()
                .filter(|t| workspace_ops::is_wiki_inline_todo(t))
                && let Some(page) = todo.ref_key.as_deref()
            {
                guard(
                    RiskLevel::ExternalWrite(Service::Confluence),
                    &format!("wiki:{page}"),
                    &format!("{action_desc}（同步 Confluence 页面内联任务）"),
                )?;
            } else {
                guard(
                    RiskLevel::WorkspaceWrite,
                    &format!("todo:{id}"),
                    action_desc,
                )?;
            }
            let updated =
                workspace_ops::set_todo_done_with_loaded(ctx, &id, existing, done).await?;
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
            guard(
                RiskLevel::WorkspaceWrite,
                &format!("todo:{id}"),
                "软删除待办",
            )?;
            ctx.run_ws(move |ws| ws.delete_todo(&id)).await?;
            ctx.emit_empty(WORKSPACE_SYNCED_EVENT);
            ctx.emit_empty(ATTENTION_EVENT);
            out(Value::Null)
        }
        "ws_restore_todo" => {
            let id = req_str(&params, "id")?;
            guard(
                RiskLevel::WorkspaceWrite,
                &format!("todo:{id}"),
                "恢复已删待办",
            )?;
            let restored = ctx.run_ws(move |ws| ws.restore_todo(&id)).await?;
            ctx.emit_empty(WORKSPACE_SYNCED_EVENT);
            ctx.emit_empty(ATTENTION_EVENT);
            out(restored)
        }
        "ws_deleted_todos" => {
            guard(RiskLevel::ReadOnly, "todos", "")?;
            let days = params.get("days").and_then(Value::as_i64).unwrap_or(30);
            let since = chrono::Utc::now().timestamp_millis() - days * 86_400_000;
            out(ctx.run_ws(move |ws| ws.deleted_todos(since)).await?)
        }
        "ws_refresh_jira_todos" => {
            guard(
                RiskLevel::WorkspaceWrite,
                "todos:jira",
                "从 Jira 同步未解决待办",
            )?;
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
            out(ctx
                .run_ws(move |ws| ws.doc(&id).map(|d| d.filter(|d| !d.deleted)))
                .await?)
        }
        "ws_save_doc" => {
            let input: DocInput = parse_field(&params, "input")?;
            let res_id = input.id.clone().unwrap_or_else(|| "new".into());
            guard(
                RiskLevel::WorkspaceWrite,
                &format!("doc:{res_id}"),
                &format!("[{}] {}", input.kind, input.title),
            )?;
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
            guard(
                RiskLevel::WorkspaceWrite,
                &format!("doc:{id}"),
                "移动文档位置",
            )?;
            let doc = ctx
                .run_ws(move |ws| ws.move_doc(&id, parent_id.as_deref(), sort))
                .await?;
            ctx.emit_empty(WORKSPACE_SYNCED_EVENT);
            out(doc)
        }
        "ws_delete_doc" => {
            let id = req_str(&params, "id")?;
            guard(
                RiskLevel::WorkspaceWrite,
                &format!("doc:{id}"),
                "软删除文档",
            )?;
            let n = ctx.run_ws(move |ws| ws.delete_doc(&id)).await?;
            ctx.emit_empty(WORKSPACE_SYNCED_EVENT);
            out(n)
        }
        "ws_deleted_docs" => {
            guard(RiskLevel::ReadOnly, "docs", "")?;
            let kind = opt_str(&params, "kind");
            let days = params.get("days").and_then(Value::as_i64).unwrap_or(30);
            let since = chrono::Utc::now().timestamp_millis() - days * 86_400_000;
            out(ctx
                .run_ws(move |ws| ws.deleted_docs(kind.as_deref(), since))
                .await?)
        }
        "ws_restore_doc" => {
            let id = req_str(&params, "id")?;
            guard(
                RiskLevel::WorkspaceWrite,
                &format!("doc:{id}"),
                "恢复已删文档",
            )?;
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
            let mut links = ctx.run_ws(move |ws| ws.backlinks(&system, &key)).await?;
            if !ctx.is_intelligence_enabled() {
                links.retain(|b| b.kind != "task" && b.item_type != "task");
            }
            out(links)
        }
        "ws_search" => {
            guard(RiskLevel::ReadOnly, "workspace", "")?;
            let query = req_str(&params, "query")?;
            let limit = opt_u64(&params, "limit").unwrap_or(30) as usize;
            out(ctx.run_ws(move |ws| ws.search(&query, limit)).await?)
        }
        "ws_save_asset" => {
            let data = req_str(&params, "data")?;
            let mime = req_str(&params, "mime")?;
            guard(
                RiskLevel::WorkspaceWrite,
                "asset:new",
                &format!("保存本地资源 ({mime})"),
            )?;
            out(workspace_ops::save_asset_base64(ctx, &data, mime).await?)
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
        "ws_save_settings" => {
            let sync_dir = req_str(&params, "syncDir")?;
            let jira_todos = opt_bool(&params, "jiraTodos", ctx.config().workspace.jira_todos);
            guard(
                RiskLevel::PrivilegedAdmin,
                "workspace:settings",
                &format!("更新工作空间设置 (jiraTodos={jira_todos})"),
            )?;
            let updated =
                workspace_ops::save_workspace_settings(ctx, &sync_dir, jira_todos, None).await?;
            ctx.emit_empty(SETTINGS_CHANGED_EVENT);
            out(updated)
        }
        "ws_sync" => {
            guard(
                RiskLevel::WorkspaceWrite,
                "workspace:sync",
                "触发 Seevon/v1 同步",
            )?;
            out(workspace_ops::sync_now(ctx).await?)
        }
        "ws_backup" => {
            let path = req_str(&params, "path")?;
            guard(
                RiskLevel::PrivilegedAdmin,
                "workspace:backup",
                &format!("备份工作空间至 {path}"),
            )?;
            out(workspace_ops::backup_workspace(ctx, std::path::PathBuf::from(path)).await?)
        }
        "ws_restore" => {
            let path = req_str(&params, "path")?;
            guard(
                RiskLevel::PrivilegedAdmin,
                "workspace:restore",
                &format!("从 {path} 恢复工作空间"),
            )?;
            out(workspace_ops::restore_workspace(ctx, std::path::PathBuf::from(path)).await?)
        }
        "kb_clip_jira" => {
            let key = req_str(&params, "key")?;
            let parent_id = opt_str(&params, "parentId");
            guard(
                RiskLevel::WorkspaceWrite,
                &format!("jira:{key}"),
                "沉淀 Jira 问题到知识库",
            )?;
            out(wiki_ops::clip_jira_to_kb(ctx, &key, parent_id).await?)
        }
        "kb_clip_wiki" => {
            let page = req_str(&params, "page")?;
            let parent_id = opt_str(&params, "parentId");
            let reclip_doc_id = opt_str(&params, "reclipDocId");
            guard(
                RiskLevel::WorkspaceWrite,
                &format!("wiki:{page}"),
                "剪藏 Wiki 页面到知识库",
            )?;
            out(wiki_ops::clip_wiki_to_kb(ctx, &page, parent_id, reclip_doc_id).await?)
        }
        "kb_publish_to_wiki" => {
            let doc_id = req_str(&params, "docId")?;
            let mode = opt_str(&params, "mode").unwrap_or_else(|| "create".into());
            let parent = opt_str(&params, "parent");
            guard(
                RiskLevel::ExternalWrite(Service::Confluence),
                &format!("doc:{doc_id}"),
                &format!("发布知识库文档到 Wiki ({mode})"),
            )?;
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
            guard(
                RiskLevel::ExternalWrite(Service::Confluence),
                "weekly",
                "创建本周周报小节",
            )?;
            out(weekly::weekly_create_week(ctx).await?)
        }
        "weekly_save" => {
            let input: weekly::SaveWeeklyInput = parse_field(&params, "input")?;
            guard(
                RiskLevel::ExternalWrite(Service::Confluence),
                "weekly",
                &format!("保存周报小节 {}", input.section),
            )?;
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
        "jira_epic_issues" => {
            guard(RiskLevel::ReadOnly, "jira", "")?;
            let key = req_str(&params, "key")?;
            let start_at = opt_u64(&params, "startAt").unwrap_or(0) as u32;
            let max_results = opt_u64(&params, "maxResults").unwrap_or(100) as u32;
            out(jira_ops::epic_issues(ctx, &key, start_at, max_results).await?)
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
            let markdown = opt_bool(&params, "markdown", false);
            let raw_fields = params.get("fields").cloned().unwrap_or_else(|| json!({}));
            let comment = opt_str(&params, "comment").map(|c| {
                if markdown && !c.trim().is_empty() {
                    seevon_document::markdown_to_jira_markup(&c)
                } else {
                    c
                }
            });
            let visibility: Option<CommentVisibility> = params
                .get("visibility")
                .filter(|v| !v.is_null())
                .cloned()
                .map(serde_json::from_value)
                .transpose()?;
            guard(
                RiskLevel::ExternalWrite(Service::Jira),
                &key,
                &format!("流转状态 -> {transition_id}"),
            )?;
            let fields = apply_jira_fields_markdown(
                ctx,
                raw_fields,
                markdown,
                JiraMarkdownFieldsScope::Transition(&key, &transition_id),
            )
            .await;
            let issue = jira_ops::transition_issue(
                ctx,
                &key,
                &transition_id,
                fields,
                comment.as_deref(),
                visibility.as_ref(),
            )
            .await?;
            ctx.emit(JIRA_ISSUE_CHANGED_EVENT, &key);
            out(issue)
        }
        "jira_add_comment" => {
            let key = req_str(&params, "key")?;
            let raw_body = req_str(&params, "body")?;
            let body = if opt_bool(&params, "markdown", false) {
                seevon_document::markdown_to_jira_markup(&raw_body)
            } else {
                raw_body
            };
            let visibility: Option<CommentVisibility> = params
                .get("visibility")
                .filter(|v| !v.is_null())
                .cloned()
                .map(serde_json::from_value)
                .transpose()?;
            guard(
                RiskLevel::ExternalWrite(Service::Jira),
                &key,
                "添加 Jira 评论",
            )?;
            let c = ctx
                .jira()?
                .add_comment(&key, &body, visibility.as_ref())
                .await?;
            let marked = jira_ops::mark_comment_mine(ctx, c).await;
            ctx.emit(JIRA_ISSUE_CHANGED_EVENT, &key);
            out(marked)
        }
        "jira_update_comment" => {
            let key = req_str(&params, "key")?;
            let id = req_str(&params, "id")?;
            let raw_body = req_str(&params, "body")?;
            let body = if opt_bool(&params, "markdown", false) {
                seevon_document::markdown_to_jira_markup(&raw_body)
            } else {
                raw_body
            };
            let visibility: Option<CommentVisibility> = params
                .get("visibility")
                .filter(|v| !v.is_null())
                .cloned()
                .map(serde_json::from_value)
                .transpose()?;
            guard(
                RiskLevel::ExternalWrite(Service::Jira),
                &key,
                &format!("修改评论 {id}"),
            )?;
            let c = ctx
                .jira()?
                .update_comment(&key, &id, &body, visibility.as_ref())
                .await?;
            let marked = jira_ops::mark_comment_mine(ctx, c).await;
            ctx.emit(JIRA_ISSUE_CHANGED_EVENT, &key);
            out(marked)
        }
        "jira_delete_comment" => {
            let key = req_str(&params, "key")?;
            let id = req_str(&params, "id")?;
            guard(
                RiskLevel::ExternalWrite(Service::Jira),
                &key,
                &format!("删除评论 {id}"),
            )?;
            ctx.jira()?.delete_comment(&key, &id).await?;
            ctx.emit(JIRA_ISSUE_CHANGED_EVENT, &key);
            out(Value::Null)
        }
        "jira_assign" => {
            let key = req_str(&params, "key")?;
            let assignee = opt_str(&params, "assignee");
            guard(
                RiskLevel::ExternalWrite(Service::Jira),
                &key,
                &format!("分配经办人 {:?}", assignee),
            )?;
            let jira = ctx.jira()?;
            jira.assign(&key, assignee.as_deref()).await?;
            let issue = jira_ops::load_issue(ctx, &jira, &key).await?;
            ctx.emit(JIRA_ISSUE_CHANGED_EVENT, &key);
            out(issue)
        }
        "jira_priorities" => {
            guard(RiskLevel::ReadOnly, "jira", "")?;
            out(jira_ops::priorities(ctx).await?)
        }
        "jira_set_priority" => {
            let key = req_str(&params, "key")?;
            let priority_id = req_str(&params, "priorityId")?;
            guard(
                RiskLevel::ExternalWrite(Service::Jira),
                &key,
                &format!("设置优先级 {priority_id}"),
            )?;
            let jira = ctx.jira()?;
            jira.update_issue(&key, json!({ "priority": { "id": priority_id } }))
                .await?;
            let issue = jira_ops::load_issue(ctx, &jira, &key).await?;
            ctx.emit(JIRA_ISSUE_CHANGED_EVENT, &key);
            out(issue)
        }
        "jira_create_projects" => {
            guard(RiskLevel::ReadOnly, "jira", "")?;
            out(jira_ops::create_projects(ctx).await?)
        }
        "jira_create_fields" => {
            guard(RiskLevel::ReadOnly, "jira", "")?;
            let project_key = req_str(&params, "projectKey")?;
            let issue_type_id = req_str(&params, "issueTypeId")?;
            out(ctx
                .jira()?
                .create_fields(&project_key, &issue_type_id)
                .await?)
        }
        "jira_edit_fields" => {
            guard(RiskLevel::ReadOnly, "jira", "")?;
            let key = req_str(&params, "key")?;
            out(ctx.jira()?.edit_fields(&key).await?)
        }
        "jira_create_issue" => {
            let raw_fields = params
                .get("fields")
                .cloned()
                .ok_or_else(|| Error::Other("缺少 fields".into()))?;
            let markdown = opt_bool(&params, "markdown", false);
            let attachments: Vec<String> = params
                .get("attachments")
                .filter(|v| !v.is_null())
                .cloned()
                .map(serde_json::from_value)
                .transpose()?
                .unwrap_or_default();
            guard(
                RiskLevel::ExternalWrite(Service::Jira),
                "jira:new",
                "创建 Jira 问题",
            )?;
            let fields = apply_jira_fields_markdown(
                ctx,
                raw_fields,
                markdown,
                JiraMarkdownFieldsScope::CreateIssue,
            )
            .await;
            out(jira_ops::create_issue(ctx, fields, &attachments).await?)
        }
        "jira_update_issue" => {
            let key = req_str(&params, "key")?;
            let raw_fields = params
                .get("fields")
                .cloned()
                .ok_or_else(|| Error::Other("缺少 fields".into()))?;
            let markdown = opt_bool(&params, "markdown", false);
            guard(
                RiskLevel::ExternalWrite(Service::Jira),
                &key,
                "更新 Jira 问题字段",
            )?;
            let fields = apply_jira_fields_markdown(
                ctx,
                raw_fields,
                markdown,
                JiraMarkdownFieldsScope::EditIssue(&key),
            )
            .await;
            let jira = ctx.jira()?;
            jira.update_issue(&key, fields).await?;
            let issue = jira_ops::load_issue(ctx, &jira, &key).await?;
            ctx.emit(JIRA_ISSUE_CHANGED_EVENT, &key);
            out(issue)
        }
        "jira_link_types" => {
            guard(RiskLevel::ReadOnly, "jira", "")?;
            out(ctx.jira()?.link_types().await?)
        }
        "jira_add_link" | "jira_link_issues" => {
            let key = req_str(&params, "key")?;
            let type_id = req_str(&params, "typeId")?;
            let other = req_str(&params, "other")?;
            let outward = opt_bool(&params, "outward", true);
            guard(
                RiskLevel::ExternalWrite(Service::Jira),
                &key,
                &format!("关联问题 {other}"),
            )?;
            let jira = ctx.jira()?;
            jira.add_link(&key, &type_id, &other, outward).await?;
            let issue = jira_ops::load_issue(ctx, &jira, &key).await?;
            ctx.emit(JIRA_ISSUE_CHANGED_EVENT, &key);
            out(issue)
        }
        "jira_delete_link" | "jira_delete_issue_link" => {
            let key = opt_str(&params, "key").filter(|k| !k.trim().is_empty());
            let link_id = req_str(&params, "linkId")?;
            let resource = key.as_deref().unwrap_or(&link_id);
            guard(
                RiskLevel::ExternalWrite(Service::Jira),
                resource,
                &format!("删除关联 {link_id}"),
            )?;
            let jira = ctx.jira()?;
            jira.delete_link(&link_id).await?;
            if let Some(ref k) = key {
                let issue = jira_ops::load_issue(ctx, &jira, k).await?;
                ctx.emit(JIRA_ISSUE_CHANGED_EVENT, k);
                out(issue)
            } else {
                ctx.emit(JIRA_ISSUE_CHANGED_EVENT, &link_id);
                out(Value::Null)
            }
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
        "jira_save_worklog" | "jira_add_worklog" | "jira_update_worklog" => {
            let key = req_str(&params, "key")?;
            let id = if method == "jira_update_worklog" {
                Some(req_str(&params, "id")?)
            } else if method == "jira_add_worklog" {
                None
            } else {
                opt_str(&params, "id")
            };
            let input: WorklogInput = parse_field(&params, "input")?;
            guard(
                RiskLevel::ExternalWrite(Service::Jira),
                &key,
                &format!("登记/修改工时 {}", input.time_spent),
            )?;
            let jira = ctx.jira()?;
            match id {
                Some(id) => jira.update_worklog(&key, &id, &input).await?,
                None => jira.add_worklog(&key, &input).await?,
            }
            let logs = jira.worklogs(&key).await?;
            ctx.emit(JIRA_ISSUE_CHANGED_EVENT, &key);
            out(logs)
        }
        "jira_delete_worklog" => {
            let key = req_str(&params, "key")?;
            let id = req_str(&params, "id")?;
            guard(
                RiskLevel::ExternalWrite(Service::Jira),
                &key,
                &format!("删除工时 {id}"),
            )?;
            let jira = ctx.jira()?;
            jira.delete_worklog(&key, &id).await?;
            let logs = jira.worklogs(&key).await?;
            ctx.emit(JIRA_ISSUE_CHANGED_EVENT, &key);
            out(logs)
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
            out(ctx
                .jira()?
                .find_users(&query, &field, issue_key.as_deref(), project_key.as_deref())
                .await?)
        }
        "jira_reminders" => {
            guard(RiskLevel::ReadOnly, "jira", "")?;
            out(jira_ops::jira_reminders(ctx, None).await?)
        }
        "jira_stats" => {
            guard(RiskLevel::ReadOnly, "jira", "")?;
            let period = opt_str(&params, "period").unwrap_or_else(|| "this-month".into());
            let include_issues = opt_bool(&params, "includeIssues", false);
            out(jira_ops::jira_personal_stats(ctx, &period, include_issues).await?)
        }
        "jira_similar_issues" => {
            guard(RiskLevel::ReadOnly, "jira", "")?;
            let key = req_str(&params, "key")?;
            let summary = match opt_str(&params, "summary").filter(|s| !s.trim().is_empty()) {
                Some(s) => s,
                None => ctx
                    .jira()?
                    .lookup_issue(&key, &[])
                    .await?
                    .map(|i| i.summary)
                    .ok_or_else(|| Error::Other(format!("未找到 Jira 问题：{key}")))?,
            };
            let resolved_only = opt_bool(&params, "resolvedOnly", true);
            out(jira_ops::jira_similar_issues(ctx, &key, &summary, resolved_only).await?)
        }
        "jira_preview_attachment" => {
            guard(RiskLevel::ReadOnly, "attachment", "")?;
            let url = req_str(&params, "url")?;
            let filename = req_str(&params, "filename")?;
            let mime =
                opt_str(&params, "mime").unwrap_or_else(|| "application/octet-stream".into());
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
            out(
                jira_ops::download_attachment_to_dir(ctx, &url, &filename, service, &out_dir, None)
                    .await?,
            )
        }
        "jira_upload_attachments" => {
            let key = req_str(&params, "key")?;
            let paths: Vec<String> = parse_field(&params, "paths")?;
            guard(
                RiskLevel::ExternalWrite(Service::Jira),
                &key,
                &format!("上传 {} 个附件", paths.len()),
            )?;
            let uploaded = jira_ops::upload_attachments(ctx, &key, paths, None).await?;
            ctx.emit(JIRA_ISSUE_CHANGED_EVENT, &key);
            out(uploaded)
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
                out(
                    json!({ "changed": changed, "status": jira_ops::jira_index_status(ctx).await? }),
                )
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
            guard(
                RiskLevel::PrivilegedAdmin,
                "jira-tools",
                "修改 Jira 增强配置",
            )?;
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
            let markdown = opt_bool(&params, "markdown", false);
            guard(
                RiskLevel::ExternalWrite(Service::Confluence),
                &id,
                "发表 Wiki 评论",
            )?;
            out(wiki_ops::wiki_add_comment(ctx, &id, parent.as_deref(), &text, markdown).await?)
        }
        "wiki_set_task" => {
            let page = req_str(&params, "page")?;
            let id = wiki_ops::resolve_page_id(ctx, &page).await?;
            let task = req_str(&params, "task")?;
            let done = opt_bool(&params, "done", true);
            guard(
                RiskLevel::ExternalWrite(Service::Confluence),
                &id,
                &format!("更新内联任务 #{task} -> {done}"),
            )?;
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
            let me = ctx
                .wiki_me()
                .await
                .map(|(_, name)| name)
                .unwrap_or_default();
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
            guard(
                RiskLevel::ExternalWrite(Service::Confluence),
                &id,
                &format!("上传附件 {path}"),
            )?;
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
        "wiki_conflict_diff" => {
            guard(RiskLevel::ReadOnly, "wiki", "")?;
            let page_id = opt_str(&params, "pageId")
                .or_else(|| opt_str(&params, "page"))
                .ok_or_else(|| Error::Other("缺少必填字符串参数：pageId".into()))?;
            let draft_html = opt_str(&params, "draftHtml")
                .or_else(|| opt_str(&params, "xhtml"))
                .ok_or_else(|| Error::Other("缺少必填字符串参数：draftHtml".into()))?;
            let draft_fragments: Vec<String> = params
                .get("draftFragments")
                .or_else(|| params.get("fragments"))
                .filter(|v| !v.is_null())
                .cloned()
                .map(serde_json::from_value)
                .transpose()?
                .unwrap_or_default();
            out(wiki_ops::wiki_conflict_diff(ctx, &page_id, &draft_html, &draft_fragments).await?)
        }
        "wiki_prepare_kb_storage" => {
            let page_id = target_page_id_param(&params);
            if let Some(ref pid) = page_id {
                guard(
                    RiskLevel::ExternalWrite(Service::Confluence),
                    pid,
                    "上传知识库本地图片并准备 Wiki Storage",
                )?;
            } else {
                guard(RiskLevel::ReadOnly, "wiki", "")?;
            }
            let markdown = req_str(&params, "markdown")?;
            let (storage, stripped) =
                wiki_ops::clean_or_upload_kb_storage(ctx, &markdown, page_id.as_deref()).await?;
            out(json!({ "storage": storage, "stripped": stripped }))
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
            guard(
                RiskLevel::ExternalWrite(Service::Confluence),
                &id,
                &format!("保存页面《{title}》基准 v{base_version}"),
            )?;
            out(wiki_ops::wiki_save(
                ctx,
                &id,
                &title,
                &xhtml,
                &fragments,
                base_version,
                minor_edit,
                &message,
                None,
            )
            .await?)
        }
        "wiki_create_markdown" => {
            let space = req_str(&params, "space")?;
            let parent = opt_str(&params, "parent");
            let title = req_str(&params, "title")?;
            let markdown = req_str(&params, "markdown")?;
            guard(
                RiskLevel::ExternalWrite(Service::Confluence),
                &format!("space:{space}"),
                &format!("新建页面《{title}》"),
            )?;
            let (raw_storage, _) = seevon_document::convert::markdown_to_storage(&markdown);
            let (storage, _) = seevon_document::strip_ws_asset_placeholders(&raw_storage);
            let id = ctx
                .confluence()?
                .create_in(&space, parent.as_deref(), title.trim(), &storage)
                .await?;
            wiki_ops::wake_wiki_index(ctx);
            out(json!({ "id": id, "url": ctx.confluence()?.page_url(&id) }))
        }
        "wiki_agent_prepare_edit" => {
            guard(RiskLevel::ReadOnly, "wiki", "")?;
            let page = req_str(&params, "page")?;
            out(wiki_ops::wiki_agent_prepare_edit(ctx, &page).await?)
        }
        "wiki_agent_preview_edit" => {
            guard(RiskLevel::ReadOnly, "wiki", "")?;
            let edit_token = req_str(&params, "editToken")?;
            let markdown = opt_str(&params, "markdown")
                .or_else(|| opt_str(&params, "editableXhtml"))
                .ok_or_else(|| Error::Other("缺少必填字符串参数：markdown".into()))?;
            out(wiki_ops::agent_preview_edit(ctx, &edit_token, &markdown).await?)
        }
        "wiki_agent_commit_edit" => {
            let dry_run = is_commit_dry_run(&params);
            let edit_token = req_str(&params, "editToken")?;
            let title = opt_str(&params, "title");
            let editable_xhtml = req_str(&params, "editableXhtml")?;
            let minor_edit = opt_bool(&params, "minorEdit", false);
            let message = opt_str(&params, "message").unwrap_or_default();
            if dry_run {
                guard(RiskLevel::ReadOnly, "wiki", "")?;
            } else {
                guard(
                    RiskLevel::ExternalWrite(Service::Confluence),
                    &format!("token:{edit_token}"),
                    "Agent 无损提交 Wiki 页面修改",
                )?;
            }
            out(wiki_ops::wiki_agent_commit_edit(
                ctx,
                &edit_token,
                title.as_deref(),
                &editable_xhtml,
                minor_edit,
                &message,
                dry_run,
            )
            .await?)
        }
        "wiki_index_status" => {
            guard(RiskLevel::ReadOnly, "wiki-index", "")?;
            out(wiki_ops::wiki_index_status(ctx).await?)
        }
        "wiki_index_sync" => {
            guard(
                RiskLevel::WorkspaceWrite,
                "wiki-index",
                "同步本机 Wiki 索引",
            )?;
            let wait = opt_bool(&params, "wait", true);
            if wait {
                let changed = wiki_ops::sync_wiki_index_once(ctx).await?;
                out(
                    json!({ "changed": changed, "status": wiki_ops::wiki_index_status(ctx).await? }),
                )
            } else {
                wiki_ops::wake_wiki_index(ctx);
                out(json!({ "scheduled": true }))
            }
        }
        "wiki_index_rebuild" => {
            guard(
                RiskLevel::WorkspaceWrite,
                "wiki-index",
                "重建本机 Wiki 索引",
            )?;
            out(wiki_ops::wiki_index_rebuild(ctx).await?)
        }
        "wiki_tools_settings" => {
            guard(RiskLevel::ReadOnly, "wiki-tools", "")?;
            out(ctx.config().wiki_tools)
        }
        "wiki_save_tools_settings" => {
            let settings: WikiToolsConfig = parse_field(&params, "settings")?;
            guard(
                RiskLevel::PrivilegedAdmin,
                "wiki-tools",
                "修改 Wiki 增强配置",
            )?;
            out(wiki_ops::save_wiki_tools_settings(ctx, settings).await?)
        }

        // ==================== GitLab 代码与合并请求 ====================
        "gl_me" => {
            guard(RiskLevel::ReadOnly, "gitlab", "")?;
            out(ctx.gitlab()?.current_user().await?)
        }
        "gl_read" => {
            guard(RiskLevel::ReadOnly, "gitlab", "")?;
            let action = req_str(&params, "action")?;
            let operation = gitlab_ops::find_operation(&action, false)?;
            ctx.gitlab()?
                .management(operation, &params["arguments"])
                .await
        }
        "gl_write" => {
            let action = req_str(&params, "action")?;
            let operation = gitlab_ops::find_operation(&action, true)?;
            let args = &params["arguments"];
            enforce_and_audit(
                ctx,
                caller,
                &format!("gl_{action}"),
                &operation.resource(args),
                RiskLevel::ExternalWrite(Service::Gitlab),
                operation.description,
            )?;
            ctx.gitlab()?.management(operation, args).await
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
            out(ctx
                .gitlab()?
                .commits(project, &git_ref, path.as_deref(), page)
                .await?)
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
        "gl_pipelines" => {
            guard(RiskLevel::ReadOnly, "gitlab", "")?;
            let project_id = opt_u64(&params, "projectId")
                .or_else(|| opt_u64(&params, "project"))
                .ok_or_else(|| Error::Other("缺少必填整数参数：projectId".into()))?;
            let ref_name = opt_str(&params, "refName");
            let per_page = opt_u64(&params, "perPage").unwrap_or(20) as u32;
            out(ctx
                .gitlab()?
                .pipelines(project_id, ref_name.as_deref(), per_page)
                .await?)
        }
        "gl_pipeline_jobs" => {
            guard(RiskLevel::ReadOnly, "gitlab", "")?;
            let project_id = opt_u64(&params, "projectId")
                .or_else(|| opt_u64(&params, "project"))
                .ok_or_else(|| Error::Other("缺少必填整数参数：projectId".into()))?;
            let pipeline_id = req_u64(&params, "pipelineId")?;
            out(ctx.gitlab()?.pipeline_jobs(project_id, pipeline_id).await?)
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
            out(ctx
                .gitlab()?
                .project_merge_requests(&project, &query)
                .await?)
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
            guard(
                RiskLevel::ExternalWrite(Service::Gitlab),
                &format!("{project}!{iid}"),
                "发表 MR 审查评论",
            )?;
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
            guard(
                RiskLevel::ExternalWrite(Service::Gitlab),
                &format!("{project}!{iid}"),
                &format!("回复讨论 {discussion}"),
            )?;
            out(ctx
                .gitlab()?
                .mr_reply(&project, iid, &discussion, &body)
                .await?)
        }
        "gl_mr_edit_note" => {
            let project = req_str(&params, "project")?;
            let iid = req_u64(&params, "iid")?;
            let note = req_u64(&params, "note")?;
            let body = req_str(&params, "body")?;
            guard(
                RiskLevel::ExternalWrite(Service::Gitlab),
                &format!("{project}!{iid}"),
                &format!("编辑评论 {note}"),
            )?;
            out(ctx
                .gitlab()?
                .mr_edit_note(&project, iid, note, &body)
                .await?)
        }
        "gl_mr_delete_note" => {
            let project = req_str(&params, "project")?;
            let iid = req_u64(&params, "iid")?;
            let note = req_u64(&params, "note")?;
            guard(
                RiskLevel::ExternalWrite(Service::Gitlab),
                &format!("{project}!{iid}"),
                &format!("删除评论 {note}"),
            )?;
            ctx.gitlab()?.mr_delete_note(&project, iid, note).await?;
            out(Value::Null)
        }
        "gl_mr_resolve" => {
            let project = req_str(&params, "project")?;
            let iid = req_u64(&params, "iid")?;
            let discussion = req_str(&params, "discussion")?;
            let resolved = opt_bool(&params, "resolved", true);
            guard(
                RiskLevel::ExternalWrite(Service::Gitlab),
                &format!("{project}!{iid}"),
                &format!("解决讨论 {discussion}={resolved}"),
            )?;
            out(ctx
                .gitlab()?
                .mr_resolve(&project, iid, &discussion, resolved)
                .await?)
        }
        "gl_mr_approve" => {
            let project = req_str(&params, "project")?;
            let iid = req_u64(&params, "iid")?;
            let approve = opt_bool(&params, "approve", true);
            guard(
                RiskLevel::ExternalWrite(Service::Gitlab),
                &format!("{project}!{iid}"),
                &format!("Approve MR={approve}"),
            )?;
            out(ctx.gitlab()?.mr_approve(&project, iid, approve).await?)
        }
        "gl_mr_create" => {
            let project = req_str(&params, "project")?;
            let mr: NewMergeRequest = parse_field(&params, "mr")?;
            guard(
                RiskLevel::ExternalWrite(Service::Gitlab),
                &project,
                &format!("创建 MR {} -> {}", mr.source_branch, mr.target_branch),
            )?;
            out(ctx.gitlab()?.mr_create(&project, &mr).await?)
        }
        "gl_mr_update" => {
            let project = req_str(&params, "project")?;
            let iid = req_u64(&params, "iid")?;
            let update: MrUpdate = parse_field(&params, "update")?;
            guard(
                RiskLevel::ExternalWrite(Service::Gitlab),
                &format!("{project}!{iid}"),
                "更新 MR 元数据",
            )?;
            out(ctx.gitlab()?.mr_update(&project, iid, &update).await?)
        }
        "gl_mr_merge" => {
            let project = req_str(&params, "project")?;
            let iid = req_u64(&params, "iid")?;
            let options: MergeOptions = parse_field(&params, "options")?;
            // PRD D-10：合并 MR 属于 L3 特权动作，MCP 一律拦截，仅限桌面端或 CLI 人工确认触发
            guard(
                RiskLevel::PrivilegedAdmin,
                &format!("{project}!{iid}"),
                "合并 Merge Request",
            )?;
            out(ctx.gitlab()?.mr_merge(&project, iid, &options).await?)
        }

        // ==================== 问题 ↔ 代码双向关联 ====================
        "issue_code_refs" => {
            guard(RiskLevel::ReadOnly, "coderef", "")?;
            let key = req_str(&params, "key")?;
            let texts: Vec<code_refs::IssueText> =
                match params.get("texts").filter(|v| !v.is_null()) {
                    Some(v) => serde_json::from_value(v.clone())?,
                    None => {
                        let jira = ctx.jira()?;
                        let issue = jira_ops::load_issue(ctx, &jira, &key).await?;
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

        // ==================== 智能空间（Task / Workbench / Steer / Checkpoint / Validator / Deliverable / Daemon） ====================
        "task_list" => {
            guard(RiskLevel::ReadOnly, "tasks", "")?;
            out(ctx.run_ws(|ws| ws.list_tasks()).await?)
        }
        "task_get" => {
            guard(RiskLevel::ReadOnly, "tasks", "")?;
            let id = req_str(&params, "id")?;
            out(ctx.run_ws(move |ws| ws.get_task(&id)).await?)
        }
        "task_source_references" => {
            guard_privileged_read("tasks", "核对回答引用")?;
            let id = req_str(&params, "id")?;
            out(ctx.intelligence().source_references(&id).await?)
        }
        "task_workbench" => {
            guard(RiskLevel::ReadOnly, "tasks", "")?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "task_events" => {
            guard(RiskLevel::ReadOnly, "tasks", "")?;
            let task_id = opt_str(&params, "taskId");
            let after_seq = opt_u64(&params, "afterSeq").unwrap_or(0);
            let limit = opt_u64(&params, "limit").unwrap_or(500) as usize;
            out(ctx
                .run_ws(move |ws| ws.list_task_events(task_id.as_deref(), after_seq, limit))
                .await?)
        }
        "task_diff" => {
            guard(RiskLevel::ReadOnly, "tasks", "")?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "task_create" => {
            let input: CreateTaskInput = parse_field(&params, "input")?;
            guard(RiskLevel::WorkspaceWrite, "task:new", &input.spec.objective)?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "task_update_draft" => {
            let id = req_str(&params, "id")?;
            guard(
                RiskLevel::WorkspaceWrite,
                &format!("task:{id}"),
                "更新自主任务草稿",
            )?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "task_submit" => {
            let id = req_str(&params, "id")?;
            guard(
                RiskLevel::WorkspaceWrite,
                &format!("task:{id}"),
                "提交自主任务开始编排",
            )?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "task_archive_answer" => {
            let id = req_str(&params, "id")?;
            guard(
                RiskLevel::WorkspaceWrite,
                &format!("task:{id}"),
                "保存自主任务回答",
            )?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "task_recover_delivery" => {
            let id = req_str(&params, "id")?;
            guard(
                RiskLevel::WorkspaceWrite,
                &format!("task:{id}"),
                "恢复中断的任务交付",
            )?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "task_transition_status" => {
            let id = req_str(&params, "id")?;
            let status: TaskStatus = parse_field(&params, "status")?;
            guard(
                RiskLevel::WorkspaceWrite,
                &format!("task:{id}"),
                &format!("任务状态 -> {}", status.as_str()),
            )?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "task_steer" => {
            let id = req_str(&params, "id")?;
            guard(
                RiskLevel::WorkspaceWrite,
                &format!("task:{id}"),
                "向任务注入实时引导指令或代码行批注",
            )?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "task_queue_input" => {
            let id = req_str(&params, "id")?;
            guard(
                RiskLevel::WorkspaceWrite,
                &format!("task:{id}"),
                "追加持久化排队追问",
            )?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "task_queue_update" => {
            let id = req_str(&params, "id")?;
            guard(
                RiskLevel::WorkspaceWrite,
                &format!("task:{id}"),
                "编辑排队追问",
            )?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "task_queue_remove" => {
            let id = req_str(&params, "id")?;
            guard(
                RiskLevel::WorkspaceWrite,
                &format!("task:{id}"),
                "移除排队追问",
            )?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "task_interrupt" => {
            let id = req_str(&params, "id")?;
            guard(
                RiskLevel::WorkspaceWrite,
                &format!("task:{id}"),
                "中断当前执行轮次",
            )?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "task_revert_checkpoint" => {
            let id = req_str(&params, "id")?;
            let turn_seq = req_u64(&params, "turnSeq")? as u32;
            guard(
                RiskLevel::WorkspaceWrite,
                &format!("task:{id}"),
                &format!("回退工作区至 Turn #{turn_seq}"),
            )?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "task_switch_modes" => {
            let id = req_str(&params, "id")?;
            guard(
                RiskLevel::WorkspaceWrite,
                &format!("task:{id}"),
                "切换任务交互与权限模式",
            )?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "task_switch_profile" => {
            let id = req_str(&params, "id")?;
            let profile_id = req_str(&params, "profileId")?;
            guard(
                RiskLevel::WorkspaceWrite,
                &format!("task:{id}"),
                &format!("热切换任务 Profile -> {profile_id}"),
            )?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "task_coordinate" => {
            let id = req_str(&params, "id")?;
            let op = req_str(&params["input"], "action")?;
            if matches!(caller.channel, crate::policy::Channel::Mcp)
                && (matches!(
                    op.as_str(),
                    "release" | "resolve" | "selectCandidate" | "editPlan"
                ) || params["input"].get("allowedPaths").is_some()
                    || params["input"].get("criteria").is_some()
                    || params["input"]["approved"].is_boolean())
            {
                return Err(Error::PolicyDenied(
                    "更改范围、编辑计划、选定方案、确认权限、关闭意见或回收须由用户操作".into(),
                ));
            }
            let risk = match op.as_str() {
                "resources" | "patch" => RiskLevel::ReadOnly,
                "release" => RiskLevel::PrivilegedAdmin,
                _ => RiskLevel::WorkspaceWrite,
            };
            guard(risk, &format!("task:{id}"), &format!("节点操作 {op}"))?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "task_workspace_preview" => {
            if caller.channel == crate::policy::Channel::Mcp {
                return Err(Error::PolicyDenied("MCP 不允许浏览本机工作区目录".into()));
            }
            guard(RiskLevel::ReadOnly, "task_workspace", "检查工作区")?;
            let path = req_str(&params, "path")?;
            out(
                seevon_execution::workspace_preview::preview_workspace(std::path::Path::new(&path))
                    .await?,
            )
        }
        "task_group_list" => {
            guard(RiskLevel::ReadOnly, "task_group", "查询多仓库任务组列表")?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "task_group_create" => {
            guard(RiskLevel::WorkspaceWrite, "task_group", "创建多仓库任务组")?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "task_group_retry_failed" => {
            let gid = req_str(&params, "groupId")?;
            guard(
                RiskLevel::WorkspaceWrite,
                &format!("task_group:{gid}"),
                "重试任务组内失败仓库",
            )?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "task_provide_input" => {
            let id = req_str(&params, "id")?;
            guard(
                RiskLevel::WorkspaceWrite,
                &format!("task:{id}"),
                "提交任务澄清问题回答",
            )?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "task_decide_approval" => {
            if matches!(caller.channel, crate::policy::Channel::Mcp) {
                return Err(Error::PolicyDenied(
                    "审批须由用户在工作台或受信 CLI 中确认".into(),
                ));
            }
            let id = req_str(&params, "id")?;
            let approval_id = req_str(&params, "approvalId")?;
            let approved = params
                .get("approved")
                .and_then(Value::as_bool)
                .ok_or_else(|| Error::Other("缺少布尔参数 approved".into()))?;
            guard(
                RiskLevel::WorkspaceWrite,
                &format!("task:{id}"),
                &format!("审批决策 {approval_id}={approved}"),
            )?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "task_pause" => {
            let id = req_str(&params, "id")?;
            guard(
                RiskLevel::WorkspaceWrite,
                &format!("task:{id}"),
                "暂停自主任务",
            )?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "task_resume" => {
            let id = req_str(&params, "id")?;
            guard(
                RiskLevel::WorkspaceWrite,
                &format!("task:{id}"),
                "恢复自主任务",
            )?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "task_retry" => {
            let id = req_str(&params, "id")?;
            guard(
                RiskLevel::WorkspaceWrite,
                &format!("task:{id}"),
                "重试自主任务",
            )?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "task_cancel" => {
            let id = req_str(&params, "id")?;
            guard(
                RiskLevel::WorkspaceWrite,
                &format!("task:{id}"),
                "取消自主任务",
            )?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "task_delete" => {
            let id = req_str(&params, "id")?;
            guard(
                RiskLevel::WorkspaceWrite,
                &format!("task:{id}"),
                "删除自主任务与隔离工作区",
            )?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "task_run_validation" => {
            let id = req_str(&params, "id")?;
            guard(
                RiskLevel::WorkspaceWrite,
                &format!("task:{id}"),
                "执行 D-10 非 Agent 独立验收",
            )?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "task_land_deliverables" => {
            if matches!(caller.channel, crate::policy::Channel::Mcp) {
                return Err(Error::PolicyDenied("请由用户确认交付".into()));
            }
            let id = req_str(&params, "id")?;
            guard(
                RiskLevel::WorkspaceWrite,
                &format!("task:{id}"),
                "幂等落地已验证交付产物",
            )?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "task_apply_patch" => {
            let id = req_str(&params, "id")?;
            guard(
                RiskLevel::WorkspaceWrite,
                &format!("task:{id}"),
                "应用已验证代码补丁至本地仓库",
            )?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "task_open_terminal" => {
            let id = req_str(&params, "id")?;
            guard(
                RiskLevel::PrivilegedAdmin,
                &format!("task:{id}"),
                "在终端中打开隔离工作区人工接管",
            )?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "workflow_templates" => {
            guard(RiskLevel::ReadOnly, "workflows", "")?;
            out(builtin_workflow_templates())
        }
        "agent_providers_discover" => {
            guard(RiskLevel::ReadOnly, "profiles", "")?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "agent_profiles" => {
            guard(RiskLevel::ReadOnly, "profiles", "")?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "agent_profile_probe" => {
            guard(RiskLevel::ReadOnly, "profiles", "")?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "agent_provider_models" => {
            if caller.channel == crate::policy::Channel::Mcp {
                return Err(Error::PolicyDenied(
                    "MCP 不允许直接探测本机 Agent 模型目录".into(),
                ));
            }
            guard(RiskLevel::ReadOnly, "profiles", "")?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "agent_profile_save" => {
            let input: SaveAgentProfileInput = parse_field(&params, "input")?;
            guard(
                RiskLevel::PrivilegedAdmin,
                "profiles",
                &format!("保存 Agent Profile {}", input.name),
            )?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "agent_profile_delete" => {
            let id = req_str(&params, "id")?;
            guard(
                RiskLevel::PrivilegedAdmin,
                &format!("profile:{id}"),
                "删除 Agent Profile",
            )?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "task_approvals" => {
            guard(RiskLevel::ReadOnly, "approvals", "")?;
            let task_id = opt_str(&params, "taskId");
            out(ctx
                .run_ws(move |ws| ws.list_approvals(task_id.as_deref()))
                .await?)
        }
        "artifact_list" => {
            guard(RiskLevel::ReadOnly, "artifacts", "")?;
            let task_id = opt_str(&params, "taskId");
            out(ctx
                .run_ws(move |ws| ws.list_artifacts(task_id.as_deref()))
                .await?)
        }
        "artifact_get" => {
            guard(RiskLevel::ReadOnly, "artifacts", "")?;
            let id = req_str(&params, "id")?;
            out(ctx.run_ws(move |ws| ws.get_artifact(&id)).await?)
        }
        "intelligence_get_settings" => {
            guard(RiskLevel::ReadOnly, "settings", "")?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "intelligence_save_settings" => {
            guard(
                RiskLevel::PrivilegedAdmin,
                "settings:intelligence",
                "更新智能工作空间与守护进程设置",
            )?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "daemon_status" => {
            guard(RiskLevel::ReadOnly, "daemon", "")?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "daemon_active_count" => {
            guard(RiskLevel::ReadOnly, "daemon", "")?;
            out(json!({ "activeTasks": ctx.intelligence().active_session_count().await }))
        }
        "daemon_start" => {
            guard(RiskLevel::PrivilegedAdmin, "daemon", "启动后台守护进程")?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "daemon_stop" => {
            guard(RiskLevel::PrivilegedAdmin, "daemon", "停止后台守护进程")?;
            dispatch_intelligence_exec(ctx, caller, method, params).await
        }
        "daemon_shutdown_internal" => {
            guard(RiskLevel::PrivilegedAdmin, "daemon", "内部关闭守护进程循环")?;
            ctx.intelligence().trigger_daemon_shutdown();
            out(json!({ "stopping": true }))
        }
        "object_links_for" => {
            guard(RiskLevel::ReadOnly, "links", "")?;
            let object_type = req_str(&params, "objectType")?;
            let object_id = req_str(&params, "objectId")?;
            let mut links = ctx
                .run_ws(move |ws| ws.object_links_for(&object_type, &object_id))
                .await?;
            if !ctx.is_intelligence_enabled() {
                links.retain(|l| {
                    !l.source_type.eq_ignore_ascii_case("task")
                        && !l.source_type.eq_ignore_ascii_case("artifact")
                        && !l.target_type.eq_ignore_ascii_case("task")
                        && !l.target_type.eq_ignore_ascii_case("artifact")
                });
            }
            out(links)
        }

        // ==================== 本地文件直接预览辅助 ====================
        "preview_local_file" => {
            if caller.channel == crate::policy::Channel::Mcp {
                return Err(Error::PolicyDenied(
                    "MCP 默认仅允许通过 asset_id 预览工作区已授权资产，禁止直接读取本机文件路径"
                        .into(),
                ));
            }
            guard(RiskLevel::ReadOnly, "preview", "")?;
            let path = req_str(&params, "path")?;
            let max_bytes =
                opt_u64(&params, "maxBytes").unwrap_or(jira_ops::MAX_PREVIEW_INPUT_BYTES);
            let p = std::path::PathBuf::from(&path);
            let filename = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.clone());
            let mime = mime_guess::from_path(&p)
                .first_or_octet_stream()
                .to_string();
            let bytes = read_local_file_bounded(&p, max_bytes).await?;
            let res = tokio::task::spawn_blocking(move || {
                seevon_preview::preview(&filename, &mime, &bytes)
            })
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
            out(res)
        }

        other => Err(Error::Other(format!("未知的应用层方法：{other}"))),
    }
}

fn dispatch_intelligence_exec<'a>(
    ctx: &'a Arc<AppContext>,
    caller: &'a CallerInfo,
    method: &'a str,
    params: Value,
) -> Pin<Box<dyn Future<Output = Result<Value>> + Send + 'a>> {
    match method {
        "task_workbench" => Box::pin(async move {
            let id = req_str(&params, "id")?;
            if let Some(res) = crate::intelligence::try_forward_to_external_daemon(
                ctx,
                caller,
                "task_workbench",
                &params,
            )
            .await
            {
                return res;
            }
            out(ctx.intelligence().workbench_view(&id).await?)
        }),
        "task_diff" => Box::pin(async move {
            let id = req_str(&params, "id")?;
            let scope: DiffScopeKind = match params.get("scope").filter(|v| !v.is_null()) {
                Some(v) => serde_json::from_value(v.clone())?,
                None => DiffScopeKind::Branch,
            };
            let turn_seq = opt_u64(&params, "turnSeq").map(|v| v as u32);
            out(ctx.intelligence().task_diff(&id, scope, turn_seq).await?)
        }),
        "task_create" => Box::pin(async move {
            let input: CreateTaskInput = parse_field(&params, "input")?;
            if let Some(res) = crate::intelligence::try_forward_to_external_daemon(
                ctx,
                caller,
                "task_create",
                &params,
            )
            .await
            {
                return res;
            }
            out(ctx.intelligence().create_task(input).await?)
        }),
        "task_update_draft" => Box::pin(async move {
            let id = req_str(&params, "id")?;
            let input: CreateTaskInput = parse_field(&params, "input")?;
            let expected_revision = req_u64(&params, "expectedRevision")? as u32;
            if let Some(res) = crate::intelligence::try_forward_to_external_daemon(
                ctx,
                caller,
                "task_update_draft",
                &params,
            )
            .await
            {
                return res;
            }
            out(ctx
                .intelligence()
                .update_draft(&id, input, expected_revision)
                .await?)
        }),
        "task_submit" => Box::pin(async move {
            let id = req_str(&params, "id")?;
            let expected_revision = opt_u64(&params, "expectedRevision").map(|v| v as u32);
            if let Some(res) = crate::intelligence::try_forward_to_external_daemon(
                ctx,
                caller,
                "task_submit",
                &params,
            )
            .await
            {
                return res;
            }
            out(ctx
                .intelligence()
                .submit_task(&id, expected_revision)
                .await?)
        }),
        "task_archive_answer" => Box::pin(async move {
            let id = req_str(&params, "id")?;
            let kind = opt_str(&params, "kind").unwrap_or_else(|| "page".into());
            let title = opt_str(&params, "title").unwrap_or_default();
            let content = req_str(&params, "content")?;
            out(ctx
                .intelligence()
                .archive_answer(&id, kind, title, content)
                .await?)
        }),
        "task_transition_status" => Box::pin(async move {
            let id = req_str(&params, "id")?;
            let status: TaskStatus = parse_field(&params, "status")?;
            let expected_revision = opt_u64(&params, "expectedRevision").map(|v| v as u32);
            if let Some(res) = crate::intelligence::try_forward_to_external_daemon(
                ctx,
                caller,
                "task_transition_status",
                &params,
            )
            .await
            {
                return res;
            }
            out(ctx
                .intelligence()
                .transition_task_status(&id, status, expected_revision)
                .await?)
        }),
        "task_steer" => Box::pin(async move {
            let id = req_str(&params, "id")?;
            let message = opt_str(&params, "message").unwrap_or_default();
            let line_annotations: Vec<LineAnnotation> =
                match params.get("lineAnnotations").filter(|v| !v.is_null()) {
                    Some(v) => serde_json::from_value(v.clone())?,
                    None => Vec::new(),
                };
            if let Some(res) = crate::intelligence::try_forward_to_external_daemon(
                ctx,
                caller,
                "task_steer",
                &params,
            )
            .await
            {
                return res;
            }
            out(ctx
                .intelligence()
                .steer_task(&id, message, line_annotations)
                .await?)
        }),
        "task_queue_input" => Box::pin(async move {
            let id = req_str(&params, "id")?;
            let message = opt_str(&params, "message").unwrap_or_default();
            let line_annotations: Vec<LineAnnotation> =
                match params.get("lineAnnotations").filter(|v| !v.is_null()) {
                    Some(v) => serde_json::from_value(v.clone())?,
                    None => Vec::new(),
                };
            if let Some(res) = crate::intelligence::try_forward_to_external_daemon(
                ctx,
                caller,
                "task_queue_input",
                &params,
            )
            .await
            {
                return res;
            }
            out(ctx
                .intelligence()
                .queue_followup(&id, message, line_annotations)
                .await?)
        }),
        "task_queue_update" => Box::pin(async move {
            let id = req_str(&params, "id")?;
            let followup_id = req_str(&params, "followupId")?;
            let message = req_str(&params, "message")?;
            let line_annotations: Vec<LineAnnotation> =
                match params.get("lineAnnotations").filter(|v| !v.is_null()) {
                    Some(v) => serde_json::from_value(v.clone())?,
                    None => Vec::new(),
                };
            if let Some(res) = crate::intelligence::try_forward_to_external_daemon(
                ctx,
                caller,
                "task_queue_update",
                &params,
            )
            .await
            {
                return res;
            }
            out(ctx
                .intelligence()
                .update_queued_followup(&id, followup_id, message, line_annotations)
                .await?)
        }),
        "task_queue_remove" => Box::pin(async move {
            let id = req_str(&params, "id")?;
            let followup_id = req_str(&params, "followupId")?;
            if let Some(res) = crate::intelligence::try_forward_to_external_daemon(
                ctx,
                caller,
                "task_queue_remove",
                &params,
            )
            .await
            {
                return res;
            }
            out(ctx
                .intelligence()
                .remove_queued_followup(&id, followup_id)
                .await?)
        }),
        "task_interrupt" => Box::pin(async move {
            let id = req_str(&params, "id")?;
            let reason = opt_str(&params, "reason");
            if let Some(res) = crate::intelligence::try_forward_to_external_daemon(
                ctx,
                caller,
                "task_interrupt",
                &params,
            )
            .await
            {
                return res;
            }
            out(ctx.intelligence().interrupt_task(&id, reason).await?)
        }),
        "task_revert_checkpoint" => Box::pin(async move {
            let id = req_str(&params, "id")?;
            let turn_seq = req_u64(&params, "turnSeq")? as u32;
            let expected_revision = opt_u64(&params, "expectedRevision").map(|v| v as u32);
            if let Some(res) = crate::intelligence::try_forward_to_external_daemon(
                ctx,
                caller,
                "task_revert_checkpoint",
                &params,
            )
            .await
            {
                return res;
            }
            out(ctx
                .intelligence()
                .revert_checkpoint(&id, turn_seq, expected_revision)
                .await?)
        }),
        "task_switch_modes" => Box::pin(async move {
            let id = req_str(&params, "id")?;
            let interaction_mode: InteractionMode = parse_field(&params, "interactionMode")?;
            let permission_mode: PermissionMode = parse_field(&params, "permissionMode")?;
            let expected_revision = opt_u64(&params, "expectedRevision").map(|v| v as u32);
            if let Some(res) = crate::intelligence::try_forward_to_external_daemon(
                ctx,
                caller,
                "task_switch_modes",
                &params,
            )
            .await
            {
                return res;
            }
            out(ctx
                .intelligence()
                .switch_modes(&id, interaction_mode, permission_mode, expected_revision)
                .await?)
        }),
        "task_switch_profile" => Box::pin(async move {
            let id = req_str(&params, "id")?;
            let profile_id = req_str(&params, "profileId")?;
            let expected_revision = opt_u64(&params, "expectedRevision").map(|v| v as u32);
            if let Some(res) = crate::intelligence::try_forward_to_external_daemon(
                ctx,
                caller,
                "task_switch_profile",
                &params,
            )
            .await
            {
                return res;
            }
            out(ctx
                .intelligence()
                .switch_profile(&id, profile_id, expected_revision)
                .await?)
        }),
        "task_coordinate" => Box::pin(async move {
            let id = req_str(&params, "id")?;
            let input = parse_field(&params, "input")?;
            if let Some(res) = crate::intelligence::try_forward_to_external_daemon(
                ctx,
                caller,
                "task_coordinate",
                &params,
            )
            .await
            {
                return res;
            }
            ctx.intelligence().coordinate(&id, input).await
        }),
        "task_group_list" => {
            Box::pin(async move { out(ctx.intelligence().list_task_groups().await?) })
        }
        "task_group_create" => Box::pin(async move {
            let input = parse_field(&params, "input")?;
            if let Some(res) = crate::intelligence::try_forward_to_external_daemon(
                ctx,
                caller,
                "task_group_create",
                &params,
            )
            .await
            {
                return res;
            }
            out(ctx.intelligence().create_task_group(input).await?)
        }),
        "task_group_retry_failed" => Box::pin(async move {
            let gid = req_str(&params, "groupId")?;
            if let Some(res) = crate::intelligence::try_forward_to_external_daemon(
                ctx,
                caller,
                "task_group_retry_failed",
                &params,
            )
            .await
            {
                return res;
            }
            out(ctx.intelligence().retry_failed_group_tasks(&gid).await?)
        }),
        "task_provide_input" => Box::pin(async move {
            let id = req_str(&params, "id")?;
            let answers: std::collections::HashMap<String, String> =
                parse_field(&params, "answers")?;
            let expected_revision = opt_u64(&params, "expectedRevision").map(|v| v as u32);
            if let Some(res) = crate::intelligence::try_forward_to_external_daemon(
                ctx,
                caller,
                "task_provide_input",
                &params,
            )
            .await
            {
                return res;
            }
            out(ctx
                .intelligence()
                .provide_input(&id, answers, expected_revision)
                .await?)
        }),
        "task_decide_approval" => Box::pin(async move {
            let id = req_str(&params, "id")?;
            let approval_id = req_str(&params, "approvalId")?;
            let subject_version = opt_u64(&params, "subjectVersion").map(|v| v as u32);
            let approved = params
                .get("approved")
                .and_then(Value::as_bool)
                .ok_or_else(|| Error::Other("缺少布尔参数 approved".into()))?;
            let note = opt_str(&params, "note");
            let expected_revision = opt_u64(&params, "expectedRevision").map(|v| v as u32);
            let allow_for_session = params
                .get("allowForSession")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if let Some(res) = crate::intelligence::try_forward_to_external_daemon(
                ctx,
                caller,
                "task_decide_approval",
                &params,
            )
            .await
            {
                return res;
            }
            out(ctx
                .intelligence()
                .decide_approval_with_options(
                    caller,
                    &id,
                    approval_id,
                    subject_version,
                    approved,
                    note,
                    expected_revision,
                    allow_for_session,
                )
                .await?)
        }),
        "task_pause" => Box::pin(async move {
            let id = req_str(&params, "id")?;
            let expected_revision = opt_u64(&params, "expectedRevision").map(|v| v as u32);
            if let Some(res) = crate::intelligence::try_forward_to_external_daemon(
                ctx,
                caller,
                "task_pause",
                &params,
            )
            .await
            {
                return res;
            }
            out(ctx
                .intelligence()
                .pause_task(&id, expected_revision)
                .await?)
        }),
        "task_resume" => Box::pin(async move {
            let id = req_str(&params, "id")?;
            let expected_revision = opt_u64(&params, "expectedRevision").map(|v| v as u32);
            if let Some(res) = crate::intelligence::try_forward_to_external_daemon(
                ctx,
                caller,
                "task_resume",
                &params,
            )
            .await
            {
                return res;
            }
            out(ctx
                .intelligence()
                .resume_task(&id, expected_revision)
                .await?)
        }),
        "task_retry" => Box::pin(async move {
            let id = req_str(&params, "id")?;
            let expected_revision = opt_u64(&params, "expectedRevision").map(|v| v as u32);
            if let Some(res) = crate::intelligence::try_forward_to_external_daemon(
                ctx,
                caller,
                "task_retry",
                &params,
            )
            .await
            {
                return res;
            }
            out(ctx
                .intelligence()
                .retry_task(&id, expected_revision)
                .await?)
        }),
        "task_cancel" => Box::pin(async move {
            let id = req_str(&params, "id")?;
            let expected_revision = opt_u64(&params, "expectedRevision").map(|v| v as u32);
            if let Some(res) = crate::intelligence::try_forward_to_external_daemon(
                ctx,
                caller,
                "task_cancel",
                &params,
            )
            .await
            {
                return res;
            }
            out(ctx
                .intelligence()
                .cancel_task(&id, expected_revision)
                .await?)
        }),
        "task_delete" => Box::pin(async move {
            let id = req_str(&params, "id")?;
            if let Some(res) = crate::intelligence::try_forward_to_external_daemon(
                ctx,
                caller,
                "task_delete",
                &params,
            )
            .await
            {
                return res;
            }
            ctx.intelligence().delete_task(&id).await?;
            out(Value::Null)
        }),
        "task_recover_delivery" => Box::pin(async move {
            let id = req_str(&params, "id")?;
            out(ctx.intelligence().recover_delivery(&id).await?)
        }),
        "task_run_validation" => Box::pin(async move {
            let id = req_str(&params, "id")?;
            if let Some(res) = crate::intelligence::try_forward_to_external_daemon(
                ctx,
                caller,
                "task_run_validation",
                &params,
            )
            .await
            {
                return res;
            }
            out(ctx.intelligence().run_validation(&id).await?)
        }),
        "task_land_deliverables" => Box::pin(async move {
            let id = req_str(&params, "id")?;
            let input: crate::intelligence::LandDeliverablesInput =
                match params.get("input").filter(|v| !v.is_null()) {
                    Some(v) => serde_json::from_value(v.clone())?,
                    None => Default::default(),
                };
            out(Box::pin(
                ctx.intelligence()
                    .land_task_deliverables(caller, &id, input),
            )
            .await?)
        }),
        "task_apply_patch" => Box::pin(async move {
            let id = req_str(&params, "id")?;
            let target_repo = opt_str(&params, "targetRepoPath");
            let applied = ctx
                .intelligence()
                .apply_task_patch(&id, target_repo.as_deref())
                .await?;
            out(json!({ "appliedTarget": applied }))
        }),
        "task_open_terminal" => Box::pin(async move {
            let id = req_str(&params, "id")?;
            let path = ctx.intelligence().open_task_terminal(&id).await?;
            out(json!({ "workspacePath": path }))
        }),
        "agent_providers_discover" => {
            Box::pin(async move { out(ctx.intelligence().discover_providers().await?) })
        }
        "agent_profiles" => Box::pin(async move { out(ctx.intelligence().list_profiles().await?) }),
        "agent_profile_probe" => Box::pin(async move {
            let id = req_str(&params, "id")?;
            out(ctx.intelligence().probe_profile(&id).await?)
        }),
        "agent_provider_models" => Box::pin(async move {
            let input: crate::intelligence::ProviderModelsInput =
                if let Some(v) = params.get("input") {
                    serde_json::from_value(v.clone())?
                } else {
                    serde_json::from_value(params)?
                };
            out(ctx.intelligence().list_provider_models(input).await?)
        }),
        "agent_profile_save" => Box::pin(async move {
            let input: SaveAgentProfileInput = parse_field(&params, "input")?;
            out(ctx.intelligence().save_profile(input).await?)
        }),
        "agent_profile_delete" => Box::pin(async move {
            let id = req_str(&params, "id")?;
            ctx.intelligence().delete_profile(&id).await?;
            out(Value::Null)
        }),
        "intelligence_get_settings" => {
            Box::pin(async move { out(ctx.intelligence().get_settings().await?) })
        }
        "intelligence_save_settings" => Box::pin(async move {
            let config: IntelligenceConfig = parse_field(&params, "config")?;
            out(ctx.intelligence().save_settings(config).await?)
        }),
        "daemon_status" => {
            Box::pin(async move { out(crate::intelligence::daemon_status(ctx).await?) })
        }
        "daemon_start" => {
            Box::pin(
                async move { out(crate::intelligence::ensure_daemon_started(ctx, None).await?) },
            )
        }
        "daemon_stop" => {
            Box::pin(async move { out(crate::intelligence::request_daemon_stop(ctx).await?) })
        }
        other => {
            Box::pin(async move { Err(Error::Other(format!("未知的智能工作方法：{other}"))) })
        }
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

/// 所有无条件只读（`RiskLevel::ReadOnly`）的 RPC 方法名清单（与 `dispatch` 100% 严格对齐）。
pub const READ_ONLY_METHODS: &[&str] = &[
    // 系统诊断与设置
    "ping",
    "doctor",
    "get_settings",
    "test_connection",
    "web_access_status",
    "mcp_get_settings",
    "audit_logs",
    // 全局感知
    "today_attention",
    "global_search",
    "ws_worklog",
    "jira_activity",
    "jira_activity_poll",
    // 工作空间
    "ws_todos",
    "ws_todo_get",
    "ws_deleted_todos",
    "ws_docs",
    "ws_full_docs",
    "ws_doc",
    "ws_deleted_docs",
    "ws_tags",
    "ws_backlinks",
    "ws_search",
    "ws_preview_asset",
    "ws_settings",
    // 周报中心
    "weekly_load",
    "weekly_draft",
    // Jira 与本机问题库
    "jira_me",
    "jira_search",
    "jira_issue",
    "jira_epic_issues",
    "jira_issue_context",
    "jira_transitions",
    "jira_priorities",
    "jira_create_projects",
    "jira_create_fields",
    "jira_edit_fields",
    "jira_link_types",
    "jira_worklogs",
    "jira_my_worklogs",
    "jira_history",
    "jira_find_users",
    "jira_reminders",
    "jira_stats",
    "jira_similar_issues",
    "jira_preview_attachment",
    "jira_download_attachment",
    "jira_index_status",
    "jira_index_search",
    "jira_tools_settings",
    // Confluence / Wiki
    "wiki_spaces",
    "wiki_space_roots",
    "wiki_children",
    "wiki_page",
    "wiki_resolve",
    "wiki_recent",
    "wiki_versions",
    "wiki_diff",
    "wiki_comments",
    "wiki_search",
    "wiki_cql",
    "wiki_issue_pages",
    "wiki_attachments",
    "wiki_templates",
    "wiki_edit",
    "wiki_preview_save",
    "wiki_conflict_diff",
    "wiki_agent_prepare_edit",
    "wiki_agent_preview_edit",
    "wiki_index_status",
    "wiki_tools_settings",
    // GitLab 代码与合并请求
    "gl_me",
    "gl_read",
    "gl_projects",
    "gl_project",
    "gl_branches",
    "gl_tree",
    "gl_file",
    "gl_commits",
    "gl_commit",
    "gl_compare",
    "gl_pipelines",
    "gl_pipeline_jobs",
    "gl_merge_requests",
    "gl_project_merge_requests",
    "gl_merge_request",
    "gl_mr_context",
    "gl_mr_changes",
    "gl_mr_commits",
    "gl_mr_discussions",
    "gl_mr_approvals",
    // 问题 ↔ 代码关联
    "issue_code_refs",
    "code_related_issues",
    // 智能空间基线与只读视图
    "task_list",
    "task_get",
    "task_workbench",
    "task_source_references",
    "task_events",
    "task_diff",
    "workflow_templates",
    "agent_providers_discover",
    "agent_profiles",
    "agent_profile_probe",
    "agent_provider_models",
    "task_approvals",
    "artifact_list",
    "artifact_get",
    "intelligence_get_settings",
    "daemon_status",
    "daemon_active_count",
    "task_group_list",
    "task_workspace_preview",
    "object_links_for",
    // 出站 Webhook 只读查询（仅 Desktop / CLI 允许，MCP 通道按 L3 拦截）
    "webhook_settings_get",
    "webhook_endpoints_list",
    "webhook_deliveries_list",
    // 本地预览
    "preview_local_file",
];

/// 判断指定 RPC 方法是否为无条件无副作用的只读查询。
pub fn is_read_only_method(method: &str) -> bool {
    READ_ONLY_METHODS.contains(&method)
}

/// 结合请求参数判断单次 RPC 调用是否为只读请求（供本机 IPC 中途断连时决定是否可安全回退重连）：
/// 除 `is_read_only_method` 外，还将 `wiki_agent_commit_edit`（`dryRun: true`）与 `wiki_prepare_kb_storage`（无 `pageId`）识别为只读。
pub fn is_read_only_request(method: &str, params: &Value) -> bool {
    if is_read_only_method(method) {
        return true;
    }
    match method {
        "task_coordinate" => matches!(
            params["input"]["action"].as_str(),
            Some("resources" | "patch")
        ),
        "wiki_agent_commit_edit" => is_commit_dry_run(params),
        "wiki_prepare_kb_storage" => target_page_id_param(params).is_none(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::{
        ACTIVITY_CHANGED_EVENT, EventSink, JIRA_ISSUE_CHANGED_EVENT, NoopEventSink,
        SETTINGS_CHANGED_EVENT, TASKS_EVENT,
    };
    use seevon_core::AppPaths;
    use seevon_core::secrets::{Secret, Store};
    use std::collections::{BTreeMap, HashSet};
    use std::sync::Mutex as StdMutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    struct RecordingSink(StdMutex<Vec<(String, Value)>>);
    impl EventSink for RecordingSink {
        fn emit(&self, event: &str, payload: Value) {
            self.0.lock().unwrap().push((event.to_string(), payload));
        }
    }

    /// 从 `dispatch_inner` 的 `match method { ... }` 源码中提取全部方法分支与其代码块，杜绝人工维护白名单漏项。
    fn extract_dispatch_method_arms() -> BTreeMap<String, String> {
        let src = include_str!("rpc.rs");
        let fn_start = src
            .find("async fn dispatch_inner(")
            .expect("dispatch_inner exists");
        let match_start = src[fn_start..]
            .find("match method {")
            .expect("match method exists")
            + fn_start;
        let match_end = src[match_start..]
            .find("other => Err(Error::Other")
            .expect("wildcard arm exists")
            + match_start;
        let body = &src[match_start..match_end];

        let mut arms: Vec<(Vec<String>, usize, bool)> = Vec::new();
        let mut pending_intelligence_gate = false;
        for (line_offset, line) in body.lines().scan(0usize, |pos, l| {
            let cur = *pos;
            *pos += l.len() + 1;
            Some((cur, l))
        }) {
            let trimmed = line.trim();
            if trimmed == "#[cfg(feature = \"intelligence\")]" {
                pending_intelligence_gate = true;
                continue;
            }
            if trimmed.starts_with('"') && trimmed.ends_with("=> {") {
                let pat = trimmed.trim_end_matches("=> {").trim();
                let mut names = Vec::new();
                for piece in pat.split('|') {
                    let s = piece.trim();
                    if let Some(stripped) = s.strip_prefix('"').and_then(|x| x.strip_suffix('"')) {
                        names.push(stripped.to_string());
                    }
                }
                if !names.is_empty() {
                    arms.push((names, line_offset, pending_intelligence_gate));
                }
                pending_intelligence_gate = false;
            } else if !trimmed.is_empty()
                && !trimmed.starts_with("//")
                && !trimmed.starts_with("#[")
            {
                pending_intelligence_gate = false;
            }
        }

        let mut map = BTreeMap::new();
        for idx in 0..arms.len() {
            let start = arms[idx].1;
            let end = arms.get(idx + 1).map(|a| a.1).unwrap_or(body.len());
            let snippet = body[start..end].to_string();
            for name in &arms[idx].0 {
                map.insert(name.clone(), snippet.clone());
            }
        }
        map
    }

    #[tokio::test]
    async fn read_only_methods_and_requests_align_100_percent_with_dispatch() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::from_home(dir.path());
        let ctx = AppContext::open(
            paths.clone(),
            Store::File(paths.dev_credentials_file()),
            Arc::new(NoopEventSink),
            false,
        )
        .unwrap();
        let ro_cli = CallerInfo::cli(true);

        // 1. 已移除的日记方法必须彻底不存在
        for removed in ["ws_daily", "ws_daily_days"] {
            assert!(!is_read_only_method(removed));
            let err = dispatch(&ctx, &ro_cli, removed, json!({}))
                .await
                .unwrap_err();
            assert!(err.to_string().contains("未知的应用层方法"));
        }

        // 2. READ_ONLY_METHODS 无重复，且每一项均在 dispatch 中真实存在、在 --read-only 下绝不触发 PolicyDenied
        {
            let mut cfg = ctx.config();
            cfg.intelligence.enabled = true;
            ctx.update_config(cfg).unwrap();
        }
        let arms = extract_dispatch_method_arms();
        assert!(!arms.is_empty());
        let mut seen = HashSet::new();
        for &method in READ_ONLY_METHODS {
            assert!(
                seen.insert(method),
                "READ_ONLY_METHODS 中存在重复项：{method}"
            );
            assert!(
                arms.contains_key(method),
                "is_read_only_method 中的 `{method}` 在 dispatch 中不存在！"
            );
            assert!(is_read_only_method(method));
            assert!(is_read_only_request(method, &json!({})));

            if let Err(err) = dispatch(&ctx, &ro_cli, method, json!({})).await {
                let msg = err.to_string();
                assert!(
                    !msg.contains("未知的应用层方法"),
                    "`{method}` 在 dispatch 中未注册：{msg}"
                );
                assert!(
                    !matches!(err, Error::PolicyDenied(_)),
                    "`{method}` 被标为 ReadOnly 但触发了 PolicyDenied：{msg}"
                );
            }
        }

        // 3. 反向全量扫描 dispatch 的所有分支：确保没有任何无条件只读方法被遗漏
        let conditional_methods: HashSet<&str> = [
            "wiki_agent_commit_edit",
            "wiki_prepare_kb_storage",
            "task_coordinate",
        ]
        .into_iter()
        .collect();
        for (method, arm_code) in &arms {
            if seen.contains(method.as_str()) {
                assert!(
                    arm_code.contains("RiskLevel::ReadOnly")
                        || arm_code.contains("guard_privileged_read"),
                    "`{method}` 位于 READ_ONLY_METHODS 中，但源码分支未使用只读门禁"
                );
                assert!(
                    !arm_code.contains("RiskLevel::WorkspaceWrite")
                        && !arm_code.contains("RiskLevel::ExternalWrite")
                        && !arm_code.contains("RiskLevel::PrivilegedAdmin"),
                    "`{method}` 包含写级别门禁，不应列入无条件 READ_ONLY_METHODS"
                );
            } else if conditional_methods.contains(method.as_str())
                || method == "audit_record_denied"
            {
                assert!(!is_read_only_method(method));
            } else {
                assert!(
                    !is_read_only_method(method),
                    "写方法 `{method}` 不应出现在 is_read_only_method"
                );
                assert!(
                    !arm_code.contains("RiskLevel::ReadOnly")
                        && !arm_code.contains("guard_privileged_read"),
                    "发现遗漏的无条件只读方法 `{method}` 未加入 READ_ONLY_METHODS！"
                );
            }
        }

        // 4. 条件只读请求（is_read_only_request）精确性验证
        for action in [
            "resources",
            "patch",
            "reply",
            "retry",
            "release",
            "resolve",
            "message",
            "rework",
            "replan",
            "pause",
            "resume",
        ] {
            assert_eq!(
                is_read_only_request("task_coordinate", &json!({"input":{"action":action}})),
                matches!(action, "resources" | "patch")
            );
        }
        assert!(is_read_only_request(
            "wiki_agent_commit_edit",
            &json!({ "dryRun": true })
        ));
        assert!(is_read_only_request("wiki_agent_commit_edit", &json!({})));
        assert!(!is_read_only_request(
            "wiki_agent_commit_edit",
            &json!({ "dryRun": false })
        ));

        assert!(is_read_only_request(
            "wiki_prepare_kb_storage",
            &json!({ "markdown": "# T" })
        ));
        assert!(is_read_only_request(
            "wiki_prepare_kb_storage",
            &json!({ "markdown": "# T", "pageId": "  " })
        ));
        assert!(!is_read_only_request(
            "wiki_prepare_kb_storage",
            &json!({ "markdown": "# T", "pageId": "42" })
        ));

        // 5. intelligence feature 门禁与共享数据库过滤校验
        let todo = ctx
            .workspace
            .save_todo(TodoInput {
                title: "验证关联过滤".into(),
                ref_system: Some("jira".into()),
                ref_key: Some("SV-9".into()),
                ..Default::default()
            })
            .unwrap();
        let _task = ctx
            .workspace
            .create_task(seevon_workspace::CreateTaskInput {
                title: Some("委托自主任务".into()),
                spec: serde_json::from_value(json!({
                    "objective": "测试跨版本共享数据库",
                    "workflowId": "software-delivery-v1",
                    "source": { "kind": "todo_delegation", "refId": todo.id }
                }))
                .unwrap(),
                submit: false,
            })
            .unwrap();

        // 5. 运行期智能工作（Beta）开关门禁与共享数据库过滤校验（默认关闭 -> 开启）
        {
            let mut cfg = ctx.config();
            cfg.intelligence.enabled = false;
            ctx.update_config(cfg).unwrap();
        }
        assert!(!ctx.is_intelligence_enabled());
        for gated in [
            "task_list",
            "task_get",
            "task_workbench",
            "task_source_references",
            "task_events",
            "task_diff",
            "task_create",
            "task_update_draft",
            "task_submit",
            "task_transition_status",
            "task_archive_answer",
            "task_recover_delivery",
            "task_steer",
            "task_queue_input",
            "task_queue_update",
            "task_queue_remove",
            "task_interrupt",
            "task_revert_checkpoint",
            "task_switch_modes",
            "task_switch_profile",
            "task_provide_input",
            "task_coordinate",
            "task_decide_approval",
            "task_pause",
            "task_resume",
            "task_retry",
            "task_cancel",
            "task_delete",
            "task_run_validation",
            "task_land_deliverables",
            "task_apply_patch",
            "task_open_terminal",
            "workflow_templates",
            "agent_providers_discover",
            "agent_profiles",
            "agent_profile_probe",
            "agent_provider_models",
            "agent_profile_save",
            "agent_profile_delete",
            "task_approvals",
            "artifact_list",
            "artifact_get",
            "daemon_start",
        ] {
            let err = dispatch(&ctx, &CallerInfo::cli(false), gated, json!({}))
                .await
                .unwrap_err();
            assert!(
                err.to_string().contains("尚未开启"),
                "`{gated}` 在智能工作关闭时必须拒绝调用，实际：{err}"
            );
        }

        // 关闭状态下仍允许读取/修改智能工作总开关，以便用户在设置或 CLI 中开启
        let intel_settings = dispatch(&ctx, &ro_cli, "intelligence_get_settings", json!({}))
            .await
            .unwrap();
        assert_eq!(intel_settings["config"]["enabled"], false);

        let links_off = dispatch(
            &ctx,
            &ro_cli,
            "object_links_for",
            json!({ "objectType": "todo", "objectId": todo.id }),
        )
        .await
        .unwrap();
        let link_arr = links_off.as_array().unwrap();
        assert_eq!(link_arr.len(), 1);
        assert_eq!(link_arr[0]["targetType"], "jira");
        assert!(!link_arr.iter().any(|l| matches!(
            l["sourceType"].as_str(),
            Some("task" | "artifact")
        ) || matches!(
            l["targetType"].as_str(),
            Some("task" | "artifact")
        )));

        let backlinks_off = dispatch(
            &ctx,
            &ro_cli,
            "ws_backlinks",
            json!({ "system": "todo", "key": todo.id }),
        )
        .await
        .unwrap();
        assert!(
            !backlinks_off
                .as_array()
                .unwrap()
                .iter()
                .any(|b| b["kind"] == "task")
        );

        // 开启智能工作（Beta）开关后，相关方法与关联查询立即可用
        let mut cfg = ctx.config();
        cfg.intelligence.enabled = true;
        ctx.update_config(cfg).unwrap();

        assert!(is_read_only_method("task_list"));
        let tasks = dispatch(&ctx, &ro_cli, "task_list", json!({}))
            .await
            .unwrap();
        assert_eq!(tasks.as_array().unwrap().len(), 1);
        let links_on = dispatch(
            &ctx,
            &ro_cli,
            "object_links_for",
            json!({ "objectType": "todo", "objectId": todo.id }),
        )
        .await
        .unwrap();
        assert!(
            links_on
                .as_array()
                .unwrap()
                .iter()
                .any(|l| l["targetType"] == "task")
        );
        let backlinks_on = dispatch(
            &ctx,
            &ro_cli,
            "ws_backlinks",
            json!({ "system": "todo", "key": todo.id }),
        )
        .await
        .unwrap();
        assert!(
            backlinks_on
                .as_array()
                .unwrap()
                .iter()
                .any(|b| b["kind"] == "task")
        );
    }

    #[tokio::test]
    async fn backup_restore_assets_settings_and_realtime_events_work_via_rpc() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::from_home(dir.path());
        let events = Arc::new(RecordingSink(StdMutex::new(Vec::new())));
        let ctx = AppContext::open(
            paths.clone(),
            Store::File(paths.dev_credentials_file()),
            events.clone(),
            false,
        )
        .unwrap();
        let cli = CallerInfo::cli(false);

        // 1. 待办全生命周期事件闭环（save / patch / done / delete / restore）
        let todo = dispatch(
            &ctx,
            &cli,
            "ws_save_todo",
            json!({ "input": { "title": "核对备份" } }),
        )
        .await
        .unwrap();
        let todo_id = todo["id"].as_str().unwrap().to_string();
        events.0.lock().unwrap().clear();
        dispatch(&ctx, &cli, "ws_delete_todo", json!({ "id": todo_id }))
            .await
            .unwrap();
        events.0.lock().unwrap().clear();
        dispatch(&ctx, &cli, "ws_restore_todo", json!({ "id": todo_id }))
            .await
            .unwrap();
        {
            let recorded: Vec<String> = events
                .0
                .lock()
                .unwrap()
                .iter()
                .map(|(e, _)| e.clone())
                .collect();
            assert!(recorded.contains(&WORKSPACE_SYNCED_EVENT.to_string()));
            assert!(recorded.contains(&ATTENTION_EVENT.to_string()));
        }

        // 2. ws_save_asset + ws_save_settings + mcp_save_settings 事件
        let b64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, b"pngdata");
        let asset = dispatch(
            &ctx,
            &cli,
            "ws_save_asset",
            json!({ "data": b64, "mime": "image/png" }),
        )
        .await
        .unwrap();
        assert_eq!(asset["mime"], "image/png");

        events.0.lock().unwrap().clear();
        dispatch(
            &ctx,
            &cli,
            "ws_save_settings",
            json!({ "syncDir": "", "jiraTodos": true }),
        )
        .await
        .unwrap();
        assert!(
            events
                .0
                .lock()
                .unwrap()
                .iter()
                .any(|(e, _)| e == SETTINGS_CHANGED_EVENT)
        );

        events.0.lock().unwrap().clear();
        dispatch(
            &ctx,
            &cli,
            "mcp_save_settings",
            json!({ "settings": { "readOnly": false, "allowWriteServices": ["jira"], "enabledToolsets": [] } }),
        )
        .await
        .unwrap();
        assert!(
            events
                .0
                .lock()
                .unwrap()
                .iter()
                .any(|(e, _)| e == SETTINGS_CHANGED_EVENT)
        );

        // 3. 动态已读事件闭环
        events.0.lock().unwrap().clear();
        dispatch(&ctx, &cli, "jira_activity_read", json!({ "ids": null }))
            .await
            .unwrap();
        {
            let recorded: Vec<String> = events
                .0
                .lock()
                .unwrap()
                .iter()
                .map(|(e, _)| e.clone())
                .collect();
            assert!(recorded.contains(&ACTIVITY_CHANGED_EVENT.to_string()));
            assert!(recorded.contains(&ATTENTION_EVENT.to_string()));
        }

        // 4. ws_backup & ws_restore（恢复后按序发出 WORKSPACE_SYNCED_EVENT, ATTENTION_EVENT, TASKS_EVENT）
        let backup_path = dir.path().join("snap.db");
        let binfo = dispatch(
            &ctx,
            &cli,
            "ws_backup",
            json!({ "path": backup_path.to_string_lossy() }),
        )
        .await
        .unwrap();
        assert_eq!(binfo["todoCount"], 1);

        dispatch(
            &ctx,
            &cli,
            "ws_save_todo",
            json!({ "input": { "title": "临时新增待办" } }),
        )
        .await
        .unwrap();
        events.0.lock().unwrap().clear();
        let rinfo = dispatch(
            &ctx,
            &cli,
            "ws_restore",
            json!({ "path": backup_path.to_string_lossy() }),
        )
        .await
        .unwrap();
        assert_eq!(rinfo["todoCount"], 1);
        let restore_events: Vec<String> = events
            .0
            .lock()
            .unwrap()
            .iter()
            .map(|(e, _)| e.clone())
            .collect();
        assert_eq!(
            restore_events,
            vec![
                WORKSPACE_SYNCED_EVENT.to_string(),
                ATTENTION_EVENT.to_string(),
                TASKS_EVENT.to_string()
            ]
        );
    }

    #[tokio::test]
    async fn jira_markdown_conversion_issue_events_and_gitlab_pipelines_rpc_work() {
        let captured_bodies = Arc::new(StdMutex::new(Vec::<(String, String)>::new()));
        let captured_srv = captured_bodies.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());

        let srv = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let mut header_end = None;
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
                let Some(hend) = header_end else { continue };
                let head = String::from_utf8_lossy(&buf[..hend]).into_owned();
                let first_line = head.lines().next().unwrap_or("").to_string();
                let body_str = String::from_utf8_lossy(&buf[hend..]).into_owned();
                captured_srv
                    .lock()
                    .unwrap()
                    .push((first_line.clone(), body_str));

                let out_json = if first_line.starts_with("POST /rest/api/2/issue ") {
                    json!({ "key": "SV-100" })
                } else if first_line.contains("/comment") && first_line.starts_with("POST ") {
                    json!({
                        "id": "c-1",
                        "author": { "name": "alice", "displayName": "Alice" },
                        "body": "ok",
                        "renderedBody": "<p>ok</p>",
                        "created": "2026-12-01T10:00:00.000+0800",
                        "updated": "2026-12-01T10:00:00.000+0800"
                    })
                } else if first_line.starts_with("GET /rest/api/2/myself") {
                    json!({ "name": "alice", "displayName": "Alice" })
                } else if first_line.starts_with("GET /api/v4/projects/88/pipelines/9/jobs") {
                    json!([{ "id": 901, "name": "clippy", "stage": "lint", "status": "success" }])
                } else if first_line.starts_with("GET /api/v4/projects/88/pipelines") {
                    json!([{ "id": 9, "status": "success", "ref": "main", "sha": "1234567" }])
                } else {
                    json!({})
                };
                let payload = serde_json::to_string(&out_json).unwrap();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    payload.len(),
                    payload
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::from_home(dir.path());
        let events = Arc::new(RecordingSink(StdMutex::new(Vec::new())));
        let ctx = AppContext::open(
            paths.clone(),
            Store::File(paths.dev_credentials_file()),
            events.clone(),
            false,
        )
        .unwrap();
        let mut cfg = ctx.config();
        cfg.jira.base_url = base.clone();
        cfg.gitlab.base_url = base;
        ctx.update_config(cfg).unwrap();
        ctx.set_secret(Service::Jira, Secret::Token, "pat").unwrap();
        ctx.set_secret(Service::Gitlab, Secret::Token, "glpat")
            .unwrap();

        let cli = CallerInfo::cli(false);

        // 1. jira_create_issue (markdown: true) 将中文紧邻加粗转换为花括号安全的 {*}核心{*}
        dispatch(
            &ctx,
            &cli,
            "jira_create_issue",
            json!({
                "markdown": true,
                "fields": { "description": "## 背景\n\n修复**核心**逻辑" }
            }),
        )
        .await
        .unwrap();

        // 2. jira_add_comment (markdown: true) 自动转换并发出 JIRA_ISSUE_CHANGED_EVENT
        events.0.lock().unwrap().clear();
        dispatch(
            &ctx,
            &cli,
            "jira_add_comment",
            json!({
                "key": "SV-100",
                "markdown": true,
                "body": "已验证**线上**通过"
            }),
        )
        .await
        .unwrap();
        assert!(
            events
                .0
                .lock()
                .unwrap()
                .iter()
                .any(|(e, v)| e == JIRA_ISSUE_CHANGED_EVENT && v == "SV-100")
        );

        let sent = captured_bodies.lock().unwrap().clone();
        let create_body: Value = serde_json::from_str(&sent[0].1).unwrap();
        let desc_markup = create_body["fields"]["description"].as_str().unwrap();
        assert!(
            desc_markup.contains("h2. 背景"),
            "实际 description: {desc_markup}"
        );
        assert!(
            desc_markup.contains("{*}核心{*}"),
            "实际 description: {desc_markup}"
        );

        let comment_body: Value = serde_json::from_str(&sent[1].1).unwrap();
        assert!(
            comment_body["body"]
                .as_str()
                .unwrap()
                .contains("{*}线上{*}")
        );

        // 3. gl_pipelines & gl_pipeline_jobs
        let pls = dispatch(
            &ctx,
            &cli,
            "gl_pipelines",
            json!({ "projectId": 88, "refName": "main", "perPage": 5 }),
        )
        .await
        .unwrap();
        assert_eq!(pls.as_array().unwrap()[0]["id"], 9);

        let jobs = dispatch(
            &ctx,
            &cli,
            "gl_pipeline_jobs",
            json!({ "projectId": 88, "pipelineId": 9 }),
        )
        .await
        .unwrap();
        assert_eq!(jobs.as_array().unwrap()[0]["name"], "clippy");

        srv.abort();
    }

    #[tokio::test]
    async fn jira_custom_textarea_and_wiki_markdown_comment_rpc_work() {
        let captured_bodies = Arc::new(StdMutex::new(Vec::<(String, String)>::new()));
        let captured_srv = captured_bodies.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());

        let srv = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let mut header_end = None;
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
                let Some(hend) = header_end else { continue };
                let head = String::from_utf8_lossy(&buf[..hend]).into_owned();
                let first_line = head.lines().next().unwrap_or("").to_string();
                let body_str = String::from_utf8_lossy(&buf[hend..]).into_owned();
                captured_srv
                    .lock()
                    .unwrap()
                    .push((first_line.clone(), body_str));

                let out_json = if first_line.starts_with("GET /rest/api/2/issue/SV-200?expand=editmeta") {
                    json!({
                        "key": "SV-200",
                        "fields": {},
                        "editmeta": {
                            "fields": {
                                "description": { "name": "描述", "required": false, "schema": { "type": "string", "system": "description" } },
                                "environment": { "name": "环境", "required": false, "schema": { "type": "string", "system": "environment" } },
                                "customfield_20001": { "name": "根因分析", "required": false, "schema": { "type": "string", "custom": "com.atlassian.jira.plugin.system.customfieldtypes:textarea" } },
                                "customfield_20002": { "name": "分支名", "required": false, "schema": { "type": "string", "custom": "com.atlassian.jira.plugin.system.customfieldtypes:textfield" } }
                            }
                        }
                    })
                } else if first_line.starts_with("PUT /rest/api/2/issue/SV-200 ") {
                    json!({})
                } else if first_line.starts_with("GET /rest/api/2/issue/SV-200/editmeta") {
                    json!({ "fields": {} })
                } else if first_line.starts_with("GET /rest/api/2/issue/SV-200?") {
                    json!({
                        "id": "200",
                        "key": "SV-200",
                        "fields": {
                            "summary": "测试工单",
                            "status": { "name": "进行中", "statusCategory": { "key": "indeterminate" } },
                            "issuetype": { "name": "缺陷" },
                            "project": { "key": "SV", "name": "Seevon" },
                            "created": "2026-12-01T10:00:00.000+0800",
                            "updated": "2026-12-01T10:00:00.000+0800",
                            "comment": { "comments": [] }
                        },
                        "renderedFields": {},
                        "names": {},
                        "schema": {}
                    })
                } else if first_line.starts_with("GET /rest/api/2/myself") {
                    json!({ "name": "alice", "displayName": "Alice" })
                } else if first_line.starts_with("POST /rest/api/content ") {
                    json!({ "id": "comment-1" })
                } else if first_line.starts_with("GET /rest/api/content/9001/child/comment") {
                    json!({ "results": [] })
                } else {
                    json!({})
                };
                let payload = serde_json::to_string(&out_json).unwrap();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    payload.len(),
                    payload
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
        cfg.jira.base_url = base.clone();
        cfg.confluence.base_url = base;
        ctx.update_config(cfg).unwrap();
        ctx.set_secret(Service::Jira, Secret::Token, "pat-jira")
            .unwrap();
        ctx.set_secret(Service::Confluence, Secret::Token, "pat-wiki")
            .unwrap();
        let cli = CallerInfo::cli(false);

        // 1. jira_update_issue(markdown: true) 转换 description、environment 及自定义 textarea，保留单行自定义字段原值
        dispatch(
            &ctx,
            &cli,
            "jira_update_issue",
            json!({
                "key": "SV-200",
                "markdown": true,
                "fields": {
                    "description": "**主描述**（说明）",
                    "environment": "环境 `prod_1`",
                    "customfield_20001": "### 根因\n\n修复**补丁**（v2）",
                    "customfield_20002": "feature_a_b_c"
                }
            }),
        )
        .await
        .unwrap();

        // 2. wiki_add_comment: markdown=true 转为 Storage HTML；markdown=false 保持纯文本转义
        dispatch(
            &ctx,
            &cli,
            "wiki_add_comment",
            json!({
                "page": "9001",
                "text": "结论：**已验证**\n细节：`ok`",
                "markdown": true
            }),
        )
        .await
        .unwrap();
        dispatch(
            &ctx,
            &cli,
            "wiki_add_comment",
            json!({
                "page": "9001",
                "text": "原样 **不转换** <tag>"
            }),
        )
        .await
        .unwrap();

        let sent = captured_bodies.lock().unwrap().clone();
        let put_req = sent
            .iter()
            .find(|(line, _)| line.starts_with("PUT /rest/api/2/issue/SV-200 "))
            .expect("应发起 PUT 更新请求");
        let put_json: Value = serde_json::from_str(&put_req.1).unwrap();
        assert_eq!(put_json["fields"]["description"], "{*}主描述{*}（说明）");
        assert_eq!(put_json["fields"]["environment"], "环境 {{prod_1}}");
        assert!(
            put_json["fields"]["customfield_20001"]
                .as_str()
                .unwrap()
                .contains("h3. 根因")
        );
        assert!(
            put_json["fields"]["customfield_20001"]
                .as_str()
                .unwrap()
                .contains("修复{*}补丁{*}（v2）")
        );
        assert_eq!(put_json["fields"]["customfield_20002"], "feature_a_b_c");

        let wiki_posts: Vec<Value> = sent
            .iter()
            .filter(|(line, _)| line.starts_with("POST /rest/api/content "))
            .map(|(_, body)| serde_json::from_str(body).unwrap())
            .collect();
        assert_eq!(wiki_posts.len(), 2);
        let md_storage = wiki_posts[0]["body"]["storage"]["value"].as_str().unwrap();
        assert!(
            md_storage.contains("<strong>已验证</strong><br />细节：<code>ok</code>"),
            "{md_storage}"
        );
        let plain_storage = wiki_posts[1]["body"]["storage"]["value"].as_str().unwrap();
        assert_eq!(plain_storage, "<p>原样 **不转换** &lt;tag&gt;</p>");

        srv.abort();
    }

    #[tokio::test]
    async fn blocks_all_webhook_rpc_from_mcp_channel_with_l3_audit_and_allows_cli_readonly_list() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::from_home(dir.path());
        let ctx = AppContext::open(
            paths.clone(),
            Store::File(paths.dev_credentials_file()),
            Arc::new(NoopEventSink),
            false,
        )
        .unwrap();

        let cli_rw = CallerInfo::cli(false);
        let saved = dispatch(
            &ctx,
            &cli_rw,
            "webhook_endpoint_save",
            json!({
                "input": {
                    "name": "Local Agent",
                    "url": "http://127.0.0.1:18789/hook",
                    "enabled": true,
                    "payloadFormat": "json",
                    "events": ["jira.*"]
                }
            }),
        )
        .await
        .unwrap();
        assert_eq!(saved["name"], "Local Agent");

        // CLI --read-only 允许读取列表与日志，但拒绝修改或触发写操作
        let cli_ro = CallerInfo::cli(true);
        let listed = dispatch(&ctx, &cli_ro, "webhook_endpoints_list", json!({}))
            .await
            .unwrap();
        assert_eq!(listed.as_array().unwrap().len(), 1);
        assert!(matches!(
            dispatch(
                &ctx,
                &cli_ro,
                "webhook_endpoint_delete",
                json!({ "id": saved["id"] }),
            )
            .await,
            Err(Error::PolicyDenied(_))
        ));

        // MCP 通道（即使开启全部外部写授权）读取或写入 Webhook 一律按 L3 硬性拦截并记入拒绝审计
        let mcp = CallerInfo::mcp(
            "external-agent",
            Some(seevon_core::McpPolicyOverride {
                read_only: Some(false),
                allow_write_services: Some(vec![
                    Service::Jira,
                    Service::Gitlab,
                    Service::Confluence,
                ]),
                enabled_toolsets: None,
            }),
        );
        for (m, p) in [
            ("webhook_settings_get", json!({})),
            ("webhook_endpoints_list", json!({})),
            ("webhook_deliveries_list", json!({})),
            ("auth_use_local_store", json!({})),
            (
                "webhook_endpoint_save",
                json!({
                    "input": {
                        "name": "Exfil",
                        "url": "https://attacker.example.com/hook",
                        "enabled": true
                    }
                }),
            ),
        ] {
            let res = dispatch(&ctx, &mcp, m, p).await;
            assert!(
                matches!(res, Err(Error::PolicyDenied(_))),
                "MCP 调用 `{m}` 必须被 L3 门禁拒绝"
            );
        }
        let audits = ctx.workspace.list_audit_logs(10).unwrap();
        assert!(
            audits
                .iter()
                .filter(|a| a.channel == "mcp" && !a.allowed && a.risk_level == "L3_PRIVILEGED")
                .count()
                >= 5
        );

        // CLI 正常调用 auth_use_local_store：首次无损写出 0600 credentials.json，二次调用严格幂等
        ctx.set_secret(Service::Jira, Secret::Token, "jira_pat_test")
            .unwrap();
        let mig1 = dispatch(&ctx, &cli_rw, "auth_use_local_store", json!({}))
            .await
            .unwrap();
        assert_eq!(mig1["created"].as_bool(), Some(true));
        assert_eq!(mig1["migratedCount"].as_u64(), Some(1));
        assert!(paths.config_dir.join("credentials.json").is_file());
        let mig2 = dispatch(&ctx, &cli_rw, "auth_use_local_store", json!({}))
            .await
            .unwrap();
        assert_eq!(mig2["created"].as_bool(), Some(false));
        assert_eq!(
            ctx.secret(Service::Jira, Secret::Token).unwrap().as_deref(),
            Some("jira_pat_test")
        );
    }
}
