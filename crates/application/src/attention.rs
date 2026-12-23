//! 今天页“需要关注”的实时派生聚合（PRD §4.2 / D-02 / WS-02，无独立 Inbox 表）。

use std::collections::{BTreeMap, HashSet};

use chrono::Local;
use seevon_core::{Error, Result, Service};
use seevon_domain::TaskStatus;
use serde::{Deserialize, Serialize};

use crate::activity;
use crate::context::AppContext;
use crate::jira_ops;

#[derive(Debug, Clone, Serialize, Deserialize)]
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
    #[serde(default)]
    pub project_path: Option<String>,
    pub mr_iid: Option<u64>,
    pub activity_ids: Vec<String>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttentionView {
    pub items: Vec<AttentionItem>,
    pub notes: Vec<String>,
}

const ACTIONABLE_ACTIVITY: &[&str] = &[
    "mention", "assigned", "comment", "status", "created", "share", "task",
];

fn extract_mr_project_path(base_url: &str, reference: &str, web_url: &str) -> Option<String> {
    if let Some((prefix, _)) = reference.trim().rsplit_once('!') {
        let p = prefix.trim().trim_matches('/');
        if !p.is_empty() {
            return Some(p.to_string());
        }
    }
    let base = base_url.trim_end_matches('/');
    if !base.is_empty()
        && let Some(link) = seevon_gitlab::links::parse_link(base, web_url)
        && !link.project_path.is_empty()
    {
        return Some(link.project_path);
    }
    if let Ok(parsed) = url::Url::parse(web_url.trim()) {
        let base_path = url::Url::parse(base)
            .ok()
            .map(|u| u.path().trim_end_matches('/').to_string())
            .unwrap_or_default();
        let path = parsed.path();
        let rel = if !base_path.is_empty() {
            path.strip_prefix(&base_path).unwrap_or(path)
        } else {
            path
        };
        if let Some((before_sep, _)) = rel.split_once("/-/") {
            let clean = before_sep.trim_matches('/');
            if !clean.is_empty() {
                return Some(clean.to_string());
            }
        }
    } else if let Some((before_sep, _)) = web_url.trim().split_once("/-/") {
        let after_scheme = before_sep
            .split_once("://")
            .and_then(|(_, rest)| rest.split_once('/').map(|(_, p)| p))
            .unwrap_or(before_sep);
        let clean = after_scheme.trim_matches('/');
        if !clean.is_empty() {
            return Some(clean.to_string());
        }
    }
    None
}

