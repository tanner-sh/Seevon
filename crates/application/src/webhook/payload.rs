//! 归一化事件模型、规则过滤匹配器与多平台 Payload 渲染器（标准 JSON、飞书、钉钉、企业微信、Slack、安全自定义模板）。

use seevon_core::{Error, Result};
use seevon_workspace::{WebhookEndpointRecord, WebhookPayloadFormat};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::webhook::crypto::feishu_sign;

/// 暴露给桌面设置页与 CLI 的可订阅事件元数据目录（测试版自动包含 `task.*`，正式版编译期物理剔除）。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookEventCatalogItem {
    pub event_type: String,
    pub group: String,
    pub label: String,
    pub description: String,
}

pub fn event_catalog() -> Vec<WebhookEventCatalogItem> {
    #[allow(unused_mut)]
    let mut items = vec![
        WebhookEventCatalogItem {
            event_type: "jira.issue.assigned".into(),
            group: "Jira".into(),
            label: "问题指派给我".into(),
            description: "新指派或转交给我负责的 Jira 问题".into(),
        },
        WebhookEventCatalogItem {
            event_type: "jira.issue.mentioned".into(),
            group: "Jira".into(),
            label: "在问题中提到我".into(),
            description: "Jira 问题描述或评论中 @ 提到当前账号".into(),
        },
        WebhookEventCatalogItem {
            event_type: "jira.issue.commented".into(),
            group: "Jira".into(),
            label: "关联问题新评论".into(),
            description: "我负责、报告或关注的问题收到新评论".into(),
        },
        WebhookEventCatalogItem {
            event_type: "jira.issue.status_changed".into(),
            group: "Jira".into(),
            label: "问题状态流转".into(),
            description: "关联 Jira 问题发生工作流状态变更".into(),
        },
        WebhookEventCatalogItem {
            event_type: "jira.issue.created".into(),
            group: "Jira".into(),
            label: "新建关联问题".into(),
            description: "动态监控范围内新创建的 Jira 问题".into(),
        },
        WebhookEventCatalogItem {
            event_type: "jira.issue.due_alert".into(),
            group: "Jira".into(),
            label: "到期与逾期提醒".into(),
            description: "我未解决的 Jira 问题进入今天到期或已逾期（按天去重）".into(),
        },
        WebhookEventCatalogItem {
            event_type: "gitlab.mr.review_requested".into(),
            group: "GitLab 合并请求".into(),
            label: "新增待我审核的 MR".into(),
            description: "新将我添加为 Reviewer 或 Assignee 的开启状态合并请求".into(),
        },
        WebhookEventCatalogItem {
            event_type: "gitlab.mr.updated_commits".into(),
            group: "GitLab 合并请求".into(),
            label: "待审 MR 推送新提交".into(),
            description: "待我审核的合并请求源分支 HEAD SHA 发生更新".into(),
        },
        WebhookEventCatalogItem {
            event_type: "gitlab.mr.commented".into(),
            group: "GitLab 合并请求".into(),
            label: "MR 新增评审讨论".into(),
            description: "我发起或参与审核的 MR 收到新讨论评论".into(),
        },
        WebhookEventCatalogItem {
            event_type: "gitlab.mr.approved".into(),
            group: "GitLab 合并请求".into(),
            label: "我的 MR 获得批准".into(),
            description: "我发起的合并请求收到新的批准（Approve）".into(),
        },
        WebhookEventCatalogItem {
            event_type: "gitlab.mr.pipeline_failed".into(),
            group: "GitLab 合并请求".into(),
            label: "我的 MR 流水线失败".into(),
            description: "我发起的合并请求最新 Head Pipeline 状态变为 failed".into(),
        },
        WebhookEventCatalogItem {
            event_type: "gitlab.mr.state_changed".into(),
            group: "GitLab 合并请求".into(),
            label: "MR 已合并或关闭".into(),
            description: "跟踪中的合并请求状态变为 merged 或 closed".into(),
        },
        WebhookEventCatalogItem {
            event_type: "wiki.page.mentioned".into(),
            group: "Confluence / Wiki".into(),
            label: "Wiki 提到我".into(),
            description: "Confluence 页面或评论中提到当前账号".into(),
        },
        WebhookEventCatalogItem {
            event_type: "wiki.page.commented".into(),
            group: "Confluence / Wiki".into(),
            label: "Wiki 页面新评论".into(),
            description: "关注的 Confluence 页面收到新评论".into(),
        },
        WebhookEventCatalogItem {
            event_type: "wiki.page.task_assigned".into(),
            group: "Confluence / Wiki".into(),
            label: "Wiki 内联任务指派".into(),
            description: "Confluence 页面内给我分配了待办任务".into(),
        },
        WebhookEventCatalogItem {
            event_type: "wiki.page.shared".into(),
            group: "Confluence / Wiki".into(),
            label: "Wiki 页面分享".into(),
            description: "他人向我分享了 Confluence 页面".into(),
        },
        WebhookEventCatalogItem {
            event_type: "wiki.page.edited".into(),
            group: "Confluence / Wiki".into(),
            label: "关注页面版本更新".into(),
            description: "关注的 Confluence 页面产生新修订版（自动排除静默页）".into(),
        },
    ];

    #[cfg(feature = "intelligence")]
    {
        items.extend([
            WebhookEventCatalogItem {
                event_type: "task.awaiting_approval".into(),
                group: "智能工作".into(),
                label: "任务等待审批".into(),
                description: "方案提案、动态越界权限或交付请求需要人工确认".into(),
            },
            WebhookEventCatalogItem {
                event_type: "task.needs_input".into(),
                group: "智能工作".into(),
                label: "任务等待补充信息".into(),
                description: "Agent 发起结构化澄清提问，等待回答后继续".into(),
            },
            WebhookEventCatalogItem {
                event_type: "task.verifying".into(),
                group: "智能工作".into(),
                label: "任务待确认验收".into(),
                description: "已生成候选修改并进入 D-10 独立验收阶段".into(),
            },
            WebhookEventCatalogItem {
                event_type: "task.delivered".into(),
                group: "智能工作".into(),
                label: "任务已完成交付".into(),
                description: "全部必选独立验收通过且交付物已确认落地".into(),
            },
            WebhookEventCatalogItem {
                event_type: "task.failed".into(),
                group: "智能工作".into(),
                label: "任务执行失败".into(),
                description: "执行或独立验收失败，需重试或人工接管".into(),
            },
        ]);
    }

    items
}

