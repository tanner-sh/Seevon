//! 今天页“需要关注”的实时派生聚合与待办本地提醒循环（PRD §4.2 / D-02 / WS-02）。
//!
//! 不存在独立 Inbox 表，不复制消息已读状态：
//! 1. 自主任务：状态为 AWAITING_APPROVAL / NEEDS_INPUT / VERIFYING / FAILED 的真实任务；
//! 2. 本地待办：已逾期且未完成的待办；
//! 3. 企业动态：直接读取 `activity.db` 中 `read == false` 的互动事件；
//! 4. 外部系统：未关联未完成待办的 Jira 逾期/今日到期问题，以及 GitLab 待审核 MR。

use std::collections::HashSet;
use std::time::Duration;

use chrono::Local;
use seevon_core::{Error, Result, Service};
use seevon_domain::TaskStatus;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_notification::NotificationExt;

use crate::commands::{activity, jira_tools};
use crate::state::AppState;

pub const ATTENTION_EVENT: &str = "attention-changed";
const ALERT_INTERVAL: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttentionItem {
    pub id: String,
    /// `task` | `todo` | `activity` | `due` | `mr`
    pub source: String,
    pub system: Option<String>,
    pub key: Option<String>,
    pub title: String,
    pub reason: String,
    pub at: i64,
    pub project_id: Option<u64>,
    pub mr_iid: Option<u64>,
    pub activity_ids: Vec<String>,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttentionView {
    pub items: Vec<AttentionItem>,
    pub notes: Vec<String>,
}

const ACTIONABLE_ACTIVITY: &[&str] = &["mention", "assigned", "comment", "status", "created", "share", "task"];

#[tauri::command]
pub async fn today_attention(state: State<'_, AppState>) -> Result<AttentionView> {
    let today_str = Local::now().format("%Y-%m-%d").to_string();
    let ws = state.workspace.clone();
    let today_clone = today_str.clone();
    let (attention_tasks, overdue_todos, active_jira_keys) = tauri::async_runtime::spawn_blocking(move || {
        let tasks = ws.tasks_needing_attention()?;
        let overdue = ws.overdue_todos(&today_clone)?;
        let jira_keys: HashSet<String> = ws
            .todos()?
            .into_iter()
            .filter(|t| !t.done && t.ref_system.as_deref() == Some("jira"))
            .filter_map(|t| t.ref_key)
            .collect();
        Ok::<_, Error>((tasks, overdue, jira_keys))
    })
    .await
    .map_err(|e| Error::Other(e.to_string()))??;

    let mut items = Vec::new();
    let mut notes = Vec::new();

    // 1. 自主任务待介入项（最高优先级）
    for task in attention_tasks {
        let reason = match task.status {
            TaskStatus::AwaitingApproval => "等待审批",
            TaskStatus::NeedsInput => "等待补充信息",
            TaskStatus::Verifying => "待确认验收",
            TaskStatus::Failed => "执行失败，需重试或人工接管",
            _ => "需要关注",
        };
        items.push(AttentionItem {
            id: format!("task:{}", task.id),
            source: "task".into(),
            system: Some("task".into()),
            key: Some(task.id),
            title: task.title,
            reason: reason.into(),
            at: task.updated_at,
            project_id: None,
            mr_iid: None,
            activity_ids: Vec::new(),
        });
    }

    // 2. 本地逾期待办
    for todo in overdue_todos {
        items.push(AttentionItem {
            id: format!("todo:{}", todo.id),
            source: "todo".into(),
            system: Some("todo".into()),
            key: Some(todo.id),
            title: todo.title,
            reason: format!("已逾期（截止 {}）", todo.due.unwrap_or_default()),
            at: todo.updated_at,
            project_id: None,
            mr_iid: None,
            activity_ids: Vec::new(),
        });
    }

    // 3. 未读可操作动态（复用 activity.rs 的 read 状态，不额外复制 inbox 状态表）
    let mut grouped_activity: std::collections::BTreeMap<(String, String), (String, String, i64, Vec<String>)> =
        Default::default();
    for ev in activity::stored_events(&state) {
        if ev.read || !ACTIONABLE_ACTIVITY.contains(&ev.kind.as_str()) {
            continue;
        }
        let at = activity::event_ms(&ev);
        let entry = grouped_activity
            .entry((ev.system.clone(), ev.issue_key.clone()))
            .or_insert_with(|| (ev.issue_summary.clone(), ev.text.clone(), at, Vec::new()));
        if at >= entry.2 {
            entry.1 = ev.text.clone();
            entry.2 = at;
        }
        entry.3.push(ev.id.clone());
    }
    for ((sys, key), (title, detail, at, ids)) in grouped_activity {
        items.push(AttentionItem {
            id: format!("activity:{sys}:{key}"),
            source: "activity".into(),
            system: Some(sys),
            key: Some(key),
            title,
            reason: detail,
            at,
            project_id: None,
            mr_iid: None,
            activity_ids: ids,
        });
    }

    // 4. Jira 逾期或今日到期（仅展示尚未转为待办的问题）
    if state.config().base_url(Service::Jira).is_ok() {
        match jira_tools::jira_reminders(state.clone(), None).await {
            Ok(rem) => {
                for r in rem.items {
                    if !matches!(r.kind, "overdue" | "today") || active_jira_keys.contains(&r.issue.key) {
                        continue;
                    }
                    let reason = if r.kind == "overdue" {
                        format!("Jira 已逾期 {} 天", r.days.abs())
                    } else {
                        "Jira 今天到期".into()
                    };
                    items.push(AttentionItem {
                        id: format!("due:{}", r.issue.key),
                        source: "due".into(),
                        system: Some("jira".into()),
                        key: Some(r.issue.key),
                        title: r.issue.summary,
                        reason,
                        at: Local::now().timestamp_millis(),
                        project_id: None,
                        mr_iid: None,
                        activity_ids: Vec::new(),
                    });
                }
            }
            Err(e) => notes.push(format!("Jira 到期提醒暂不可用：{e}")),
        }
    }

    // 5. GitLab 请我审核的开放合并请求
    if state.config().base_url(Service::Gitlab).is_ok()
        && let Ok(gl) = state.gitlab()
    {
        let query = seevon_gitlab::MrQuery { state: Some("opened".into()), ..Default::default() };
        match gl.merge_requests(seevon_gitlab::MrScope::Reviewer, &query).await {
            Ok(mrs) => {
                for mr in mrs {
                    items.push(AttentionItem {
                        id: format!("mr:{}:{}", mr.project_id, mr.iid),
                        source: "mr".into(),
                        system: Some("gitlab".into()),
                        key: Some(format!("!{}", mr.iid)),
                        title: mr.title,
                        reason: format!("请你审核 · {}", mr.reference),
                        at: chrono::DateTime::parse_from_rfc3339(&mr.updated_at)
                            .map(|t| t.timestamp_millis())
                            .unwrap_or(0),
                        project_id: Some(mr.project_id),
                        mr_iid: Some(mr.iid),
                        activity_ids: Vec::new(),
                    });
                }
            }
            Err(e) => notes.push(format!("GitLab 合并请求暂不可用：{e}")),
        }
    }

    Ok(AttentionView { items, notes })
}

/// 后台定期检查待办提醒时间并发送系统通知。
pub async fn alert_loop(app: AppHandle) {
    let mut interval = tokio::time::interval(ALERT_INTERVAL);
    loop {
        interval.tick().await;
        let state = app.state::<AppState>();
        let ws = state.workspace.clone();
        let now = chrono::Utc::now().timestamp_millis();
        let alerts = tauri::async_runtime::spawn_blocking(move || ws.take_due_alerts(now))
            .await
            .ok()
            .and_then(std::result::Result::ok)
            .unwrap_or_default();
        if alerts.is_empty() {
            continue;
        }
        for alert in alerts {
            let _ = app
                .notification()
                .builder()
                .title("待办提醒")
                .body(&alert.title)
                .show();
        }
        let _ = app.emit(ATTENTION_EVENT, ());
    }
}