pub async fn today_attention(ctx: &AppContext) -> Result<AttentionView> {
    let today_str = Local::now().format("%Y-%m-%d").to_string();
    let intelligence_enabled = ctx.is_intelligence_enabled();
    let (attention_tasks, overdue_todos, active_jira_keys, active_gitlab_mrs) = ctx
        .run_ws(move |ws| {
            let tasks = if intelligence_enabled {
                ws.tasks_needing_attention()?
                    .into_iter()
                    .map(|t| {
                        let mut waiting = Vec::new();
                        if matches!(
                            t.status,
                            TaskStatus::AwaitingApproval | TaskStatus::NeedsInput
                        ) && let Some(agg) = ws.load_task_aggregate(&t.id)?
                        {
                            for request in agg.requests().filter(|r| {
                                matches!(r.status.as_str(), "pending" | "recorded" | "unknown")
                            }) {
                                let title = t
                                    .plan
                                    .as_ref()
                                    .and_then(|p| p.nodes.iter().find(|n| n.id == request.node_id))
                                    .map(|n| n.title.clone())
                                    .unwrap_or_else(|| request.node_id.clone());
                                waiting.push((title, request.created_at));
                            }
                            if waiting.is_empty() && t.status == TaskStatus::AwaitingApproval {
                                for ap in agg.approvals.iter().filter(|a| {
                                    a.status == seevon_domain::ApprovalStatus::Pending
                                }) {
                                    let label = match ap.subject_type.as_str() {
                                        "tool_permission" => "工具权限审批",
                                        "delivery" => "交付确认",
                                        "plan" => "方案审批",
                                        "worktree_hook" => "目录钩子授权",
                                        _ => "待审批事项",
                                    };
                                    waiting.push((label.to_string(), ap.created_at));
                                }
                            }
                        }
                        Ok::<_, Error>((t, waiting))
                    })
                    .collect::<Result<Vec<_>>>()?
            } else {
                Vec::new()
            };
            let overdue = ws.overdue_todos(&today_str)?;
            let mut jira_keys = HashSet::new();
            let mut gitlab_mrs = HashSet::new();
            for t in ws.todos()? {
                if t.done {
                    continue;
                }
                match (t.ref_system.as_deref(), t.ref_key) {
                    (Some("jira"), Some(k)) if !k.trim().is_empty() => {
                        jira_keys.insert(k);
                    }
                    (Some("gitlab"), Some(k)) if !k.trim().is_empty() => {
                        gitlab_mrs.insert(k.trim().to_string());
                    }
                    _ => {}
                }
            }
            Ok::<_, Error>((tasks, overdue, jira_keys, gitlab_mrs))
        })
        .await?;

    let mut items = Vec::new();
    let mut notes = Vec::new();

    for (task, waiting) in attention_tasks {
        let reason = match task.status {
            TaskStatus::AwaitingApproval => "等待审批",
            TaskStatus::NeedsInput => "等待补充信息",
            TaskStatus::Verifying => "待确认验收",
            TaskStatus::Failed => "执行失败，需重试或人工接管",
            _ => "需要关注",
        };
        let earliest_at = waiting
            .iter()
            .map(|(_, ts)| *ts)
            .min()
            .unwrap_or(task.updated_at);
        let now_ms = Local::now().timestamp_millis();
        let wait_suffix = if matches!(
            task.status,
            TaskStatus::AwaitingApproval | TaskStatus::NeedsInput
        ) && now_ms > earliest_at + 60_000
        {
            let mins = (now_ms - earliest_at) / 60_000;
            if mins >= 60 {
                format!(" · 已等待 {} 小时", mins / 60)
            } else {
                format!(" · 已等待 {mins} 分钟")
            }
        } else {
            String::new()
        };
        items.push(AttentionItem {
            id: format!("task:{}", task.id),
            source: "task".into(),
            system: Some("task".into()),
            key: Some(task.id),
            title: task.title,
            reason: waiting.first().map_or_else(
                || format!("{reason}{wait_suffix}"),
                |(name, _)| format!("{name} · {} 项待处理 · {reason}{wait_suffix}", waiting.len()),
            ),
            at: earliest_at,
            project_id: None,
            project_path: None,
            mr_iid: None,
            activity_ids: Vec::new(),
        });
    }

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
            project_path: None,
            mr_iid: None,
            activity_ids: Vec::new(),
        });
    }

    type ActivityGroup = (String, String, i64, Vec<String>);
    let mut grouped_activity: BTreeMap<(String, String), ActivityGroup> = Default::default();
    for ev in activity::stored_events(ctx) {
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
            project_path: None,
            mr_iid: None,
            activity_ids: ids,
        });
    }

    if ctx.config().base_url(Service::Jira).is_ok() {
        match jira_ops::jira_reminders(ctx, None).await {
            Ok(rem) => {
                for r in rem.items {
                    if !matches!(r.kind.as_str(), "overdue" | "today")
                        || active_jira_keys.contains(&r.issue.key)
                    {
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
                        project_path: None,
                        mr_iid: None,
                        activity_ids: Vec::new(),
                    });
                }
            }
            Err(e) => notes.push(format!("Jira 到期提醒暂不可用：{e}")),
        }
    }

    if ctx.config().base_url(Service::Gitlab).is_ok()
        && let Ok(gl) = ctx.gitlab()
    {
        let query = seevon_gitlab::MrQuery {
            state: Some("opened".into()),
            ..Default::default()
        };
        let gl_base = gl.base_url().to_string();
        match gl
            .merge_requests(seevon_gitlab::MrScope::Reviewer, &query)
            .await
        {
            Ok(mrs) => {
                for mr in mrs {
                    let project_path =
                        extract_mr_project_path(&gl_base, &mr.reference, &mr.web_url);
                    let short_ref = format!("!{}", mr.iid);
                    let mr_id_ref = format!("mr:{}:{}", mr.project_id, mr.iid);
                    let full_key = match &project_path {
                        Some(p) => format!("{p}!{}", mr.iid),
                        None if !mr.reference.trim().is_empty() => mr.reference.trim().to_string(),
                        None => short_ref.clone(),
                    };
                    let ref_trimmed = mr.reference.trim();
                    let already_todo = active_gitlab_mrs.contains(&full_key)
                        || (!ref_trimmed.is_empty() && active_gitlab_mrs.contains(ref_trimmed))
                        || active_gitlab_mrs.contains(&short_ref)
                        || active_gitlab_mrs.contains(&mr_id_ref);
                    if already_todo {
                        continue;
                    }
                    let display_ref = if !ref_trimmed.is_empty() {
                        ref_trimmed.to_string()
                    } else {
                        full_key.clone()
                    };
                    items.push(AttentionItem {
                        id: mr_id_ref,
                        source: "mr".into(),
                        system: Some("gitlab".into()),
                        key: Some(full_key),
                        title: mr.title,
                        reason: format!("请你审核 · {display_ref}"),
                        at: chrono::DateTime::parse_from_rfc3339(&mr.updated_at)
                            .map(|t| t.timestamp_millis())
                            .unwrap_or(0),
                        project_id: Some(mr.project_id),
                        project_path,
                        mr_iid: Some(mr.iid),
                        activity_ids: Vec::new(),
                    });
                }
            }
            Err(e) => notes.push(format!("GitLab 合并请求暂不可用：{e}")),
        }
    }

    if let Ok(endpoints) = ctx.run_ws(|ws| ws.list_webhook_endpoints()).await {
        for ep in endpoints {
            if ep.enabled && ep.consecutive_failures >= crate::webhook::CIRCUIT_WARNING_THRESHOLD {
                notes.push(format!(
                    "Webhook「{}」已连续投递失败 {} 次，请在设置中检查接收地址",
                    ep.name, ep.consecutive_failures
                ));
            }
        }
    }

    Ok(AttentionView { items, notes })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::NoopEventSink;
    use seevon_core::AppPaths;
    use seevon_core::secrets::{Secret, Store};
    use seevon_workspace::TodoInput;
    use serde_json::json;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn extracts_mr_project_path_from_reference_or_web_url() {
        assert_eq!(
            extract_mr_project_path(
                "https://gl.example.com",
                "group/sub/repo!42",
                "https://gl.example.com/group/sub/repo/-/merge_requests/42"
            )
            .as_deref(),
            Some("group/sub/repo")
        );
        assert_eq!(
            extract_mr_project_path(
                "https://gl.example.com",
                "!42",
                "https://gl.example.com/group/sub/repo/-/merge_requests/42"
            )
            .as_deref(),
            Some("group/sub/repo")
        );
        assert_eq!(
            extract_mr_project_path(
                "https://other.host",
                "",
                "https://gl.example.com/platform/gateway/-/merge_requests/7"
            )
            .as_deref(),
            Some("platform/gateway")
        );
        assert_eq!(
            extract_mr_project_path("https://gl.example.com", "!42", "not-a-url"),
            None
        );
    }

    #[tokio::test]
    async fn populates_full_mr_reference_and_deduplicates_active_gitlab_todos() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let base_srv = base.clone();
        let srv = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let body = if first_line.starts_with("GET /api/v4/user") {
                    serde_json::to_string(&json!({ "id": 7, "username": "me", "name": "Me" }))
                        .unwrap()
                } else {
                    serde_json::to_string(&json!([
                        {
                            "id": 1, "iid": 42, "project_id": 101, "title": "MR A (by full ref)",
                            "state": "opened", "author": { "id": 2, "username": "u", "name": "U" },
                            "source_branch": "feat/a", "target_branch": "main",
                            "created_at": "2026-12-01T10:00:00Z", "updated_at": "2026-12-01T10:05:00Z",
                            "web_url": format!("{base_srv}/group/sub/repo/-/merge_requests/42"),
                            "references": { "full": "group/sub/repo!42" }
                        },
                        {
                            "id": 2, "iid": 43, "project_id": 102, "title": "MR B (from web_url)",
                            "state": "opened", "author": { "id": 2, "username": "u", "name": "U" },
                            "source_branch": "feat/b", "target_branch": "main",
                            "created_at": "2026-12-01T10:00:00Z", "updated_at": "2026-12-01T10:06:00Z",
                            "web_url": format!("{base_srv}/team/core/-/merge_requests/43"),
                            "references": { "full": "!43" }
                        },
                        {
                            "id": 3, "iid": 44, "project_id": 103, "title": "MR C (deduped by mr:pid:iid)",
                            "state": "opened", "author": { "id": 2, "username": "u", "name": "U" },
                            "source_branch": "feat/c", "target_branch": "main",
                            "created_at": "2026-12-01T10:00:00Z", "updated_at": "2026-12-01T10:07:00Z",
                            "web_url": format!("{base_srv}/team/svc/-/merge_requests/44"),
                            "references": { "full": "team/svc!44" }
                        }
                    ]))
                    .unwrap()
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
        cfg.gitlab.base_url = base;
        ctx.update_config(cfg).unwrap();
        ctx.set_secret(Service::Gitlab, Secret::Token, "glpat-test")
            .unwrap();

        // MR 42（完整引用）与 MR 44（mr:103:44）已有未完成待办，应被去重跳过；已完成待办不应阻断提醒
        ctx.workspace
            .save_todo(TodoInput {
                title: "已转待办 A".into(),
                ref_system: Some("gitlab".into()),
                ref_key: Some("group/sub/repo!42".into()),
                ..Default::default()
            })
            .unwrap();
        ctx.workspace
            .save_todo(TodoInput {
                title: "已转待办 C".into(),
                ref_system: Some("gitlab".into()),
                ref_key: Some("mr:103:44".into()),
                ..Default::default()
            })
            .unwrap();
        ctx.workspace
            .save_todo(TodoInput {
                title: "已完成的 MR B 待办".into(),
                done: true,
                ref_system: Some("gitlab".into()),
                ref_key: Some("team/core!43".into()),
                ..Default::default()
            })
            .unwrap();

        let view = today_attention(&ctx).await.unwrap();
        let mrs: Vec<_> = view.items.iter().filter(|i| i.source == "mr").collect();
        assert_eq!(mrs.len(), 1);
        assert_eq!(mrs[0].mr_iid, Some(43));
        assert_eq!(mrs[0].project_path.as_deref(), Some("team/core"));
        assert_eq!(mrs[0].key.as_deref(), Some("team/core!43"));

        srv.abort();
    }

    #[tokio::test]
    async fn today_attention_respects_intelligence_feature_gate() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::from_home(dir.path());
        let ctx = AppContext::open(
            paths.clone(),
            Store::File(paths.dev_credentials_file()),
            Arc::new(NoopEventSink),
            false,
        )
        .unwrap();

        let task = ctx
            .workspace
            .create_task(seevon_workspace::CreateTaskInput {
                title: Some("需审批任务".into()),
                spec: serde_json::from_value(json!({
                    "objective": "等待人工确认",
                    "workflowId": "software-delivery-v1"
                }))
                .unwrap(),
                submit: true,
            })
            .unwrap();
        ctx.workspace
            .transition_task_status(&task.id, seevon_domain::TaskStatus::Contextualizing, None)
            .unwrap();
        ctx.workspace
            .transition_task_status(&task.id, seevon_domain::TaskStatus::Planning, None)
            .unwrap();
        ctx.workspace
            .transition_task_status(&task.id, seevon_domain::TaskStatus::AwaitingApproval, None)
            .unwrap();

        let view_off = today_attention(&ctx).await.unwrap();
        assert!(view_off.items.iter().all(|i| i.source != "task"));

        let mut cfg = ctx.config();
        cfg.intelligence.enabled = true;
        ctx.update_config(cfg).unwrap();

        let view_on = today_attention(&ctx).await.unwrap();
        let task_items: Vec<_> = view_on.items.iter().filter(|i| i.source == "task").collect();
        assert_eq!(task_items.len(), 1);
    }
}
