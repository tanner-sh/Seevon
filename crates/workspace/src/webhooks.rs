//! 出站 Webhook 端点配置、持久化投递重试队列（Outbox）与连接器增量快照存储。
//!
//! 所有数据仅保存在本机 `workspace.db`（Schema v4+），严禁纳入 `Seevon/v1/` 跨设备文件夹同步；
//! 签名密钥与自定义鉴权请求头值物理隔离保存在系统钥匙串（`credentials:webhook:<id>`）或 `0600` 私有凭据文件中。

use rusqlite::{Connection, OptionalExtension, Row, params};
use seevon_core::{Error, Result};
use serde::{Deserialize, Serialize};

use crate::{Db, Todo, TodoInput, Workspace, new_id, now_ms};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebhookPayloadFormat {
    #[default]
    Json,
    Feishu,
    Dingtalk,
    Wecom,
    Slack,
    CustomTemplate,
}

impl WebhookPayloadFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Feishu => "feishu",
            Self::Dingtalk => "dingtalk",
            Self::Wecom => "wecom",
            Self::Slack => "slack",
            Self::CustomTemplate => "custom_template",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "feishu" | "lark" => Self::Feishu,
            "dingtalk" | "dingding" => Self::Dingtalk,
            "wecom" | "wework" | "wxwork" => Self::Wecom,
            "slack" => Self::Slack,
            "custom_template" | "custom" | "template" => Self::CustomTemplate,
            _ => Self::Json,
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_auto_task_mode() -> String {
    "plan".into()
}

/// 事件过滤条件。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WebhookFilters {
    /// 限定项目范围：匹配 Jira 项目 Key（如 `AUTH`）、GitLab 仓库路径或前缀（如 `team/core` 或 `team/`）或 Wiki 空间 Key。为空表示不过滤。
    pub projects: Vec<String>,
    /// 标题或摘要需包含的任一关键词（大小写不敏感）。为空表示不过滤。
    pub keywords: Vec<String>,
    /// 是否忽略当前登录用户本人触发的动作（默认开启，防止自身评论或提交反向刷屏与自触发环路）。
    #[serde(default = "default_true")]
    pub ignore_self_actions: bool,
}

impl Default for WebhookFilters {
    fn default() -> Self {
        Self {
            projects: Vec::new(),
            keywords: Vec::new(),
            ignore_self_actions: true,
        }
    }
}

impl WebhookFilters {
    pub fn normalized(mut self) -> Self {
        self.projects = clean_list(self.projects);
        self.keywords = clean_list(self.keywords);
        self
    }
}

/// 命中规则时可选执行的本机附加动作（与 `stable`/`beta` 共享无损 JSON 结构）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WebhookLocalAction {
    /// 自动按 `(ref_system, ref_key)` 幂等创建或更新未完成待办。
    pub auto_create_todo: bool,
    /// 自动创建关联自主任务（仅在 `intelligence` 特性构建的测试版运行时生效；正式版忽略执行但无损保留配置）。
    pub auto_create_task: bool,
    /// 自动创建任务的启动安全级别：`plan`（默认：只读规划并在方案审批卡暂停） | `draft`（仅存草稿） | `review`（只读代码审查模板）。
    #[serde(default = "default_auto_task_mode")]
    pub auto_task_mode: String,
    /// 自动创建任务绑定的本地代码工作区目录（可选）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_task_workspace_path: Option<String>,
}

impl Default for WebhookLocalAction {
    fn default() -> Self {
        Self {
            auto_create_todo: false,
            auto_create_task: false,
            auto_task_mode: default_auto_task_mode(),
            auto_task_workspace_path: None,
        }
    }
}