/// 统一内部归一化事件信封。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NormalizedWebhookEvent {
    /// 用于 `(endpoint_id, dedup_key)` 幂等去重的稳定事件指纹。
    pub dedup_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_event_seq: Option<u64>,
    pub event_type: String,
    pub occurred_at: String,
    pub source_system: String,
    pub source_base_url: String,
    pub actor_username: String,
    pub actor_display_name: String,
    pub is_self_action: bool,
    pub object_kind: String,
    pub object_id: String,
    pub object_key: String,
    pub object_title: String,
    pub object_url: String,
    pub project: String,
    pub state: String,
    pub source_branch: Option<String>,
    pub target_branch: Option<String>,
    pub due_date: Option<String>,
    pub untrusted_external: bool,
    pub detail_summary: String,
    pub detail_text: String,
    pub cli_context_command: Option<String>,
    pub mcp_tool: Option<String>,
    pub mcp_arguments: Option<Value>,
}

impl NormalizedWebhookEvent {
    /// 生成用于连通性测试的模拟事件（支持默认 Ping 或模拟 Jira / GitLab MR 事件）。
    pub fn sample_for_test(sample_event_type: Option<&str>) -> Self {
        let now = chrono::Local::now().fixed_offset().to_rfc3339();
        let et = sample_event_type
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("seevon.webhook.ping");
        if et.starts_with("gitlab.mr.") {
            Self {
                task_event_seq: None,
                dedup_key: format!("test:{et}:{}", uuid::Uuid::new_v4()),
                event_type: et.to_string(),
                occurred_at: now,
                source_system: "gitlab".into(),
                source_base_url: "https://gitlab.example.com".into(),
                actor_username: "alice".into(),
                actor_display_name: "Alice Zhang".into(),
                is_self_action: false,
                object_kind: "merge_request".into(),
                object_id: "101:42".into(),
                object_key: "team/core!42".into(),
                object_title: "feat(auth): 增加滑动窗口限流与单测（Seevon Webhook 测试）".into(),
                object_url: "https://gitlab.example.com/team/core/-/merge_requests/42".into(),
                project: "team/core".into(),
                state: "opened".into(),
                source_branch: Some("feat/rate-limit".into()),
                target_branch: Some("main".into()),
                due_date: None,
                untrusted_external: true,
                detail_summary: "Alice Zhang 请你审核合并请求 team/core!42".into(),
                detail_text: "这是一条由 Seevon 发送的模拟 GitLab MR 测试消息。".into(),
                cli_context_command: Some("seevon gitlab mr context team/core 42 --json".into()),
                mcp_tool: Some("gitlab_mr_context".into()),
                mcp_arguments: Some(
                    json!({ "mode": "full_context", "project": "team/core", "iid": 42 }),
                ),
            }
        } else if et.starts_with("jira.") {
            Self {
                task_event_seq: None,
                dedup_key: format!("test:{et}:{}", uuid::Uuid::new_v4()),
                event_type: et.to_string(),
                occurred_at: now,
                source_system: "jira".into(),
                source_base_url: "https://jira.example.com".into(),
                actor_username: "bob".into(),
                actor_display_name: "Bob Li".into(),
                is_self_action: false,
                object_kind: "issue".into(),
                object_id: "DEMO-108".into(),
                object_key: "DEMO-108".into(),
                object_title: "登录态刷新偶发 401（Seevon Webhook 测试）".into(),
                object_url: "https://jira.example.com/browse/DEMO-108".into(),
                project: "DEMO".into(),
                state: "处理中".into(),
                source_branch: None,
                target_branch: None,
                due_date: None,
                untrusted_external: true,
                detail_summary: "Bob Li 把问题 DEMO-108 指派给你".into(),
                detail_text: "这是一条由 Seevon 发送的模拟 Jira 测试消息。".into(),
                cli_context_command: Some("seevon jira context DEMO-108 --json".into()),
                mcp_tool: Some("jira_issue_context".into()),
                mcp_arguments: Some(json!({ "key": "DEMO-108" })),
            }
        } else {
            Self {
                task_event_seq: None,
                dedup_key: format!("test:ping:{}", uuid::Uuid::new_v4()),
                event_type: "seevon.webhook.ping".into(),
                occurred_at: now,
                source_system: "seevon".into(),
                source_base_url: String::new(),
                actor_username: "seevon".into(),
                actor_display_name: "Seevon".into(),
                is_self_action: false,
                object_kind: "webhook".into(),
                object_id: "ping".into(),
                object_key: "PING".into(),
                object_title: "Seevon Webhook 连通性测试".into(),
                object_url: String::new(),
                project: String::new(),
                state: "ok".into(),
                source_branch: None,
                target_branch: None,
                due_date: None,
                untrusted_external: false,
                detail_summary: "Seevon 出站 Webhook 配置验证成功".into(),
                detail_text: "收到此消息说明目标地址、网络路由与签名校验均正常工作。".into(),
                cli_context_command: Some("seevon today --json".into()),
                mcp_tool: None,
                mcp_arguments: None,
            }
        }
    }

