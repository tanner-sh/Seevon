//! 出站 Webhook 与事件联动统一服务（正式版与测试版共享核心，`task.*` 事件与 `auto_create_task` 按 `intelligence` 特性编译门禁隔离）。

pub mod crypto;
pub mod payload;
pub mod sources;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use seevon_core::http::{WebhookProxyMode, build_webhook_client_for_url, validate_webhook_url};
use seevon_core::secrets::WebhookEndpointSecrets;
use seevon_core::{AppConfig, Error, Result, WebhookSettingsConfig};
use seevon_workspace::{
    EnqueueWebhookDeliveryInput, SaveWebhookEndpointRecordInput, WebhookDeliveryRecord,
    WebhookEndpointRecord, WebhookFilters, WebhookLocalAction, WebhookPayloadFormat,
};
use serde::{Deserialize, Serialize};

use crate::context::{
    ATTENTION_EVENT, AppContext, SETTINGS_CHANGED_EVENT, WEBHOOKS_CHANGED_EVENT,
    WORKSPACE_SYNCED_EVENT,
};
use crate::webhook::crypto::{dingtalk_signed_url, seevon_signature_256};
use crate::webhook::payload::{
    NormalizedWebhookEvent, WebhookEventCatalogItem, event_catalog, matches_endpoint,
    render_payload,
};

const RETRY_BACKOFF_SECONDS: &[i64] = &[5, 30, 120, 600, 1800];
const DELIVERY_RETENTION_MS: i64 = 14 * 86_400_000;
const KEEP_DELIVERIES_PER_ENDPOINT: usize = 500;
pub const CIRCUIT_WARNING_THRESHOLD: u32 = 5;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookSettingsView {
    pub settings: WebhookSettingsConfig,
    pub catalog: Vec<WebhookEventCatalogItem>,
}

