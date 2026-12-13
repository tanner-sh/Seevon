//! 工作记录：按日聚合 Jira、GitLab、Wiki 与本地完成待办的时间线（日报素材）。

use std::collections::HashMap;

use chrono::{DateTime, Duration, FixedOffset, Local, NaiveDate, TimeZone};
use seevon_core::{Error, Result};
use serde::{Deserialize, Serialize};

use crate::context::AppContext;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkEvent {
    pub at: i64,
    pub system: String,
    pub kind: String,
    pub title: String,
    pub key: Option<String>,
    pub detail: String,
    pub project_id: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkLog {
    pub day: String,
    pub events: Vec<WorkEvent>,
    pub notes: Vec<String>,
}

fn local_ms(day: NaiveDate) -> Result<i64> {
    let start = day
        .and_hms_opt(0, 0, 0)
        .ok_or_else(|| Error::Other("日期无效".into()))?;
    Local
        .from_local_datetime(&start)
        .single()
        .map(|t| t.timestamp_millis())
        .ok_or_else(|| Error::Other("日期无效".into()))
}

fn ms_of(s: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(s)
        .ok()
        .or_else(|| seevon_jira::parse_time(s))
        .map(|t| t.timestamp_millis())
}

pub async fn daily_worklog(ctx: &AppContext, day: &str) -> Result<WorkLog> {
    let date = NaiveDate::parse_from_str(day, "%Y-%m-%d")
        .map_err(|_| Error::Other(format!("日期无效：{day}")))?;
    let (start, end) = (local_ms(date)?, local_ms(date + Duration::days(1))?);
    let within = |at: i64| at >= start && at < end;
    let mut events: Vec<WorkEvent> = Vec::new();
    let mut notes = Vec::new();

    let (jira, gitlab, wiki) = tokio::join!(
        jira_events(ctx, date),
        gitlab_events(ctx, date),
        wiki_events(ctx, date),
    );
    for (label, result) in [("Jira", jira), ("GitLab", gitlab), ("Wiki", wiki)] {
        match result {
            Ok(found) => events.extend(found.into_iter().filter(|e| within(e.at))),
            Err(e) => notes.push(format!("{label}：{e}")),
        }
    }

    let todos = ctx.run_ws(|ws| ws.todos()).await?;
    for todo in todos.into_iter().filter(|t| t.done && !t.auto_done) {
        if let Some(at) = todo.completed_at.filter(|at| within(*at)) {
            events.push(WorkEvent {
                at,
                system: "todo".into(),
                kind: "done".into(),
                title: todo.title,
                key: todo
                    .ref_key
                    .filter(|_| todo.ref_system.as_deref() == Some("jira")),
                detail: String::new(),
                project_id: None,
            });
        }
    }

    #[cfg(feature = "intelligence")]
    {
        let tasks = ctx.run_ws(|ws| ws.list_tasks()).await?;
        for task in tasks
            .into_iter()
            .filter(|t| t.status == seevon_domain::TaskStatus::Delivered && within(t.updated_at))
        {
            events.push(WorkEvent {
                at: task.updated_at,
                system: "task".into(),
                kind: "delivered".into(),
                title: format!("[Agent 协同] {}", task.title),
                key: Some(task.id),
                detail: task.objective,
                project_id: None,
            });
        }
    }

    events.sort_by_key(|e| e.at);
    Ok(WorkLog {
        day: day.to_string(),
        events,
        notes,
    })
}

async fn jira_events(ctx: &AppContext, date: NaiveDate) -> Result<Vec<WorkEvent>> {
    let Ok(jira) = ctx.jira() else {
        return Ok(Vec::new());
    };
    let me = ctx.jira_username().await?;
    let zone = |d: NaiveDate| -> Result<DateTime<FixedOffset>> {
        Ok(Local
            .timestamp_millis_opt(local_ms(d)?)
            .single()
            .ok_or_else(|| Error::Other("日期无效".into()))?
            .fixed_offset())
    };
    let next = date + Duration::days(1);
    let actions = jira
        .my_actions(
            &me,
            &date.to_string(),
            &next.to_string(),
            zone(date)?,
            zone(next)?,
        )
        .await?;
    Ok(actions
        .into_iter()
        .filter_map(|a| {
            Some(WorkEvent {
                at: ms_of(&a.at)?,
                system: "jira".into(),
                kind: a.kind,
                title: a.summary,
                key: Some(a.key),
                detail: a.detail,
                project_id: None,
            })
        })
        .collect())
}

async fn gitlab_events(ctx: &AppContext, date: NaiveDate) -> Result<Vec<WorkEvent>> {
    let Ok(gitlab) = ctx.gitlab() else {
        return Ok(Vec::new());
    };
    let found = gitlab
        .my_events(
            &(date - Duration::days(2)).to_string(),
            &(date + Duration::days(2)).to_string(),
        )
        .await?;
    let names = project_names(ctx, &gitlab, found.iter().map(|e| e.project_id)).await;
    Ok(found
        .into_iter()
        .filter_map(|e| {
            let project = names.get(&e.project_id).cloned().unwrap_or_default();
            let (title, key, detail) = match e.kind.as_str() {
                "push" => (
                    project,
                    None,
                    if e.commit_count > 1 {
                        format!("{}（{} 个提交，{}）", e.detail, e.commit_count, e.title)
                    } else {
                        format!("{}（{}）", e.detail, e.title)
                    },
                ),
                _ => (
                    project,
                    e.iid.map(|i| format!("!{i}")),
                    if e.kind == "comment" {
                        format!("{}：{}", e.title, e.detail)
                    } else {
                        e.title.clone()
                    },
                ),
            };
            Some(WorkEvent {
                at: ms_of(&e.at)?,
                system: "gitlab".into(),
                kind: e.kind,
                title,
                key,
                detail,
                project_id: Some(e.project_id),
            })
        })
        .collect())
}

pub(crate) async fn project_names(
    ctx: &AppContext,
    gitlab: &seevon_gitlab::GitlabClient,
    ids: impl Iterator<Item = u64>,
) -> HashMap<u64, String> {
    let mut names = ctx.gl_project_names.lock().unwrap().clone();
    for id in ids {
        if let std::collections::hash_map::Entry::Vacant(slot) = names.entry(id) {
            slot.insert(
                gitlab
                    .project(id)
                    .await
                    .map(|p| p.name)
                    .unwrap_or_else(|_| format!("项目 {id}")),
            );
        }
    }
    *ctx.gl_project_names.lock().unwrap() = names.clone();
    names
}

async fn wiki_events(ctx: &AppContext, date: NaiveDate) -> Result<Vec<WorkEvent>> {
    let Ok(confluence) = ctx.confluence() else {
        return Ok(Vec::new());
    };
    let found = confluence
        .my_work(&date.to_string(), &(date + Duration::days(1)).to_string())
        .await?;
    Ok(found
        .into_iter()
        .filter_map(|w| {
            Some(WorkEvent {
                at: ms_of(&w.at)?,
                system: "wiki".into(),
                kind: w.kind,
                title: w.title,
                key: Some(w.page_id),
                detail: w.detail,
                project_id: None,
            })
        })
        .collect())
}