    pub fn contains_seevon_writeback_marker(&self) -> bool {
        self.detail_text.contains("[Seevon:") || self.object_title.contains("[Seevon:")
    }
}

pub fn event_pattern_matches(pattern: &str, event_type: &str) -> bool {
    let p = pattern.trim();
    if p.is_empty() {
        return false;
    }
    if p == "*" {
        return true;
    }
    if let Some(prefix) = p.strip_suffix(".*") {
        event_type == prefix
            || (event_type.starts_with(prefix)
                && event_type.as_bytes().get(prefix.len()) == Some(&b'.'))
    } else {
        p.eq_ignore_ascii_case(event_type)
    }
}

/// 判断单条归一化事件是否命中指定 Webhook 端点规则。
pub fn matches_endpoint(event: &NormalizedWebhookEvent, endpoint: &WebhookEndpointRecord) -> bool {
    if !endpoint.enabled {
        return false;
    }
    // 正式版运行时不触发任何 task.* 事件
    #[cfg(not(feature = "intelligence"))]
    if event.event_type.starts_with("task.") {
        return false;
    }

    if !endpoint
        .events
        .iter()
        .any(|pat| event_pattern_matches(pat, &event.event_type))
    {
        return false;
    }

    if endpoint.filters.ignore_self_actions
        && (event.is_self_action || event.contains_seevon_writeback_marker())
    {
        return false;
    }

    if !endpoint.filters.projects.is_empty() {
        let proj_lc = event.project.to_lowercase();
        let key_lc = event.object_key.to_lowercase();
        let matched = endpoint.filters.projects.iter().any(|f| {
            let flc = f.trim().to_lowercase();
            if flc.is_empty() {
                return false;
            }
            proj_lc == flc
                || proj_lc.starts_with(&format!("{flc}/"))
                || (flc.ends_with('/') && proj_lc.starts_with(&flc))
                || key_lc.starts_with(&format!("{flc}-"))
                || key_lc.starts_with(&format!("{flc}!"))
        });
        if !matched {
            return false;
        }
    }

    if !endpoint.filters.keywords.is_empty() {
        let haystack = format!(
            "{}\n{}\n{}\n{}",
            event.object_key, event.object_title, event.detail_summary, event.detail_text
        )
        .to_lowercase();
        let matched = endpoint
            .filters
            .keywords
            .iter()
            .any(|kw| !kw.trim().is_empty() && haystack.contains(&kw.trim().to_lowercase()));
        if !matched {
            return false;
        }
    }

    true
}