/// 面向前端与 CLI 的脱敏 Webhook 端点视图（绝不回传明文签名密钥或敏感请求头值）。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookEndpointView {
    pub id: String,
    pub name: String,
    pub url: String,
    pub enabled: bool,
    pub payload_format: WebhookPayloadFormat,
    pub custom_template: Option<String>,
    pub events: Vec<String>,
    pub filters: WebhookFilters,
    pub local_action: WebhookLocalAction,
    pub proxy_mode: String,
    pub timeout_ms: u64,
    pub max_retries: u32,
    pub has_signing_secret: bool,
    pub secret_header_names: Vec<String>,
    pub consecutive_failures: u32,
    pub last_status_at: Option<i64>,
    pub last_error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SaveWebhookEndpointInput {
    pub id: Option<String>,
    pub name: String,
    pub url: String,
    pub enabled: bool,
    pub payload_format: WebhookPayloadFormat,
    pub custom_template: Option<String>,
    pub events: Vec<String>,
    pub filters: WebhookFilters,
    pub local_action: WebhookLocalAction,
    pub proxy_mode: String,
    pub timeout_ms: Option<u64>,
    pub max_retries: Option<u32>,
    /// 传入非空字符串时更新签名密钥；留空或 `None` 时保持已有密钥不变。
    pub signing_secret: Option<String>,
    /// 显式清空已有签名密钥。
    pub clear_signing_secret: bool,
    /// 传入时合并/替换自定义敏感请求头（如 `Authorization: Bearer ...`）。
    pub secret_headers: Option<BTreeMap<String, String>>,
    /// 显式清空所有自定义请求头。
    pub clear_secret_headers: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookTestResult {
    pub ok: bool,
    pub endpoint_id: String,
    pub event_type: String,
    pub http_status: Option<u16>,
    pub duration_ms: u64,
    pub request_body: String,
    pub response_excerpt: String,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookPollReport {
    pub events_detected: usize,
    pub deliveries_enqueued: usize,
    pub deliveries_succeeded: usize,
    pub deliveries_failed: usize,
    pub todos_created: usize,
    pub tasks_created: usize,
    pub errors: Vec<String>,
}

struct SingleSendOutcome {
    http_status: Option<u16>,
    duration_ms: u64,
    response_excerpt: String,
    error: Option<String>,
    retryable: bool,
}

fn to_endpoint_view(ctx: &AppContext, rec: WebhookEndpointRecord) -> WebhookEndpointView {
    let secrets = ctx.webhook_secrets(&rec.id).unwrap_or_default();
    let has_signing_secret = secrets
        .signing_secret
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    let mut secret_header_names: Vec<String> = secrets.secret_headers.keys().cloned().collect();
    secret_header_names.sort();

    let local_action = {
        #[cfg(feature = "intelligence")]
        {
            rec.local_action
        }
        #[cfg(not(feature = "intelligence"))]
        {
            WebhookLocalAction {
                auto_create_task: false,
                auto_task_workspace_path: None,
                ..rec.local_action
            }
        }
    };

    let events = {
        #[cfg(feature = "intelligence")]
        {
            rec.events
        }
        #[cfg(not(feature = "intelligence"))]
        {
            rec.events
                .into_iter()
                .filter(|e| !e.starts_with("task."))
                .collect()
        }
    };

    WebhookEndpointView {
        id: rec.id,
        name: rec.name,
        url: rec.url,
        enabled: rec.enabled,
        payload_format: rec.payload_format,
        custom_template: rec.custom_template,
        events,
        filters: rec.filters,
        local_action,
        proxy_mode: rec.proxy_mode,
        timeout_ms: rec.timeout_ms,
        max_retries: rec.max_retries,
        has_signing_secret,
        secret_header_names,
        consecutive_failures: rec.consecutive_failures,
        last_status_at: rec.last_status_at,
        last_error: rec.last_error,
        created_at: rec.created_at,
        updated_at: rec.updated_at,
    }
}

/// 读取最新运行期 Webhook 配置与代理设置：优先读取磁盘 `config.json`（确保独立 `seevon daemon serve` 进程无需重启即可感知桌面端或 CLI 修改的开关/间隔/代理），文件尚未落盘时回退内存 `ctx.config()`。
fn live_webhook_runtime_config(ctx: &AppContext) -> (WebhookSettingsConfig, Option<String>) {
    let path = ctx.paths.config_file();
    if path.is_file()
        && let Ok(disk_cfg) = AppConfig::load(&path)
    {
        return (disk_cfg.webhooks.normalized(), disk_cfg.proxy);
    }
    let mem = ctx.config();
    (mem.webhooks.normalized(), mem.proxy)
}

pub fn get_webhook_settings(ctx: &AppContext) -> WebhookSettingsView {
    let (settings, _) = live_webhook_runtime_config(ctx);
    WebhookSettingsView {
        settings,
        catalog: event_catalog(),
    }
}

pub fn save_webhook_settings(
    ctx: &AppContext,
    settings: WebhookSettingsConfig,
) -> Result<WebhookSettingsView> {
    let normalized = settings.normalized();
    let mut cfg = ctx.config();
    cfg.webhooks = normalized;
    ctx.update_config(cfg)?;
    ctx.webhook_wake.notify_one();
    ctx.emit_empty(SETTINGS_CHANGED_EVENT);
    ctx.emit_empty(WEBHOOKS_CHANGED_EVENT);
    Ok(get_webhook_settings(ctx))
}

pub async fn list_endpoints(ctx: &AppContext) -> Result<Vec<WebhookEndpointView>> {
    let rows = ctx.run_ws(|ws| ws.list_webhook_endpoints()).await?;
    Ok(rows.into_iter().map(|r| to_endpoint_view(ctx, r)).collect())
}

pub async fn save_endpoint(
    ctx: &AppContext,
    input: SaveWebhookEndpointInput,
) -> Result<WebhookEndpointView> {
    #[cfg(feature = "intelligence")]
    let (events, local_action) = (input.events, input.local_action);
    #[cfg(not(feature = "intelligence"))]
    let (events, local_action) = {
        // 遵守 PRD §17.3 双版本无损切换：正式版隐藏并不执行 task.* 与 auto_create_task，但编辑既有端点时无损保留原先在测试版保存的字段
        let existing_ep = if let Some(ref existing_id) = input.id {
            let lookup = existing_id.trim().to_string();
            if lookup.is_empty() {
                None
            } else {
                ctx.run_ws(move |ws| ws.get_webhook_endpoint(&lookup))
                    .await?
            }
        } else {
            None
        };
        let mut clean_events: Vec<String> = input
            .events
            .into_iter()
            .filter(|e| !e.trim().starts_with("task."))
            .collect();
        if let Some(ref old) = existing_ep {
            for ev in &old.events {
                if ev.trim().starts_with("task.") && !clean_events.contains(ev) {
                    clean_events.push(ev.clone());
                }
            }
        }
        let preserved_action = match existing_ep {
            Some(old) => WebhookLocalAction {
                auto_create_todo: input.local_action.auto_create_todo,
                auto_create_task: old.local_action.auto_create_task,
                auto_task_mode: old.local_action.auto_task_mode,
                auto_task_workspace_path: old.local_action.auto_task_workspace_path,
            },
            None => WebhookLocalAction {
                auto_create_task: false,
                auto_task_workspace_path: None,
                ..input.local_action
            },
        };
        (clean_events, preserved_action)
    };

    if let Some(ref headers) = input.secret_headers {
        for (k, v) in headers {
            if k.contains(['\r', '\n', '\0', ':']) || v.contains(['\r', '\n', '\0']) {
                return Err(Error::Other(format!("非法自定义请求头：{k}")));
            }
        }
    }

    // 若为自定义模板格式，在保存时立即用模拟事件预校验模板合法性，提前拦截语法错误
    if input.payload_format == WebhookPayloadFormat::CustomTemplate {
        let sample = NormalizedWebhookEvent::sample_for_test(None);
        let now_sec = chrono::Utc::now().timestamp();
        render_payload(
            WebhookPayloadFormat::CustomTemplate,
            input.custom_template.as_deref(),
            "template-validate",
            &sample,
            None,
            now_sec,
        )?;
    }

    let record_input = SaveWebhookEndpointRecordInput {
        id: input.id.clone(),
        name: input.name,
        url: input.url,
        enabled: input.enabled,
        payload_format: input.payload_format,
        custom_template: input.custom_template,
        events,
        filters: input.filters,
        local_action,
        proxy_mode: if input.proxy_mode.trim().is_empty() {
            "auto".into()
        } else {
            input.proxy_mode
        },
        timeout_ms: input.timeout_ms,
        max_retries: input.max_retries,
    };

    let saved = ctx
        .run_ws(move |ws| ws.save_webhook_endpoint(record_input))
        .await?;

    let mut current_secrets = ctx.webhook_secrets(&saved.id).unwrap_or_default();
    if input.clear_signing_secret {
        current_secrets.signing_secret = None;
    } else if let Some(sec) = input
        .signing_secret
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        current_secrets.signing_secret = Some(sec.to_string());
    }

    if input.clear_secret_headers {
        current_secrets.secret_headers.clear();
    } else if let Some(headers) = input.secret_headers {
        current_secrets.secret_headers = headers;
    }
    ctx.set_webhook_secrets(&saved.id, &current_secrets)?;

    ctx.webhook_wake.notify_one();
    ctx.emit_empty(WEBHOOKS_CHANGED_EVENT);
    ctx.emit_empty(ATTENTION_EVENT);
    Ok(to_endpoint_view(ctx, saved))
}

pub async fn delete_endpoint(ctx: &AppContext, id: &str) -> Result<bool> {
    let ep_id = id.trim().to_string();
    let deleted = ctx
        .run_ws(move |ws| ws.delete_webhook_endpoint(&ep_id))
        .await?;
    let _ = ctx.delete_webhook_secrets(id.trim());
    ctx.emit_empty(WEBHOOKS_CHANGED_EVENT);
    ctx.emit_empty(ATTENTION_EVENT);
    Ok(deleted)
}

pub async fn list_deliveries(
    ctx: &AppContext,
    endpoint_id: Option<String>,
    limit: usize,
) -> Result<Vec<WebhookDeliveryRecord>> {
    ctx.run_ws(move |ws| ws.list_webhook_deliveries(endpoint_id.as_deref(), limit))
        .await
}

// 桌面、CLI、守护进程不能同时发送同一个队首。
fn dispatch_guard(ctx: &AppContext) -> Result<std::fs::File> {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(ctx.paths.workspace_db().with_extension("webhook-lock"))?;
    file.try_lock()
        .map_err(|e| Error::Conflict(format!("Webhook 正在投递或无法锁定队列：{e}")))?;
    Ok(file)
}

/// 手动重放一条历史投递记录，并立即执行一次发送尝试（持有 `webhook_dispatch_lock` 防止与后台 Outbox 循环并发重复投递）。
pub async fn retry_delivery(
    ctx: &Arc<AppContext>,
    delivery_id: &str,
) -> Result<WebhookDeliveryRecord> {
    let _guard = ctx.webhook_dispatch_lock.lock().await;
    let _file = dispatch_guard(ctx)?;
    let id = delivery_id.trim().to_string();
    let reset = ctx
        .run_ws(move |ws| ws.reset_webhook_delivery_for_retry(&id))
        .await?;
    let ep_id = reset.endpoint_id.clone();
    if let Some(ep) = ctx
        .run_ws(move |ws| ws.get_webhook_endpoint(&ep_id))
        .await?
    {
        send_and_record_delivery(ctx, &ep, &reset).await?;
        ctx.webhook_wake.notify_one();
    }
    let id2 = delivery_id.trim().to_string();
    let updated = ctx
        .run_ws(move |ws| ws.get_webhook_delivery(&id2))
        .await?
        .ok_or_else(|| Error::Other(format!("投递记录不存在：{delivery_id}")))?;
    drop(_guard);
    ctx.emit_empty(WEBHOOKS_CHANGED_EVENT);
    ctx.emit_empty(ATTENTION_EVENT);
    Ok(updated)
}

/// 立即向指定端点发送一条测试消息（默认 `seevon.webhook.ping` 或指定模拟事件），不污染正式去重游标但同步写入一条投递记录便于核查。
pub async fn test_endpoint(
    ctx: &Arc<AppContext>,
    endpoint_id: &str,
    sample_event_type: Option<&str>,
) -> Result<WebhookTestResult> {
    let id = endpoint_id.trim().to_string();
    let endpoint = ctx
        .run_ws(move |ws| ws.get_webhook_endpoint(&id))
        .await?
        .ok_or_else(|| Error::Other(format!("Webhook 端点不存在：{endpoint_id}")))?;
    let secrets = ctx.webhook_secrets(&endpoint.id)?;
    let event = NormalizedWebhookEvent::sample_for_test(sample_event_type);
    let delivery_id = uuid::Uuid::new_v4().to_string();
    let now_sec = chrono::Utc::now().timestamp();
    let body = render_payload(
        endpoint.payload_format,
        endpoint.custom_template.as_deref(),
        &delivery_id,
        &event,
        secrets.signing_secret.as_deref(),
        now_sec,
    )?;

    let outcome = execute_http_post(
        ctx,
        &endpoint,
        &secrets,
        &delivery_id,
        &event.event_type,
        &body,
    )
    .await;
    let ok = outcome.error.is_none();

    // 同步记入投递日志方便在界面查看测试请求回执（严格复用请求头 X-Seevon-Delivery 与 JSON Body 中的同一 delivery_id）
    let enq = EnqueueWebhookDeliveryInput {
        id: Some(delivery_id),
        endpoint_id: endpoint.id.clone(),
        dedup_key: event.dedup_key.clone(),
        event_type: event.event_type.clone(),
        object_key: event.object_key.clone(),
        title: event.object_title.clone(),
        request_body: body.clone(),
        max_attempts: 1,
        due_at: chrono::Utc::now().timestamp_millis(),
    };
    let status_code = outcome.http_status;
    let dur = outcome.duration_ms;
    let resp_ex = outcome.response_excerpt.clone();
    let err_ex = outcome.error.clone();
    let _ = ctx
        .run_ws(move |ws| {
            if let Some(rec) = ws.enqueue_webhook_delivery(enq)? {
                if let Some(err) = err_ex {
                    ws.record_webhook_delivery_failure(
                        &rec.id,
                        status_code,
                        dur,
                        Some(&resp_ex),
                        &err,
                        None,
                    )?;
                } else {
                    ws.complete_webhook_delivery_success(
                        &rec.id,
                        status_code.unwrap_or(200),
                        dur,
                        &resp_ex,
                    )?;
                }
            }
            Ok(())
        })
        .await;

    ctx.emit_empty(WEBHOOKS_CHANGED_EVENT);
    ctx.emit_empty(ATTENTION_EVENT);

    Ok(WebhookTestResult {
        ok,
        endpoint_id: endpoint.id,
        event_type: event.event_type,
        http_status: outcome.http_status,
        duration_ms: outcome.duration_ms,
        request_body: body,
        response_excerpt: outcome.response_excerpt,
        error: outcome.error,
    })
}

/// 立即执行一次全源增量探测（Jira / GitLab MR / Wiki），匹配规则入队并立刻投递待发队列。
pub async fn poll_and_dispatch_now(ctx: &Arc<AppContext>) -> Result<WebhookPollReport> {
    let _poll_guard = ctx.webhook_poll_lock.lock().await;
    let mut report = WebhookPollReport::default();

    let (act_events, act_errs) = sources::collect_jira_and_wiki_activity_events(ctx).await;
    let (due_events, due_errs) = sources::collect_jira_due_events(ctx).await;
    let (gl_events, gl_errs) = sources::collect_gitlab_mr_events(ctx).await;

    report.errors.extend(act_errs);
    report.errors.extend(due_errs);
    report.errors.extend(gl_errs);

    let mut all_events = Vec::with_capacity(act_events.len() + due_events.len() + gl_events.len());
    all_events.extend(act_events);
    all_events.extend(due_events);
    all_events.extend(gl_events);
    report.events_detected = all_events.len();

    for ev in &all_events {
        let (enq, todos, tasks) = route_normalized_event(ctx, ev).await?;
        report.deliveries_enqueued += enq;
        report.todos_created += todos;
        report.tasks_created += tasks;
    }

    drop(_poll_guard);
    let (ok_cnt, fail_cnt) = deliver_due_outbox(ctx).await?;
    report.deliveries_succeeded = ok_cnt;
    report.deliveries_failed = fail_cnt;
    Ok(report)
}

/// 将单条归一化事件匹配所有已启用的 Webhook 端点，执行幂等入队与可选本机联动动作。
pub async fn route_normalized_event(
    ctx: &Arc<AppContext>,
    event: &NormalizedWebhookEvent,
) -> Result<(usize, usize, usize)> {
    route_with_cursor(ctx, event, None).await
}

async fn route_with_cursor(
    ctx: &Arc<AppContext>,
    event: &NormalizedWebhookEvent,
    cursor: Option<(u64, i64)>,
) -> Result<(usize, usize, usize)> {
    let seq = cursor.map(|(seq, _)| seq);
    let endpoints = ctx.run_ws(|ws| ws.list_webhook_endpoints()).await?;
    let matched: Vec<WebhookEndpointRecord> = endpoints
        .into_iter()
        .filter(|ep| {
            cursor.is_none_or(|(_, at)| ep.created_at <= at) && matches_endpoint(event, ep)
        })
        .collect();
    if matched.is_empty() && seq.is_none() {
        return Ok((0, 0, 0));
    }

    let now_ms = chrono::Utc::now().timestamp_millis();
    let now_sec = now_ms / 1000;
    let mut batch = Vec::new();
    let mut want_todo = false;
    #[cfg(feature = "intelligence")]
    let mut want_task_cfg: Option<WebhookLocalAction> = None;

    for ep in &matched {
        if ep.local_action.auto_create_todo {
            want_todo = true;
        }
        #[cfg(feature = "intelligence")]
        if ep.local_action.auto_create_task && want_task_cfg.is_none() {
            want_task_cfg = Some(ep.local_action.clone());
        }

        let secrets = ctx.webhook_secrets(&ep.id).unwrap_or_default();
        let delivery_id = uuid::Uuid::new_v4().to_string();
        let body = match render_payload(
            ep.payload_format,
            ep.custom_template.as_deref(),
            &delivery_id,
            event,
            secrets.signing_secret.as_deref(),
            now_sec,
        ) {
            Ok(b) => b,
            Err(e) if seq.is_some() => return Err(e),
            Err(_) => continue,
        };

        let enq_input = EnqueueWebhookDeliveryInput {
            id: Some(delivery_id),
            endpoint_id: ep.id.clone(),
            dedup_key: event.dedup_key.clone(),
            event_type: event.event_type.clone(),
            object_key: event.object_key.clone(),
            title: if event.object_title.is_empty() {
                event.detail_summary.clone()
            } else {
                event.object_title.clone()
            },
            request_body: body,
            max_attempts: 1 + ep.max_retries,
            due_at: now_ms,
        };
        batch.push(enq_input);
    }
    let enqueued = ctx
        .run_ws(move |ws| {
            if let Some(seq) = seq {
                return ws.enqueue_task_deliveries(seq, batch);
            }
            let mut count = 0;
            for item in batch {
                count += usize::from(ws.enqueue_webhook_delivery(item)?.is_some());
            }
            Ok(count)
        })
        .await?;

    let mut todos_created = 0usize;
    if want_todo && event.source_system != "seevon" && !event.object_key.is_empty() {
        let marker = format!("wh:todo:{}", event.dedup_key);
        let claimed = ctx
            .run_ws(move |ws| ws.try_claim_once_marker(&marker))
            .await
            .unwrap_or(false);
        if claimed {
            let ref_sys = match event.source_system.as_str() {
                "confluence" => "wiki".to_string(),
                other => other.to_string(),
            };
            let ref_key = event.object_key.clone();
            let title = if event.object_title.is_empty() {
                format!("{} {}", event.object_key, event.detail_summary)
            } else if ref_sys == "wiki" {
                event.object_title.clone()
            } else {
                format!("[{}] {}", event.object_key, event.object_title)
            };
            let notes = if event.object_url.is_empty() {
                event.detail_summary.clone()
            } else {
                format!("{}\n\n原文链接：{}", event.detail_summary, event.object_url)
            };
            let due = event.due_date.clone();
            if let Ok((_, true)) = ctx
                .run_ws(move |ws| {
                    ws.ensure_todo_for_external_event(&ref_sys, &ref_key, &title, &notes, due)
                })
                .await
            {
                todos_created += 1;
                ctx.emit_empty(WORKSPACE_SYNCED_EVENT);
                ctx.emit_empty(ATTENTION_EVENT);
            }
        }
    }

    let mut tasks_created = 0usize;
    #[cfg(feature = "intelligence")]
    if let Some(action_cfg) = want_task_cfg
        && maybe_auto_create_task(ctx, event, &action_cfg)
            .await
            .unwrap_or(false)
    {
        tasks_created += 1;
    }
    #[cfg(not(feature = "intelligence"))]
    let _ = &mut tasks_created;

    if enqueued > 0 {
        ctx.webhook_wake.notify_one();
        ctx.emit_empty(WEBHOOKS_CHANGED_EVENT);
    }

    Ok((enqueued, todos_created, tasks_created))
}

#[cfg(feature = "intelligence")]
async fn maybe_auto_create_task(
    ctx: &Arc<AppContext>,
    event: &NormalizedWebhookEvent,
    action: &WebhookLocalAction,
) -> Result<bool> {
    use seevon_domain::{
        DeliverableKind, ExecutionTrack, InteractionMode, PermissionMode, TaskApprovalPolicy,
        TaskSource, TaskSourceKind, TaskSpec,
    };
    use seevon_workspace::CreateTaskInput;

    // 防环路铁律 1：禁止由自主任务事件再派生自主任务，禁止由本人动作或含 [Seevon:...] 回写标记触发
    if event.source_system == "seevon"
        || event.event_type.starts_with("task.")
        || event.is_self_action
        || event.contains_seevon_writeback_marker()
        || event.object_key.trim().is_empty()
    {
        return Ok(false);
    }

    let source_kind = match event.source_system.as_str() {
        "jira" => TaskSourceKind::Jira,
        "gitlab" => TaskSourceKind::Gitlab,
        _ => TaskSourceKind::ApiWebhook,
    };
    let ref_id = event.object_key.clone();

    // 防环路铁律 2：同一外部对象已存在未终结任务时跳过重复创建
    let ref_check = ref_id.clone();
    let has_active_same_source = ctx
        .run_ws(move |ws| {
            let tasks = ws.list_tasks()?;
            Ok(tasks.iter().any(|t| {
                !t.status.is_terminal()
                    && t.spec.source.kind == source_kind
                    && t.spec.source.ref_id.as_deref() == Some(ref_check.as_str())
            }))
        })
        .await?;
    if has_active_same_source {
        return Ok(false);
    }

    // 按事件唯一指纹去重（同一外部对象在既有任务终结后若后续产生全新事件，仍可合法派生新任务）
    let marker = format!("wh:task:{}", event.dedup_key);
    if !ctx
        .run_ws(move |ws| ws.try_claim_once_marker(&marker))
        .await?
    {
        return Ok(false);
    }

    let mode = action.auto_task_mode.as_str();
    let (submit, workflow_id, interaction_mode, plan_required, deliverables) = match mode {
        "draft" => (
            false,
            "fast-thread-v1".to_string(),
            InteractionMode::Plan,
            true,
            vec![DeliverableKind::Summary],
        ),
        "review" => (
            true,
            "code-review-v1".to_string(),
            InteractionMode::Plan,
            false,
            vec![DeliverableKind::Summary, DeliverableKind::Document],
        ),
        _ => (
            true,
            "fast-thread-v1".to_string(),
            InteractionMode::Plan,
            true,
            vec![DeliverableKind::Patch, DeliverableKind::TestReport],
        ),
    };

    let mut spec = TaskSpec {
        source: TaskSource {
            kind: source_kind,
            ref_id: Some(ref_id.clone()),
            ref_title: Some(event.object_title.clone()),
        },
        objective: format!(
            "处理来自 {} 的事项 `{}`（{}）：\n- 触发原因：{}\n- 详情摘要：{}\n请先拉取上下文进行核查并给出结构化方案。",
            event.source_system,
            event.object_key,
            event.object_title,
            event.detail_summary,
            event.detail_text.trim()
        ),
        track: ExecutionTrack::FastThread,
        interaction_mode,
        permission_mode: PermissionMode::Supervised,
        workflow_id,
        context_refs: vec![format!("{}:{}", event.source_system, event.object_key)],
        // 防失控铁律 3：自动触发任务强制要求人工确认交付（delivery_required = true）
        approval: TaskApprovalPolicy {
            plan_required,
            delivery_required: true,
        },
        deliverables,
        ..Default::default()
    };
    if let Some(ref ws_path) = action.auto_task_workspace_path {
        spec.execution.workspace_path = Some(ws_path.clone());
    }
    if let Some(ref target_branch) = event.target_branch {
        spec.execution.target_branch = Some(target_branch.clone());
    }

    let title = format!("[{}] {}", event.object_key, event.object_title);
    ctx.intelligence()
        .create_task(CreateTaskInput {
            title: Some(title),
            spec,
            submit,
        })
        .await?;
    Ok(true)
}

/// 扫描并投递所有到期的 Outbox 记录，返回 `(成功数, 失败/进入重试数)`。
pub async fn deliver_due_outbox(ctx: &Arc<AppContext>) -> Result<(usize, usize)> {
    let _guard = ctx.webhook_dispatch_lock.lock().await;
    let _file = dispatch_guard(ctx)?;
    let now = chrono::Utc::now().timestamp_millis();
    let mut ok_count = 0usize;
    let mut fail_count = 0usize;
    // 每轮只取各端点队首。成功后继续清空本次到期的消息，退避中的端点自动暂停。
    while ok_count + fail_count < 50 {
        let remaining = 50 - ok_count - fail_count;
        let due = ctx
            .run_ws(move |ws| ws.list_due_webhook_deliveries(now, remaining))
            .await?;
        if due.is_empty() {
            break;
        }
        let endpoints = ctx.run_ws(|ws| ws.list_webhook_endpoints()).await?;
        let ep_map: BTreeMap<String, WebhookEndpointRecord> =
            endpoints.into_iter().map(|e| (e.id.clone(), e)).collect();
        let mut jobs = tokio::task::JoinSet::new();
        let permits = Arc::new(tokio::sync::Semaphore::new(4));
        for item in due {
            let Some(ep) = ep_map.get(&item.endpoint_id).cloned() else {
                continue;
            };
            let ctx = ctx.clone();
            let limit = permits.clone();
            jobs.spawn(async move {
                let _slot = limit.acquire().await.expect("local semaphore");
                send_and_record_delivery(&ctx, &ep, &item).await
            });
        }
        if jobs.is_empty() {
            break;
        }
        let mut first_error = None;
        while let Some(job) = jobs.join_next().await {
            match job.map_err(|e| Error::Other(e.to_string())).and_then(|r| r) {
                Ok(true) => ok_count += 1,
                Ok(false) => fail_count += 1,
                Err(e) => {
                    first_error.get_or_insert(e);
                }
            }
        }
        if let Some(error) = first_error {
            return Err(error);
        }
    }
    if ok_count + fail_count == 0 {
        return Ok((0, 0));
    }
    if ok_count + fail_count == 50 {
        ctx.webhook_wake.notify_one();
    }
    let _ = ctx
        .run_ws(|ws| {
            ws.prune_webhook_deliveries(DELIVERY_RETENTION_MS, KEEP_DELIVERIES_PER_ENDPOINT)
        })
        .await;
    ctx.emit_empty(WEBHOOKS_CHANGED_EVENT);
    if fail_count > 0 {
        ctx.emit_empty(ATTENTION_EVENT);
    }
    Ok((ok_count, fail_count))
}

async fn send_and_record_delivery(
    ctx: &AppContext,
    endpoint: &WebhookEndpointRecord,
    deliv: &WebhookDeliveryRecord,
) -> Result<bool> {
    let secrets = ctx.webhook_secrets(&endpoint.id).unwrap_or_default();
    // 飞书加签要求 Body 内的 timestamp 与服务器当前时间差距在容忍窗口内，重试时按最新时间戳重签
    let request_body = if endpoint.payload_format == WebhookPayloadFormat::Feishu
        && let Some(ref sec) = secrets.signing_secret
        && !sec.trim().is_empty()
        && let Ok(mut parsed) = serde_json::from_str::<serde_json::Value>(&deliv.request_body)
        && let Some(obj) = parsed.as_object_mut()
    {
        let now_sec = chrono::Utc::now().timestamp();
        obj.insert(
            "timestamp".into(),
            serde_json::Value::String(now_sec.to_string()),
        );
        obj.insert(
            "sign".into(),
            serde_json::Value::String(crypto::feishu_sign(sec.trim(), now_sec)),
        );
        serde_json::to_string(&parsed).unwrap_or_else(|_| deliv.request_body.clone())
    } else {
        deliv.request_body.clone()
    };

    let outcome = execute_http_post(
        ctx,
        endpoint,
        &secrets,
        &deliv.id,
        &deliv.event_type,
        &request_body,
    )
    .await;

    let deliv_id = deliv.id.clone();
    if let Some(err_msg) = outcome.error {
        let next_attempt_num = deliv.attempt + 1;
        let retry_at = if outcome.retryable && next_attempt_num < deliv.max_attempts {
            let idx = (deliv.attempt as usize).min(RETRY_BACKOFF_SECONDS.len() - 1);
            let delay_ms = RETRY_BACKOFF_SECONDS[idx] * 1000;
            Some(chrono::Utc::now().timestamp_millis() + delay_ms)
        } else {
            None
        };
        let status_code = outcome.http_status;
        let dur = outcome.duration_ms;
        let resp_ex = outcome.response_excerpt;
        ctx.run_ws(move |ws| {
            ws.record_webhook_delivery_failure(
                &deliv_id,
                status_code,
                dur,
                Some(&resp_ex),
                &err_msg,
                retry_at,
            )
        })
        .await?;
        Ok(false)
    } else {
        let status_code = outcome.http_status.unwrap_or(200);
        let dur = outcome.duration_ms;
        let resp_ex = outcome.response_excerpt;
        ctx.run_ws(move |ws| {
            ws.complete_webhook_delivery_success(&deliv_id, status_code, dur, &resp_ex)
        })
        .await?;
        Ok(true)
    }
}

async fn execute_http_post(
    ctx: &AppContext,
    endpoint: &WebhookEndpointRecord,
    secrets: &WebhookEndpointSecrets,
    delivery_id: &str,
    event_type: &str,
    raw_body: &str,
) -> SingleSendOutcome {
    let started = Instant::now();
    let parsed_url = match validate_webhook_url(&endpoint.url) {
        Ok(u) => u,
        Err(e) => {
            return SingleSendOutcome {
                http_status: None,
                duration_ms: 0,
                response_excerpt: String::new(),
                error: Some(e.to_string()),
                retryable: false,
            };
        }
    };

    let now_ms = chrono::Utc::now().timestamp_millis();
    let now_sec = now_ms / 1000;
    let target_url = if endpoint.payload_format == WebhookPayloadFormat::Dingtalk
        && let Some(ref sec) = secrets.signing_secret
        && !sec.trim().is_empty()
    {
        dingtalk_signed_url(&parsed_url, sec.trim(), now_ms)
    } else {
        parsed_url
    };

    let (_, app_proxy) = live_webhook_runtime_config(ctx);
    let proxy_mode = WebhookProxyMode::parse(&endpoint.proxy_mode);
    let timeout = Duration::from_millis(endpoint.timeout_ms.clamp(2_000, 60_000));
    let client = match build_webhook_client_for_url(
        &target_url,
        app_proxy.as_deref(),
        proxy_mode,
        timeout,
    ) {
        Ok(c) => c,
        Err(e) => {
            return SingleSendOutcome {
                http_status: None,
                duration_ms: started.elapsed().as_millis() as u64,
                response_excerpt: String::new(),
                error: Some(e.to_string()),
                retryable: false,
            };
        }
    };

    let mut req = client
        .post(target_url)
        .header(
            reqwest::header::CONTENT_TYPE,
            "application/json; charset=utf-8",
        )
        .header("X-Seevon-Event", event_type)
        .header("X-Seevon-Delivery", delivery_id)
        .header("X-Seevon-Timestamp", now_sec.to_string());

    if let Some(ref sec) = secrets.signing_secret
        && !sec.trim().is_empty()
    {
        let sig = seevon_signature_256(sec.trim(), now_sec, raw_body.as_bytes());
        req = req.header("X-Seevon-Signature-256", sig);
    }

    for (h_name, h_val) in &secrets.secret_headers {
        let name = h_name.trim();
        let val = h_val.trim();
        if !name.is_empty() && !val.is_empty() {
            req = req.header(name, val);
        }
    }

    match req.body(raw_body.to_string()).send().await {
        Ok(resp) => {
            let duration_ms = started.elapsed().as_millis() as u64;
            let status = resp.status();
            let code = status.as_u16();
            let body_text = resp.text().await.unwrap_or_default();
            let excerpt: String = body_text.chars().take(500).collect();

            if status.is_success() {
                // 飞书 / 钉钉 / 企微机器人在业务报错（如签名不匹配 errcode != 0 / code != 0）时仍可能返回 HTTP 200
                if let Some(im_err) =
                    detect_im_bot_payload_error(endpoint.payload_format, &body_text)
                {
                    return SingleSendOutcome {
                        http_status: Some(code),
                        duration_ms,
                        response_excerpt: excerpt,
                        error: Some(im_err),
                        retryable: false,
                    };
                }
                SingleSendOutcome {
                    http_status: Some(code),
                    duration_ms,
                    response_excerpt: excerpt,
                    error: None,
                    retryable: false,
                }
            } else {
                let retryable = status.is_server_error() || code == 408 || code == 429;
                SingleSendOutcome {
                    http_status: Some(code),
                    duration_ms,
                    response_excerpt: excerpt.clone(),
                    error: Some(if excerpt.trim().is_empty() {
                        format!("HTTP {code}")
                    } else {
                        format!("HTTP {code}: {}", excerpt.trim())
                    }),
                    retryable,
                }
            }
        }
        Err(err) => {
            let duration_ms = started.elapsed().as_millis() as u64;
            let seevon_err: Error = err.into();
            SingleSendOutcome {
                http_status: None,
                duration_ms,
                response_excerpt: String::new(),
                error: Some(seevon_err.to_string()),
                retryable: true,
            }
        }
    }
}

fn detect_im_bot_payload_error(format: WebhookPayloadFormat, body_text: &str) -> Option<String> {
    if !matches!(
        format,
        WebhookPayloadFormat::Feishu | WebhookPayloadFormat::Dingtalk | WebhookPayloadFormat::Wecom
    ) {
        return None;
    }
    let parsed: serde_json::Value = serde_json::from_str(body_text.trim()).ok()?;
    for code_field in ["code", "errcode", "StatusCode"] {
        if let Some(code) = parsed.get(code_field).and_then(serde_json::Value::as_i64)
            && code != 0
        {
            let msg = parsed
                .get("msg")
                .or_else(|| parsed.get("errmsg"))
                .or_else(|| parsed.get("StatusMessage"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("机器人接口返回业务错误");
            return Some(format!("平台错误码 {code}: {msg}"));
        }
    }
    None
}

async fn should_yield_to_external_daemon(ctx: &AppContext) -> bool {
    #[cfg(feature = "intelligence")]
    {
        if ctx.is_daemon_host() {
            return false;
        }
        if ctx.is_external_daemon_online() {
            return true;
        }
        crate::ipc::probe_daemon_ipc(&ctx.paths).await.is_some()
    }
    #[cfg(not(feature = "intelligence"))]
    {
        let _ = ctx;
        false
    }
}

/// 启动后台出站 Webhook 定时探测、Outbox 退避重试与（测试版）`TaskEventBus` 实时转发循环。
/// 返回停止信号发送端，宿主优雅退出时发送 `true` 即可立刻终止后台任务。
pub fn spawn_webhook_background_loops(ctx: Arc<AppContext>) -> tokio::sync::watch::Sender<bool> {
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);

    // 1. Outbox 待发与退避重试工作循环（每 10 秒或收到唤醒通知立即投递）
    {
        let outbox_ctx = ctx.clone();
        let mut rx = stop_rx.clone();
        tokio::spawn(async move {
            loop {
                if *rx.borrow() {
                    break;
                }
                if !should_yield_to_external_daemon(&outbox_ctx).await {
                    let _ = deliver_due_outbox(&outbox_ctx).await;
                }
                tokio::select! {
                    changed = rx.changed() => {
                        if changed.is_err() || *rx.borrow() {
                            break;
                        }
                    }
                    _ = outbox_ctx.webhook_wake.notified() => {}
                    _ = tokio::time::sleep(Duration::from_secs(10)) => {}
                }
            }
        });
    }

    // 2. 连接器增量轮询循环（动态遵循 config.webhooks.enabled 与 poll_interval_seconds）
    {
        let poll_ctx = ctx.clone();
        let mut rx = stop_rx.clone();
        tokio::spawn(async move {
            // 启动后短暂延迟 3 秒再做首轮扫描，避开桌面窗口冷启动峰值
            tokio::select! {
                changed = rx.changed() => {
                    if changed.is_err() || *rx.borrow() {
                        return;
                    }
                }
                _ = tokio::time::sleep(Duration::from_secs(3)) => {}
            }

            let mut last_poll_at: Option<Instant> = None;
            loop {
                if *rx.borrow() {
                    break;
                }
                let (settings, _) = live_webhook_runtime_config(&poll_ctx);
                let interval = Duration::from_secs(u64::from(settings.poll_interval_seconds));
                let is_due = last_poll_at.is_none_or(|t| t.elapsed() >= interval);

                if settings.enabled && is_due && !should_yield_to_external_daemon(&poll_ctx).await {
                    last_poll_at = Some(Instant::now());
                    let _ = poll_and_dispatch_now(&poll_ctx).await;
                }

                let sleep_dur = match last_poll_at {
                    Some(t) if settings.enabled => interval
                        .saturating_sub(t.elapsed())
                        .clamp(Duration::from_secs(5), Duration::from_secs(30)),
                    _ => Duration::from_secs(15),
                };

                tokio::select! {
                    changed = rx.changed() => {
                        if changed.is_err() || *rx.borrow() {
                            break;
                        }
                    }
                    _ = poll_ctx.webhook_wake.notified() => {}
                    _ = tokio::time::sleep(sleep_dur) => {}
                }
            }
        });
    }

    // 3. 测试版（intelligence）：先同步完成内存广播通道订阅，再派生异步消费循环，消除启动瞬间竞态丢帧
    #[cfg(feature = "intelligence")]
    {
        let mut bus_rx = ctx.subscribe_task_events();
        let task_ctx = ctx;
        let mut rx = stop_rx;
        // 首次启用只订阅之后的事件，重启则从上次已提交游标继续。
        let _ = task_ctx.workspace.webhook_task_cursor();
        tokio::spawn(async move {
            loop {
                if *rx.borrow() {
                    break;
                }
                if !should_yield_to_external_daemon(&task_ctx).await
                    && matches!(replay_task_events(&task_ctx, &rx).await, Ok(true))
                {
                    continue;
                }
                // 广播只作唤醒，历史、丢帧和重连统一通过 SQLite 补拉。
                tokio::select! {
                    _ = rx.changed() => break,
                    recv = bus_rx.recv() => {
                        if matches!(recv,Err(tokio::sync::broadcast::error::RecvError::Closed)) {break;}
                        for _ in 0..1024 { if bus_rx.try_recv().is_err() {break;} }
                    }
                    _ = tokio::time::sleep(Duration::from_secs(5))=>()
                }
            }
        });
    }

    stop_tx
}

/// 逐批补齐持久化事件。仅在端点入队成功后推进游标，出错时下一轮从已确认位置继续。
#[cfg(feature = "intelligence")]
async fn replay_task_events(
    ctx: &Arc<AppContext>,
    stop: &tokio::sync::watch::Receiver<bool>,
) -> Result<bool> {
    const PAGE: usize = 256;
    let batch = ctx
        .run_ws(|ws| {
            let cursor = ws.webhook_task_cursor()?;
            ws.list_task_events(None, cursor, PAGE)
        })
        .await?;
    let enabled = live_webhook_runtime_config(ctx).0.enabled;
    let mut pending = None;
    for env in &batch {
        if *stop.borrow() {
            return Ok(false);
        }
        if enabled
            && env.event_type == "task.state.changed"
            && let Some(event) = sources::map_task_event_envelope(ctx, env).await?
        {
            route_with_cursor(ctx, &event, Some((env.seq, env.timestamp))).await?;
            pending = None;
        } else {
            pending = Some(env.seq);
        }
    }
    if let Some(seq) = pending {
        ctx.run_ws(move |ws| ws.enqueue_task_deliveries(seq, vec![]))
            .await?;
    }
    Ok(batch.len() == PAGE)
}