impl WebhookLocalAction {
    pub fn normalized(mut self) -> Self {
        self.auto_task_mode = match self.auto_task_mode.trim().to_ascii_lowercase().as_str() {
            "draft" => "draft".into(),
            "review" => "review".into(),
            _ => "plan".into(),
        };
        self.auto_task_workspace_path = self
            .auto_task_workspace_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookEndpointRecord {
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
    pub consecutive_failures: u32,
    pub last_status_at: Option<i64>,
    pub last_error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SaveWebhookEndpointRecordInput {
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
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebhookDeliveryStatus {
    #[default]
    Pending,
    Retrying,
    Delivered,
    Failed,
}

impl WebhookDeliveryStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Retrying => "retrying",
            Self::Delivered => "delivered",
            Self::Failed => "failed",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "retrying" => Self::Retrying,
            "delivered" => Self::Delivered,
            "failed" => Self::Failed,
            _ => Self::Pending,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookDeliveryRecord {
    pub id: String,
    pub endpoint_id: String,
    pub endpoint_name: String,
    pub dedup_key: String,
    pub event_type: String,
    pub object_key: String,
    pub title: String,
    pub request_body: String,
    pub status: WebhookDeliveryStatus,
    pub attempt: u32,
    pub max_attempts: u32,
    pub next_retry_at: i64,
    pub http_status: Option<u16>,
    pub duration_ms: Option<u64>,
    pub response_excerpt: Option<String>,
    pub error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug)]
pub struct EnqueueWebhookDeliveryInput {
    pub id: Option<String>,
    pub endpoint_id: String,
    pub dedup_key: String,
    pub event_type: String,
    pub object_key: String,
    pub title: String,
    pub request_body: String,
    pub max_attempts: u32,
    pub due_at: i64,
}

const ENDPOINT_COLUMNS: &str = "id, name, url, enabled, payload_format, custom_template, events_json, filters_json, local_action_json, proxy_mode, timeout_ms, max_retries, consecutive_failures, last_status_at, last_error, created_at, updated_at";

const DELIVERY_JOIN_SELECT: &str = "
SELECT
    d.id, d.endpoint_id, COALESCE(e.name, '') AS endpoint_name,
    d.dedup_key, d.event_type, d.object_key, d.title, d.request_body,
    d.status, d.attempt, d.max_attempts, d.next_retry_at,
    d.http_status, d.duration_ms, d.response_excerpt, d.error,
    d.created_at, d.updated_at
FROM webhook_deliveries d
LEFT JOIN webhook_endpoints e ON e.id = d.endpoint_id
";

fn clean_list(items: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for item in items {
        let trimmed = item.trim().to_string();
        if !trimmed.is_empty() && !out.contains(&trimmed) {
            out.push(trimmed);
        }
    }
    out
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((idx, _)) => format!("{}…", &text[..idx]),
        None => text.to_string(),
    }
}

fn endpoint_from_row(row: &Row<'_>) -> rusqlite::Result<WebhookEndpointRecord> {
    let format_raw: String = row.get(4)?;
    let events_raw: String = row.get(6)?;
    let filters_raw: String = row.get(7)?;
    let local_raw: String = row.get(8)?;
    Ok(WebhookEndpointRecord {
        id: row.get(0)?,
        name: row.get(1)?,
        url: row.get(2)?,
        enabled: row.get::<_, i64>(3)? != 0,
        payload_format: WebhookPayloadFormat::parse(&format_raw),
        custom_template: row.get(5)?,
        events: serde_json::from_str(&events_raw).unwrap_or_default(),
        filters: serde_json::from_str::<WebhookFilters>(&filters_raw)
            .unwrap_or_default()
            .normalized(),
        local_action: serde_json::from_str::<WebhookLocalAction>(&local_raw)
            .unwrap_or_default()
            .normalized(),
        proxy_mode: row.get(9)?,
        timeout_ms: row.get::<_, i64>(10)?.max(2000) as u64,
        max_retries: row.get::<_, i64>(11)?.clamp(0, 8) as u32,
        consecutive_failures: row.get::<_, i64>(12)?.max(0) as u32,
        last_status_at: row.get(13)?,
        last_error: row.get(14)?,
        created_at: row.get(15)?,
        updated_at: row.get(16)?,
    })
}

fn delivery_from_row(row: &Row<'_>) -> rusqlite::Result<WebhookDeliveryRecord> {
    let status_raw: String = row.get(8)?;
    Ok(WebhookDeliveryRecord {
        id: row.get(0)?,
        endpoint_id: row.get(1)?,
        endpoint_name: row.get(2)?,
        dedup_key: row.get(3)?,
        event_type: row.get(4)?,
        object_key: row.get(5)?,
        title: row.get(6)?,
        request_body: row.get(7)?,
        status: WebhookDeliveryStatus::parse(&status_raw),
        attempt: row.get::<_, i64>(9)?.max(0) as u32,
        max_attempts: row.get::<_, i64>(10)?.max(1) as u32,
        next_retry_at: row.get(11)?,
        http_status: row.get::<_, Option<i64>>(12)?.map(|c| c as u16),
        duration_ms: row.get::<_, Option<i64>>(13)?.map(|d| d.max(0) as u64),
        response_excerpt: row.get(14)?,
        error: row.get(15)?,
        created_at: row.get(16)?,
        updated_at: row.get(17)?,
    })
}

fn load_endpoint(conn: &Connection, id: &str) -> Result<Option<WebhookEndpointRecord>> {
    conn.query_row(
        &format!("SELECT {ENDPOINT_COLUMNS} FROM webhook_endpoints WHERE id = ?1"),
        params![id],
        endpoint_from_row,
    )
    .optional()
    .db()
}

fn load_delivery(conn: &Connection, id: &str) -> Result<Option<WebhookDeliveryRecord>> {
    conn.query_row(
        &format!("{DELIVERY_JOIN_SELECT} WHERE d.id = ?1"),
        params![id],
        delivery_from_row,
    )
    .optional()
    .db()
}

impl Workspace {
    pub fn list_webhook_endpoints(&self) -> Result<Vec<WebhookEndpointRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {ENDPOINT_COLUMNS} FROM webhook_endpoints ORDER BY created_at ASC"
            ))
            .db()?;
        stmt.query_map([], endpoint_from_row)
            .db()?
            .collect::<rusqlite::Result<Vec<_>>>()
            .db()
    }

    pub fn get_webhook_endpoint(&self, id: &str) -> Result<Option<WebhookEndpointRecord>> {
        let conn = self.conn.lock().unwrap();
        load_endpoint(&conn, id)
    }

    pub fn save_webhook_endpoint(
        &self,
        input: SaveWebhookEndpointRecordInput,
    ) -> Result<WebhookEndpointRecord> {
        let name = input.name.trim().to_string();
        if name.is_empty() {
            return Err(Error::Other("Webhook 名称不能为空".into()));
        }
        let parsed_url = seevon_core::http::validate_webhook_url(&input.url)?;
        let normalized_url = parsed_url.to_string();
        if input.payload_format == WebhookPayloadFormat::CustomTemplate
            && input
                .custom_template
                .as_deref()
                .is_none_or(|t| t.trim().is_empty())
        {
            return Err(Error::Other(
                "选择自定义模板格式时，模板内容不能为空".into(),
            ));
        }

        let events = clean_list(input.events);
        let filters = input.filters.normalized();
        let local_action = input.local_action.normalized();
        let proxy_mode = seevon_core::http::WebhookProxyMode::parse(&input.proxy_mode)
            .as_str()
            .to_string();
        let timeout_ms = input.timeout_ms.unwrap_or(10_000).clamp(2_000, 60_000);
        let max_retries = input.max_retries.unwrap_or(4).clamp(0, 8);
        let custom_template = input
            .custom_template
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction().db()?;
        let existing = match input.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(id) => load_endpoint(&tx, id)?,
            None => None,
        };
        let now = now_ms();
        let id = match (
            &existing,
            input.id.as_deref().map(str::trim).filter(|s| !s.is_empty()),
        ) {
            (Some(old), _) => old.id.clone(),
            (None, Some(custom_id)) => {
                if !super::sync::safe_id(custom_id) {
                    return Err(Error::Other(format!("非法的 Webhook ID：{custom_id}")));
                }
                custom_id.to_string()
            }
            (None, None) => new_id(),
        };
        let created_at = existing.as_ref().map_or(now, |e| e.created_at);
        // 重新启用或修改 URL 时自动归零连续失败计数，立即解除历史告警态
        let reset_health = existing
            .as_ref()
            .is_none_or(|old| old.url != normalized_url || (!old.enabled && input.enabled));
        let consecutive_failures = if reset_health {
            0
        } else {
            existing.as_ref().map_or(0, |e| e.consecutive_failures)
        };
        let last_status_at = existing.as_ref().and_then(|e| e.last_status_at);
        let last_error = if reset_health {
            None
        } else {
            existing.as_ref().and_then(|e| e.last_error.clone())
        };

        tx.execute(
            "INSERT INTO webhook_endpoints (
                id, name, url, enabled, payload_format, custom_template,
                events_json, filters_json, local_action_json, headers_meta_json,
                proxy_mode, timeout_ms, max_retries, consecutive_failures,
                last_status_at, last_error, created_at, updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, '[]', ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
            ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                url = excluded.url,
                enabled = excluded.enabled,
                payload_format = excluded.payload_format,
                custom_template = excluded.custom_template,
                events_json = excluded.events_json,
                filters_json = excluded.filters_json,
                local_action_json = excluded.local_action_json,
                proxy_mode = excluded.proxy_mode,
                timeout_ms = excluded.timeout_ms,
                max_retries = excluded.max_retries,
                consecutive_failures = excluded.consecutive_failures,
                last_status_at = excluded.last_status_at,
                last_error = excluded.last_error,
                updated_at = excluded.updated_at",
            params![
                id,
                name,
                normalized_url,
                i64::from(input.enabled),
                input.payload_format.as_str(),
                custom_template,
                serde_json::to_string(&events)?,
                serde_json::to_string(&filters)?,
                serde_json::to_string(&local_action)?,
                proxy_mode,
                timeout_ms as i64,
                max_retries as i64,
                consecutive_failures as i64,
                last_status_at,
                last_error,
                created_at,
                now,
            ],
        )
        .db()?;
        let saved =
            load_endpoint(&tx, &id)?.ok_or_else(|| Error::Other("保存 Webhook 端点失败".into()))?;
        tx.commit().db()?;
        Ok(saved)
    }

    pub fn delete_webhook_endpoint(&self, id: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let affected = conn
            .execute("DELETE FROM webhook_endpoints WHERE id = ?1", params![id])
            .db()?;
        Ok(affected > 0)
    }

    /// 原子幂等入队一条出站投递任务：若 `(endpoint_id, dedup_key)` 已存在则返回 `Ok(None)`，绝不重复入队。
    pub fn enqueue_webhook_delivery(
        &self,
        input: EnqueueWebhookDeliveryInput,
    ) -> Result<Option<WebhookDeliveryRecord>> {
        let conn = self.conn.lock().unwrap();
        Self::insert_delivery(&conn, input)
    }

    /// 仅首次订阅时从当前尾部开始，已有游标在重启和恢复后继续使用。
    pub fn webhook_task_cursor(&self) -> Result<u64> {
        let conn = self.conn.lock().unwrap();
        let current = || {
            conn.query_row(
                "SELECT CAST(value AS INTEGER) FROM meta WHERE key='webhook_task_seq'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .optional()
            .db()
        };
        if let Some(seq) = current()? {
            return Ok(seq.max(0) as u64);
        }
        conn.execute("INSERT OR IGNORE INTO meta(key,value) SELECT 'webhook_task_seq',coalesce(max(seq),0) FROM task_events",[]).db()?;
        Ok(current()?.unwrap_or(0).max(0) as u64)
    }

    /// 任务事件与所有端点入队原子提交。重复消费由端点去重键和单调游标保护。
    pub fn enqueue_task_deliveries(
        &self,
        seq: u64,
        inputs: Vec<EnqueueWebhookDeliveryInput>,
    ) -> Result<usize> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction().db()?;
        let updated=tx.execute("INSERT INTO meta(key,value) VALUES('webhook_task_seq',?1)
            ON CONFLICT(key) DO UPDATE SET value=excluded.value WHERE CAST(meta.value AS INTEGER) < CAST(excluded.value AS INTEGER)",[seq.to_string()]).db()?;
        let mut count = 0;
        if updated > 0 {
            for input in inputs {
                count += usize::from(Self::insert_delivery(&tx, input)?.is_some());
            }
        }
        tx.commit().db()?;
        Ok(count)
    }

    fn insert_delivery(
        conn: &Connection,
        input: EnqueueWebhookDeliveryInput,
    ) -> Result<Option<WebhookDeliveryRecord>> {
        let id = input
            .id
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(new_id);
        let now = now_ms();
        let inserted = conn
            .execute(
                "INSERT OR IGNORE INTO webhook_deliveries (
                    id, endpoint_id, dedup_key, event_type, object_key, title,
                    request_body, status, attempt, max_attempts, next_retry_at,
                    created_at, updated_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'pending', 0, ?8, ?9, ?10, ?10)",
                params![
                    id,
                    input.endpoint_id,
                    input.dedup_key,
                    input.event_type,
                    input.object_key,
                    truncate_chars(&input.title, 240),
                    input.request_body,
                    input.max_attempts.max(1) as i64,
                    input.due_at,
                    now,
                ],
            )
            .db()?;
        if inserted == 0 {
            return Ok(None);
        }
        load_delivery(conn, &id)
    }

    /// 每个端点只返回最早入队且未完成的记录。队首退避时后续记录等待。
    pub fn list_due_webhook_deliveries(
        &self,
        now: i64,
        limit: usize,
    ) -> Result<Vec<WebhookDeliveryRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(&format!(
                "{DELIVERY_JOIN_SELECT}
                 WHERE d.rowid IN (
                    SELECT (SELECT q.rowid FROM webhook_deliveries q
                            WHERE q.endpoint_id=ep.id AND q.status IN ('pending', 'retrying')
                            ORDER BY q.rowid LIMIT 1)
                    FROM webhook_endpoints ep WHERE ep.enabled=1
                 ) AND d.next_retry_at <= ?1
                 ORDER BY d.next_retry_at ASC, d.created_at ASC
                 LIMIT ?2"
            ))
            .db()?;
        stmt.query_map(params![now, limit.max(1) as i64], delivery_from_row)
            .db()?
            .collect::<rusqlite::Result<Vec<_>>>()
            .db()
    }

    pub fn get_webhook_delivery(&self, id: &str) -> Result<Option<WebhookDeliveryRecord>> {
        let conn = self.conn.lock().unwrap();
        load_delivery(&conn, id)
    }

    pub fn list_webhook_deliveries(
        &self,
        endpoint_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<WebhookDeliveryRecord>> {
        let conn = self.conn.lock().unwrap();
        let cap = limit.clamp(1, 200) as i64;
        if let Some(ep_id) = endpoint_id.map(str::trim).filter(|s| !s.is_empty()) {
            let mut stmt = conn
                .prepare(&format!(
                    "{DELIVERY_JOIN_SELECT}
                     WHERE d.endpoint_id = ?1
                     ORDER BY d.created_at DESC
                     LIMIT ?2"
                ))
                .db()?;
            stmt.query_map(params![ep_id, cap], delivery_from_row)
                .db()?
                .collect::<rusqlite::Result<Vec<_>>>()
                .db()
        } else {
            let mut stmt = conn
                .prepare(&format!(
                    "{DELIVERY_JOIN_SELECT}
                     ORDER BY d.created_at DESC
                     LIMIT ?1"
                ))
                .db()?;
            stmt.query_map(params![cap], delivery_from_row)
                .db()?
                .collect::<rusqlite::Result<Vec<_>>>()
                .db()
        }
    }

    pub fn complete_webhook_delivery_success(
        &self,
        id: &str,
        http_status: u16,
        duration_ms: u64,
        response_excerpt: &str,
    ) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction().db()?;
        let now = now_ms();
        let ep_id: Option<String> = tx
            .query_row(
                "SELECT endpoint_id FROM webhook_deliveries WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()
            .db()?;
        tx.execute(
            "UPDATE webhook_deliveries
             SET status = 'delivered',
                 attempt = attempt + 1,
                 http_status = ?2,
                 duration_ms = ?3,
                 response_excerpt = ?4,
                 error = NULL,
                 updated_at = ?5
             WHERE id = ?1",
            params![
                id,
                i64::from(http_status),
                duration_ms as i64,
                truncate_chars(response_excerpt.trim(), 500),
                now,
            ],
        )
        .db()?;
        if let Some(endpoint_id) = ep_id {
            tx.execute(
                "UPDATE webhook_endpoints
                 SET consecutive_failures = 0,
                     last_status_at = ?2,
                     last_error = NULL
                 WHERE id = ?1",
                params![endpoint_id, now],
            )
            .db()?;
        }
        tx.commit().db()?;
        Ok(())
    }

    pub fn record_webhook_delivery_failure(
        &self,
        id: &str,
        http_status: Option<u16>,
        duration_ms: u64,
        response_excerpt: Option<&str>,
        error: &str,
        retry_at: Option<i64>,
    ) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction().db()?;
        let now = now_ms();
        let ep_id: Option<String> = tx
            .query_row(
                "SELECT endpoint_id FROM webhook_deliveries WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()
            .db()?;
        let next_status = if retry_at.is_some() {
            "retrying"
        } else {
            "failed"
        };
        let next_due = retry_at.unwrap_or(now);
        let clean_err = truncate_chars(error.trim(), 500);
        let clean_resp = response_excerpt.map(|s| truncate_chars(s.trim(), 500));
        tx.execute(
            "UPDATE webhook_deliveries
             SET status = ?2,
                 attempt = attempt + 1,
                 next_retry_at = ?3,
                 http_status = ?4,
                 duration_ms = ?5,
                 response_excerpt = ?6,
                 error = ?7,
                 updated_at = ?8
             WHERE id = ?1",
            params![
                id,
                next_status,
                next_due,
                http_status.map(i64::from),
                duration_ms as i64,
                clean_resp,
                clean_err,
                now,
            ],
        )
        .db()?;
        if let Some(endpoint_id) = ep_id {
            tx.execute(
                "UPDATE webhook_endpoints
                 SET consecutive_failures = consecutive_failures + 1,
                     last_status_at = ?2,
                     last_error = ?3
                 WHERE id = ?1",
                params![endpoint_id, now, clean_err],
            )
            .db()?;
        }
        tx.commit().db()?;
        Ok(())
    }

    /// 手动重置某条投递记录以供立即重放（`seevon webhook retry` 或界面点击「重试」）。
    pub fn reset_webhook_delivery_for_retry(&self, id: &str) -> Result<WebhookDeliveryRecord> {
        let conn = self.conn.lock().unwrap();
        let blocked: bool = conn.query_row("SELECT EXISTS(
            SELECT 1 FROM webhook_deliveries d JOIN webhook_deliveries q ON q.endpoint_id=d.endpoint_id
            WHERE d.id=?1 AND q.rowid<d.rowid AND q.status IN ('pending','retrying'))",
            [id], |row| row.get(0)).db()?;
        if blocked {
            return Err(Error::Conflict(
                "该端点有更早的投递尚未完成，请先处理队首记录".into(),
            ));
        }
        let now = now_ms();
        let updated = conn
            .execute(
                "UPDATE webhook_deliveries
                 SET status = 'pending',
                     max_attempts = CASE WHEN attempt >= max_attempts THEN attempt + 1 ELSE max_attempts END,
                     next_retry_at = ?2,
                     error = NULL,
                     updated_at = ?2
                 WHERE id = ?1",
                params![id, now],
            )
            .db()?;
        if updated == 0 {
            return Err(Error::Other(format!("投递记录不存在：{id}")));
        }
        load_delivery(&conn, id)?.ok_or_else(|| Error::Other(format!("投递记录不存在：{id}")))
    }

    /// 定期回收过期或超量的已完成/失败投递记录，防止本地 SQLite 无界增长。
    pub fn prune_webhook_deliveries(
        &self,
        max_age_ms: i64,
        keep_per_endpoint: usize,
    ) -> Result<usize> {
        let conn = self.conn.lock().unwrap();
        let cutoff = now_ms().saturating_sub(max_age_ms.max(86_400_000));
        let mut removed = conn
            .execute(
                "DELETE FROM webhook_deliveries
                 WHERE status IN ('delivered', 'failed') AND updated_at < ?1",
                params![cutoff],
            )
            .db()?;
        let keep = keep_per_endpoint.max(50) as i64;
        let endpoint_ids: Vec<String> = {
            let mut stmt = conn.prepare("SELECT id FROM webhook_endpoints").db()?;
            stmt.query_map([], |r| r.get(0))
                .db()?
                .collect::<rusqlite::Result<Vec<_>>>()
                .db()?
        };
        for ep_id in endpoint_ids {
            removed += conn
                .execute(
                    "DELETE FROM webhook_deliveries
                     WHERE endpoint_id = ?1
                       AND status IN ('delivered', 'failed')
                       AND id NOT IN (
                           SELECT id FROM webhook_deliveries
                           WHERE endpoint_id = ?1
                           ORDER BY created_at DESC
                           LIMIT ?2
                       )",
                    params![ep_id, keep],
                )
                .db()?;
        }
        Ok(removed)
    }

    pub fn get_webhook_source_state(&self, scope_key: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT state_json FROM webhook_source_state WHERE scope_key = ?1",
            params![scope_key],
            |r| r.get(0),
        )
        .optional()
        .db()
    }

    pub fn set_webhook_source_state(&self, scope_key: &str, state_json: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO webhook_source_state (scope_key, state_json, updated_at)
             VALUES (?1, ?2, ?3)",
            params![scope_key, state_json, now_ms()],
        )
        .db()?;
        Ok(())
    }

    /// 规则联动：按 `(ref_system, ref_key)` 幂等创建未完成待办；若已有未完成关联待办则直接返回 `(existing, false)`。
    pub fn ensure_todo_for_external_event(
        &self,
        ref_system: &str,
        ref_key: &str,
        title: &str,
        notes: &str,
        due: Option<String>,
    ) -> Result<(Todo, bool)> {
        let sys = ref_system.trim();
        let key = ref_key.trim();
        for existing in self.todos()? {
            if !existing.done
                && existing.ref_system.as_deref() == Some(sys)
                && existing.ref_key.as_deref() == Some(key)
            {
                return Ok((existing, false));
            }
        }
        let created = self.save_todo(TodoInput {
            title: title.trim().to_string(),
            notes: notes.trim().to_string(),
            markdown_notes: Some(true),
            due,
            ref_system: (!sys.is_empty()).then(|| sys.to_string()),
            ref_key: (!key.is_empty()).then(|| key.to_string()),
            ref_title: Some(title.trim().to_string()),
            ..Default::default()
        })?;
        Ok((created, true))
    }

    /// 记录一次幂等动作指纹（复用 `fired_alerts` 原子主键防并发宿主对同一事件重复触发本机动作）。
    pub fn try_claim_once_marker(&self, marker_key: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let inserted = conn
            .execute(
                "INSERT OR IGNORE INTO fired_alerts (id, at) VALUES (?1, ?2)",
                params![marker_key, now_ms()],
            )
            .db()?;
        Ok(inserted > 0)
    }
}