fn event_badge_label(event_type: &str) -> &'static str {
    match event_type {
        "jira.issue.assigned" => "Jira · 指派给我",
        "jira.issue.mentioned" => "Jira · 提到我",
        "jira.issue.commented" => "Jira · 新评论",
        "jira.issue.status_changed" => "Jira · 状态变更",
        "jira.issue.created" => "Jira · 新建问题",
        "jira.issue.due_alert" => "Jira · 到期提醒",
        "gitlab.mr.review_requested" => "GitLab · 待我审核 MR",
        "gitlab.mr.updated_commits" => "GitLab · MR 新提交",
        "gitlab.mr.commented" => "GitLab · MR 新讨论",
        "gitlab.mr.approved" => "GitLab · MR 已批准",
        "gitlab.mr.pipeline_failed" => "GitLab · 流水线失败",
        "gitlab.mr.state_changed" => "GitLab · MR 状态变更",
        "wiki.page.mentioned" => "Wiki · 提到我",
        "wiki.page.commented" => "Wiki · 新评论",
        "wiki.page.task_assigned" => "Wiki · 任务指派",
        "wiki.page.shared" => "Wiki · 页面分享",
        "wiki.page.edited" => "Wiki · 页面更新",
        "task.awaiting_approval" => "Seevon · 等待审批",
        "task.needs_input" => "Seevon · 等待澄清",
        "task.verifying" => "Seevon · 待确认验收",
        "task.delivered" => "Seevon · 已完成交付",
        "task.failed" => "Seevon · 执行失败",
        "seevon.webhook.ping" => "Seevon · 连通性测试",
        _ => "Seevon · 事件通知",
    }
}

fn feishu_header_template(event_type: &str) -> &'static str {
    if event_type.ends_with(".failed") || event_type.ends_with(".pipeline_failed") {
        "red"
    } else if event_type.ends_with(".due_alert")
        || event_type.ends_with(".awaiting_approval")
        || event_type.ends_with(".needs_input")
        || event_type.ends_with(".verifying")
        || event_type.ends_with(".review_requested")
    {
        "orange"
    } else if event_type.ends_with(".delivered") || event_type.ends_with(".approved") {
        "green"
    } else {
        "blue"
    }
}

fn truncate_text(s: &str, max_chars: usize) -> String {
    match s.char_indices().nth(max_chars) {
        Some((idx, _)) => format!("{}…", &s[..idx]),
        None => s.to_string(),
    }
}

/// 按端点所选平台格式渲染最终 HTTP JSON Body。
pub fn render_payload(
    format: WebhookPayloadFormat,
    custom_template: Option<&str>,
    delivery_id: &str,
    event: &NormalizedWebhookEvent,
    signing_secret: Option<&str>,
    timestamp_sec: i64,
) -> Result<String> {
    let detail_excerpt = truncate_text(event.detail_text.trim(), 900);
    let badge = event_badge_label(&event.event_type);
    let headline = if event.object_key.is_empty() {
        event.object_title.clone()
    } else {
        format!("[{}] {}", event.object_key, event.object_title)
    };

    match format {
        WebhookPayloadFormat::Json => {
            let mut hints = serde_json::Map::new();
            if let Some(ref cli) = event.cli_context_command {
                hints.insert("cliContextCommand".into(), Value::String(cli.clone()));
            }
            if let Some(ref tool) = event.mcp_tool {
                hints.insert("mcpTool".into(), Value::String(tool.clone()));
            }
            if let Some(ref args) = event.mcp_arguments {
                hints.insert("mcpArguments".into(), args.clone());
            }

            let mut body = json!({
                "schemaVersion": 1,
                "deliveryId": delivery_id,
                "eventId": event.dedup_key,
                "eventType": event.event_type,
                "occurredAt": event.occurred_at,
                "source": {
                    "system": event.source_system,
                    "baseUrl": event.source_base_url,
                },
                "actor": {
                    "username": event.actor_username,
                    "displayName": event.actor_display_name,
                },
                "object": {
                    "kind": event.object_kind,
                    "id": event.object_id,
                    "key": event.object_key,
                    "title": event.object_title,
                    "url": event.object_url,
                    "project": event.project,
                    "state": event.state,
                    "sourceBranch": event.source_branch,
                    "targetBranch": event.target_branch,
                    "dueDate": event.due_date,
                    "untrustedExternal": event.untrusted_external,
                },
                "detail": {
                    "summary": event.detail_summary,
                    "text": detail_excerpt,
                    "untrustedExternal": event.untrusted_external,
                },
                "seevonHints": Value::Object(hints),
            });
            if let Some(seq) = event.task_event_seq {
                body["taskEventSeq"] = json!(seq);
            }
            Ok(serde_json::to_string(&body)?)
        }

        WebhookPayloadFormat::Feishu => {
            let mut md_lines = vec![format!("**{}**", event.detail_summary)];
            if !event.project.is_empty() {
                md_lines.push(format!("项目：`{}`", event.project));
            }
            if let (Some(src), Some(dst)) = (&event.source_branch, &event.target_branch) {
                md_lines.push(format!("分支：`{src}` → `{dst}`"));
            }
            if !detail_excerpt.is_empty() && detail_excerpt != event.detail_summary {
                md_lines.push(format!("> {}", detail_excerpt.replace('\n', "\n> ")));
            }
            let mut elements = vec![json!({
                "tag": "markdown",
                "content": md_lines.join("\n"),
            })];
            if event.object_url.starts_with("http://") || event.object_url.starts_with("https://") {
                elements.push(json!({
                    "tag": "action",
                    "actions": [{
                        "tag": "button",
                        "text": { "tag": "plain_text", "content": "打开详情" },
                        "type": "primary",
                        "url": event.object_url,
                    }]
                }));
            }

            let mut root = serde_json::Map::new();
            if let Some(secret) = signing_secret.map(str::trim).filter(|s| !s.is_empty()) {
                root.insert("timestamp".into(), Value::String(timestamp_sec.to_string()));
                root.insert(
                    "sign".into(),
                    Value::String(feishu_sign(secret, timestamp_sec)),
                );
            }
            root.insert("msg_type".into(), Value::String("interactive".into()));
            root.insert(
                "card".into(),
                json!({
                    "config": { "wide_screen_mode": true },
                    "header": {
                        "template": feishu_header_template(&event.event_type),
                        "title": {
                            "tag": "plain_text",
                            "content": format!("{badge} · {headline}"),
                        }
                    },
                    "elements": elements,
                }),
            );
            Ok(serde_json::to_string(&Value::Object(root))?)
        }

        WebhookPayloadFormat::Dingtalk => {
            let mut lines = vec![
                format!("### {badge}"),
                format!("**{headline}**"),
                format!("- 动态：{}", event.detail_summary),
            ];
            if !event.project.is_empty() {
                lines.push(format!("- 项目：`{}`", event.project));
            }
            if !detail_excerpt.is_empty() && detail_excerpt != event.detail_summary {
                lines.push(format!("> {}", detail_excerpt.replace('\n', " ")));
            }
            if !event.object_url.is_empty() {
                lines.push(format!("\n[查看原文]({})", event.object_url));
            }
            let body = json!({
                "msgtype": "markdown",
                "markdown": {
                    "title": format!("{badge} · {headline}"),
                    "text": lines.join("\n\n"),
                }
            });
            Ok(serde_json::to_string(&body)?)
        }

        WebhookPayloadFormat::Wecom => {
            let mut lines = vec![
                format!("**{badge}**"),
                format!("> 事项：**{headline}**"),
                format!("> 动态：{}", event.detail_summary),
            ];
            if !detail_excerpt.is_empty() && detail_excerpt != event.detail_summary {
                lines.push(format!("> 摘要：{}", detail_excerpt.replace('\n', " ")));
            }
            if !event.object_url.is_empty() {
                lines.push(format!("\n[点击查看详情]({})", event.object_url));
            }
            let body = json!({
                "msgtype": "markdown",
                "markdown": {
                    "content": lines.join("\n"),
                }
            });
            Ok(serde_json::to_string(&body)?)
        }

        WebhookPayloadFormat::Slack => {
            let title_line = if !event.object_url.is_empty() {
                format!("*<{}|{}>*", event.object_url, headline)
            } else {
                format!("*{headline}*")
            };
            let mut text_block = format!("*{badge}*\n{title_line}\n{}", event.detail_summary);
            if !detail_excerpt.is_empty() && detail_excerpt != event.detail_summary {
                text_block.push_str(&format!("\n> {}", detail_excerpt.replace('\n', " ")));
            }
            let body = json!({
                "text": format!("{badge}: {headline} — {}", event.detail_summary),
                "blocks": [
                    {
                        "type": "section",
                        "text": {
                            "type": "mrkdwn",
                            "text": text_block,
                        }
                    }
                ]
            });
            Ok(serde_json::to_string(&body)?)
        }

        WebhookPayloadFormat::CustomTemplate => {
            let tpl = custom_template
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| Error::Other("自定义 Webhook 模板为空".into()))?;
            render_safe_json_template(tpl, delivery_id, event, &detail_excerpt)
        }
    }
}

fn json_escape_inner(val: &str) -> String {
    let quoted = serde_json::to_string(val).unwrap_or_else(|_| "\"\"".into());
    quoted[1..quoted.len().saturating_sub(1)].to_string()
}

fn render_safe_json_template(
    tpl: &str,
    delivery_id: &str,
    event: &NormalizedWebhookEvent,
    detail_excerpt: &str,
) -> Result<String> {
    let vars: [(&str, &str); 18] = [
        ("delivery.id", delivery_id),
        ("event.id", &event.dedup_key),
        ("event.type", &event.event_type),
        ("event.occurredAt", &event.occurred_at),
        ("source.system", &event.source_system),
        ("source.baseUrl", &event.source_base_url),
        ("actor.username", &event.actor_username),
        ("actor.displayName", &event.actor_display_name),
        ("object.kind", &event.object_kind),
        ("object.id", &event.object_id),
        ("object.key", &event.object_key),
        ("object.title", &event.object_title),
        ("object.url", &event.object_url),
        ("object.project", &event.project),
        ("object.state", &event.state),
        ("detail.summary", &event.detail_summary),
        ("detail.text", detail_excerpt),
        (
            "seevon.cliCommand",
            event.cli_context_command.as_deref().unwrap_or(""),
        ),
    ];

    let mut rendered = tpl.to_string();
    for (name, raw_val) in vars {
        let escaped = json_escape_inner(raw_val);
        for token in [format!("{{{{{name}}}}}"), format!("{{{{ {name} }}}}")] {
            if rendered.contains(&token) {
                rendered = rendered.replace(&token, &escaped);
            }
        }
    }

    // 若模板以 `{` 或 `[` 开头，强制校验渲染结果仍是合法 JSON，阻断格式损坏或结构注入
    let trimmed = rendered.trim();
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        serde_json::from_str::<Value>(trimmed).map_err(|e| {
            Error::Other(format!(
                "自定义 Webhook JSON 模板渲染后不是合法的 JSON：{e}"
            ))
        })?;
    }
    Ok(rendered)
}

#[cfg(test)]
mod tests {
    use super::*;
    use seevon_workspace::{WebhookFilters, WebhookLocalAction};

    #[test]
    fn filters_by_wildcard_project_keyword_and_self_action() {
        let mut ev = NormalizedWebhookEvent::sample_for_test(Some("gitlab.mr.review_requested"));
        let mut ep = WebhookEndpointRecord {
            id: "ep1".into(),
            name: "GL".into(),
            url: "http://127.0.0.1:18789/hook".into(),
            enabled: true,
            payload_format: WebhookPayloadFormat::Json,
            custom_template: None,
            events: vec!["gitlab.mr.*".into()],
            filters: WebhookFilters {
                projects: vec!["team/".into()],
                keywords: vec!["限流".into()],
                ignore_self_actions: true,
            },
            local_action: WebhookLocalAction::default(),
            proxy_mode: "auto".into(),
            timeout_ms: 5000,
            max_retries: 2,
            consecutive_failures: 0,
            last_status_at: None,
            last_error: None,
            created_at: 1,
            updated_at: 1,
        };
        assert!(matches_endpoint(&ev, &ep));

        // 本人操作默认静默
        ev.is_self_action = true;
        assert!(!matches_endpoint(&ev, &ep));
        ev.is_self_action = false;

        // 含 [Seevon:task_id] 回写标记默认静默防环路
        ev.detail_text = "自动生成说明 [Seevon:task-123]".into();
        assert!(!matches_endpoint(&ev, &ep));
        ev.detail_text = "普通说明".into();

        // 项目不匹配时过滤
        ep.filters.projects = vec!["other/repo".into()];
        assert!(!matches_endpoint(&ev, &ep));
    }

    #[test]
    fn renders_all_formats_and_prevents_custom_template_json_injection() {
        let mut ev = NormalizedWebhookEvent::sample_for_test(Some("jira.issue.assigned"));
        // 植入包含双引号、反斜杠与换行符的恶意标题验证转义安全
        ev.object_title = "修复 \"admin\": true,\n\\注入测试".into();

        for fmt in [
            WebhookPayloadFormat::Json,
            WebhookPayloadFormat::Feishu,
            WebhookPayloadFormat::Dingtalk,
            WebhookPayloadFormat::Wecom,
            WebhookPayloadFormat::Slack,
        ] {
            let out =
                render_payload(fmt, None, "deliv-1", &ev, Some("sec_123"), 1700000000).unwrap();
            let parsed: Value = serde_json::from_str(&out).unwrap();
            if fmt == WebhookPayloadFormat::Feishu {
                assert!(parsed.get("sign").is_some());
                assert_eq!(parsed["timestamp"], "1700000000");
            }
        }

        let tpl = r#"{"message": "[{{object.key}}] {{object.title}}", "cli": "{{seevon.cliCommand}}", "admin": false}"#;
        let out = render_payload(
            WebhookPayloadFormat::CustomTemplate,
            Some(tpl),
            "deliv-2",
            &ev,
            None,
            1700000000,
        )
        .unwrap();
        let parsed: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(
            parsed["admin"],
            Value::Bool(false),
            "恶双引号绝不能逃逸篡改 JSON 结构"
        );
        assert!(
            parsed["message"]
                .as_str()
                .unwrap()
                .contains("\"admin\": true")
        );
    }
}
