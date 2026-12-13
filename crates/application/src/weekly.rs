//! 周报中心：读取、创建小节、冲突安全保存与跨 5 数据源（Jira、工作日志、GitLab、Wiki、待办）自动生成周报草稿。

use std::collections::BTreeSet;

use chrono::{DateTime, Duration, FixedOffset, Local, NaiveDate};
use seevon_confluence::report::{self, PastItem};
use seevon_confluence::weekly::{self, OutlineItem};
use seevon_confluence::{SaveResult, WeeklyView};
use seevon_core::{Error, Result};
use seevon_gitlab::links;
use serde::{Deserialize, Serialize};

use crate::context::AppContext;
use crate::worklog;

fn page_id(ctx: &AppContext) -> Result<String> {
    let id = ctx.config().weekly.page_id;
    if id.is_empty() {
        return Err(Error::Other("请先在设置中填写周报页面地址".into()));
    }
    Ok(id)
}

async fn person_name(ctx: &AppContext) -> Result<String> {
    let configured = ctx.config().weekly.person_name;
    ctx.confluence()?.resolve_person_name(&configured).await
}

fn today() -> NaiveDate {
    Local::now().date_naive()
}

pub async fn weekly_load(ctx: &AppContext, section: Option<&str>) -> Result<WeeklyView> {
    let page_id = page_id(ctx)?;
    let name = person_name(ctx).await?;
    ctx.confluence()?
        .weekly_load(&page_id, &name, section, today())
        .await
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveWeeklyInput {
    pub section: String,
    pub content_raw: String,
    pub risk_raw: String,
    pub content: Vec<OutlineItem>,
    pub risk: Vec<OutlineItem>,
}

pub async fn weekly_save(ctx: &AppContext, input: SaveWeeklyInput) -> Result<SaveResult> {
    let page_id = page_id(ctx)?;
    let name = person_name(ctx).await?;
    ctx.confluence()?
        .weekly_save(
            &page_id,
            &name,
            &input.section,
            (&input.content_raw, &input.risk_raw),
            &input.content,
            &input.risk,
        )
        .await
}

pub async fn weekly_create_week(ctx: &AppContext) -> Result<WeeklyView> {
    let page_id = page_id(ctx)?;
    let name = person_name(ctx).await?;
    let confluence = ctx.confluence()?;
    let title = confluence.weekly_create_week(&page_id, today()).await?;
    confluence
        .weekly_load(&page_id, &name, Some(&title), today())
        .await
}

const HISTORY_WEEKS: usize = 4;
const GUESS_COMMIT: f64 = 0.2;
const GUESS_MARGIN: f64 = 1.5;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftItem {
    pub text: String,
    pub key: Option<String>,
    pub evidence: Vec<String>,
    pub last_week: Option<String>,
}

impl DraftItem {
    fn plain(text: String) -> Self {
        DraftItem {
            text,
            key: None,
            evidence: Vec::new(),
            last_week: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftGroup {
    pub title: String,
    pub source: String,
    pub items: Vec<DraftItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CarryOver {
    pub group: String,
    pub text: String,
    pub progress: Option<String>,
    pub this_week: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Draft {
    pub from: String,
    pub to: String,
    pub groups: Vec<DraftGroup>,
    pub carry_over: Vec<CarryOver>,
    pub last_week_title: Option<String>,
    pub separator: String,
    pub notes: Vec<String>,
}

#[derive(Default)]
struct History {
    last_title: Option<String>,
    last: Vec<PastItem>,
    all: Vec<PastItem>,
    groups: Vec<String>,
    separator: String,
}

async fn history(ctx: &AppContext, section: &str) -> Result<History> {
    let page_id = page_id(ctx)?;
    let name = person_name(ctx).await?;
    let weeks = ctx
        .confluence()?
        .weekly_history(&page_id, &name, section, today(), HISTORY_WEEKS)
        .await?;
    let contents: Vec<Vec<OutlineItem>> = weeks.iter().map(|w| w.content.clone()).collect();
    Ok(History {
        last_title: weeks.first().map(|w| w.section_title.clone()),
        last: weeks
            .first()
            .map(|w| report::past_items(&w.content))
            .unwrap_or_default(),
        all: contents
            .iter()
            .flat_map(|c| report::past_items(c))
            .collect(),
        groups: report::past_groups(&contents),
        separator: report::past_separator(&contents),
    })
}

pub async fn weekly_draft(ctx: &AppContext, section: Option<String>) -> Result<Draft> {
    let today = today();
    let (from, to) = section
        .as_deref()
        .and_then(|s| weekly::parse_range(s, today))
        .unwrap_or_else(|| {
            let monday = today
                - Duration::days(chrono::Datelike::weekday(&today).num_days_from_monday() as i64);
            (monday, monday + Duration::days(6))
        });
    let mut notes = Vec::new();
    let (past, jira, worklogs, gitlab, wiki) = tokio::join!(
        async {
            match &section {
                Some(s) => history(ctx, s).await,
                None => Ok(History::default()),
            }
        },
        jira_work(ctx, from, to),
        worklog_draft(ctx, from, to),
        gitlab_work(ctx, from, to),
        wiki_draft(ctx, from, to)
    );
    let mut past = past.unwrap_or_else(|e| {
        notes.push(format!("往周周报：{e}"));
        History::default()
    });
    if past.separator.is_empty() {
        past.separator = report::DEFAULT_SEPARATOR.into();
    }
    let mut issues = jira.unwrap_or_else(|e| {
        notes.push(format!("Jira：{e}"));
        Vec::new()
    });
    let gitlab = gitlab.unwrap_or_else(|e| {
        notes.push(format!("GitLab：{e}"));
        Vec::new()
    });

    let mut code: Vec<(String, String)> = Vec::new();
    for event in gitlab {
        if let Some(issue) = issues.iter_mut().find(|i| event.keys.contains(&i.key)) {
            push_unique(&mut issue.evidence, event.evidence);
            continue;
        }
        let Some(text) = event.standalone else {
            continue;
        };
        let guess = if event.kind == "push" {
            guess_issue(&text, &issues)
        } else {
            None
        };
        match guess {
            Some(i) => push_unique(
                &mut issues[i].evidence,
                format!("提交（按内容推测）：{text}"),
            ),
            None => code.push((event.project, text)),
        }
    }

    let todo_done = match workspace_work(ctx, from, to).await {
        Ok(found) => found,
        Err(e) => {
            notes.push(format!("工作空间：{e}"));
            Vec::new()
        }
    };
    let mut todos: Vec<String> = Vec::new();
    for (title, key) in todo_done {
        match key.and_then(|k| issues.iter_mut().find(|i| i.key == k)) {
            Some(issue) => push_unique(&mut issue.evidence, format!("完成待办：{title}")),
            None => todos.push(title),
        }
    }

    let mut groups: Vec<DraftGroup> = Vec::new();
    for issue in issues.drain(..) {
        let group = report::guess_group(&issue.summary, &past.all, &past.groups)
            .unwrap_or_else(|| issue.project.clone());
        let last_week =
            report::find_same(&issue.summary, &past.last).and_then(|p| p.progress.clone());
        let item = DraftItem {
            text: format!("{}{}{}", issue.summary, past.separator, issue.progress),
            key: Some(issue.key),
            evidence: issue.evidence,
            last_week,
        };
        add_item(&mut groups, &group, "jira", item);
    }
    groups.sort_by_key(|g| {
        past.groups
            .iter()
            .position(|t| *t == g.title)
            .unwrap_or(usize::MAX)
    });

    match worklogs {
        Ok(g) => groups.extend(g),
        Err(e) => notes.push(format!("工作日志：{e}")),
    }
    for (project, text) in code {
        add_item(&mut groups, &project, "gitlab", DraftItem::plain(text));
    }
    match wiki {
        Ok(g) => groups.extend(g),
        Err(e) => notes.push(format!("Wiki：{e}")),
    }
    if !todos.is_empty() {
        groups.push(DraftGroup {
            title: "完成的待办".into(),
            source: "todo".into(),
            items: todos.into_iter().map(DraftItem::plain).collect(),
        });
    }

    let this_week: Vec<PastItem> = groups
        .iter()
        .filter(|g| g.source == "jira")
        .flat_map(|g| g.items.iter())
        .map(|i| {
            let (text, progress) = report::split_progress(&i.text);
            PastItem {
                group: String::new(),
                text: text.to_string(),
                progress: progress.map(str::to_string),
            }
        })
        .collect();
    let carry_over = past
        .last
        .iter()
        .filter(|p| !report::is_finished(p.progress.as_deref()))
        .map(|p| CarryOver {
            group: p.group.clone(),
            text: p.text.clone(),
            progress: p.progress.clone(),
            this_week: report::find_same(&p.text, &this_week).map(|i| match &i.progress {
                Some(progress) => format!("{}{}{progress}", i.text, past.separator),
                None => i.text.clone(),
            }),
        })
        .collect();

    Ok(Draft {
        from: from.to_string(),
        to: to.to_string(),
        groups,
        carry_over,
        last_week_title: past.last_title,
        separator: past.separator,
        notes,
    })
}

fn guess_issue(text: &str, issues: &[IssueWork]) -> Option<usize> {
    let mut scores: Vec<(f64, usize)> = issues
        .iter()
        .enumerate()
        .map(|(i, issue)| (report::similarity(text, &issue.summary), i))
        .collect();
    scores.sort_by(|a, b| b.0.total_cmp(&a.0));
    let (best, index) = *scores.first()?;
    let second = scores.get(1).map_or(0.0, |s| s.0);
    (best >= GUESS_COMMIT && best >= second * GUESS_MARGIN).then_some(index)
}

fn push_unique(list: &mut Vec<String>, text: String) {
    if !list.contains(&text) {
        list.push(text);
    }
}

fn add_item(groups: &mut Vec<DraftGroup>, title: &str, source: &str, item: DraftItem) {
    match groups
        .iter_mut()
        .find(|g| g.title == title && g.source == source)
    {
        Some(g) => {
            if !g.items.iter().any(|i| i.text == item.text) {
                g.items.push(item);
            }
        }
        None => groups.push(DraftGroup {
            title: title.to_string(),
            source: source.into(),
            items: vec![item],
        }),
    }
}

struct IssueWork {
    key: String,
    summary: String,
    project: String,
    progress: String,
    evidence: Vec<String>,
}

fn local_start(day: NaiveDate) -> Result<DateTime<FixedOffset>> {
    day.and_hms_opt(0, 0, 0)
        .and_then(|t| t.and_local_timezone(Local).single())
        .map(|t| t.fixed_offset())
        .ok_or_else(|| Error::Other("日期无效".into()))
}

async fn jira_work(ctx: &AppContext, from: NaiveDate, to: NaiveDate) -> Result<Vec<IssueWork>> {
    let Ok(jira) = ctx.jira() else {
        return Ok(Vec::new());
    };
    let me = ctx.jira_username().await?;
    let end = to + Duration::days(1);
    let jql = format!(
        "((assignee = currentUser() AND updated >= \"{from}\" AND updated < \"{end}\") \
         OR status CHANGED BY currentUser() DURING (\"{from}\", \"{end}\")) ORDER BY project, updated DESC"
    );
    let (from_day, end_day) = (from.to_string(), end.to_string());
    let (found, actions) = tokio::join!(
        jira.search(&jql, 0, 100),
        jira.my_actions(
            &me,
            &from_day,
            &end_day,
            local_start(from)?,
            local_start(end)?
        ),
    );
    let mut issues = found?.issues;
    let actions = actions.unwrap_or_default();

    let missing: Vec<String> = actions
        .iter()
        .map(|a| a.key.clone())
        .filter(|k| !issues.iter().any(|i| &i.key == k))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if !missing.is_empty()
        && let Ok(more) = jira
            .search(
                &format!(
                    "key in ({}) ORDER BY project, updated DESC",
                    missing.join(",")
                ),
                0,
                100,
            )
            .await
    {
        issues.extend(more.issues);
    }

    Ok(issues
        .into_iter()
        .map(|issue| {
            let mine: Vec<_> = actions.iter().filter(|a| a.key == issue.key).collect();
            let mut evidence = Vec::new();
            if mine.iter().any(|a| a.kind == "create") {
                evidence.push("创建".to_string());
            }
            let mut chain: Vec<String> = Vec::new();
            for a in mine.iter().filter(|a| a.kind == "transition") {
                let mut parts = a.detail.split(" → ");
                let (Some(from), Some(to)) = (parts.next(), parts.next()) else {
                    continue;
                };
                if chain.last().map(String::as_str) != Some(from) {
                    if !chain.is_empty() {
                        evidence.push(format!("流转：{}", chain.join(" → ")));
                    }
                    chain = vec![from.to_string()];
                }
                chain.push(to.to_string());
            }
            if chain.len() > 1 {
                evidence.push(format!("流转：{}", chain.join(" → ")));
            }
            let comments = mine.iter().filter(|a| a.kind == "comment").count();
            if comments > 0 {
                evidence.push(format!("评论 {comments} 条"));
            }
            IssueWork {
                progress: if issue.status.category == "done" {
                    "100%".to_string()
                } else {
                    issue.status.name.clone()
                },
                key: issue.key,
                summary: issue.summary.trim().to_string(),
                project: issue.project.name,
                evidence,
            }
        })
        .collect())
}

struct CodeWork {
    kind: String,
    keys: Vec<String>,
    project: String,
    evidence: String,
    standalone: Option<String>,
}

async fn gitlab_work(ctx: &AppContext, from: NaiveDate, to: NaiveDate) -> Result<Vec<CodeWork>> {
    let Ok(gitlab) = ctx.gitlab() else {
        return Ok(Vec::new());
    };
    let events = gitlab
        .my_events(
            &(from - Duration::days(2)).to_string(),
            &(to + Duration::days(2)).to_string(),
        )
        .await?;
    let (start, end) = (local_start(from)?, local_start(to + Duration::days(1))?);
    let events: Vec<_> = events
        .into_iter()
        .filter(|e| DateTime::parse_from_rfc3339(&e.at).is_ok_and(|t| t >= start && t < end))
        .collect();
    let names = worklog::project_names(ctx, &gitlab, events.iter().map(|e| e.project_id)).await;
    let is_merge = |t: &str| t.starts_with("Merge branch") || t.starts_with("Merge remote");
    Ok(events
        .into_iter()
        .filter_map(|e| {
            let project = names.get(&e.project_id).cloned().unwrap_or_default();
            let keys = links::issue_keys(&format!("{} {}", e.title, e.detail));
            let mr = e.iid.map(|i| format!("!{i}")).unwrap_or_default();
            let (evidence, standalone) = match e.kind.as_str() {
                "push" => (
                    format!("推送 {} 个提交到 {}", e.commit_count.max(1), e.title),
                    Some(e.detail.trim().to_string()).filter(|t| !t.is_empty() && !is_merge(t)),
                ),
                "mr_open" => (
                    format!("发起合并请求 {mr}"),
                    Some(format!("发起合并请求：{}", e.title)),
                ),
                "mr_merge" => (format!("合并 {mr}"), Some(format!("合并：{}", e.title))),
                "mr_approve" => (
                    format!("批准 {mr}"),
                    Some(format!("审核合并请求：{}", e.title)),
                ),
                "comment" => (format!("在 {mr} 中评论"), None),
                _ => return None,
            };
            Some(CodeWork {
                kind: e.kind,
                keys,
                project,
                evidence,
                standalone,
            })
        })
        .collect())
}

async fn worklog_draft(
    ctx: &AppContext,
    from: NaiveDate,
    to: NaiveDate,
) -> Result<Vec<DraftGroup>> {
    let Ok(jira) = ctx.jira() else {
        return Ok(Vec::new());
    };
    let me = ctx.jira_username().await?;
    let logs = jira
        .my_worklogs(&me, &from.to_string(), &to.to_string())
        .await?;
    if logs.is_empty() {
        return Ok(Vec::new());
    }
    let mut total = 0;
    let items = logs
        .into_iter()
        .map(|(issue, logs)| {
            let seconds: u64 = logs.iter().map(|w| w.time_spent_seconds).sum();
            total += seconds;
            let mut comments: Vec<&str> = logs
                .iter()
                .map(|w| w.comment.trim())
                .filter(|c| !c.is_empty())
                .collect();
            comments.dedup();
            let detail = if comments.is_empty() {
                String::new()
            } else {
                format!("：{}", comments.join("；"))
            };
            DraftItem {
                key: Some(issue.key.clone()),
                ..DraftItem::plain(format!(
                    "{}（{}）{detail}",
                    issue.summary,
                    format_duration(seconds)
                ))
            }
        })
        .collect();
    Ok(vec![DraftGroup {
        title: format!("工作日志 · 合计 {}", format_duration(total)),
        source: "worklog".into(),
        items,
    }])
}

fn format_duration(seconds: u64) -> String {
    let minutes = seconds.div_ceil(60);
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m}m"),
        (h, 0) => format!("{h}h"),
        (h, m) => format!("{h}h {m}m"),
    }
}

async fn wiki_draft(ctx: &AppContext, from: NaiveDate, to: NaiveDate) -> Result<Vec<DraftGroup>> {
    let Ok(confluence) = ctx.confluence() else {
        return Ok(Vec::new());
    };
    let weekly_page = ctx.config().weekly.page_id;
    let work = confluence
        .my_work(&from.to_string(), &(to + Duration::days(1)).to_string())
        .await?;
    let mut items: Vec<DraftItem> = Vec::new();
    for w in work
        .into_iter()
        .filter(|w| w.kind != "comment" && w.page_id != weekly_page)
    {
        let line = if w.kind == "create" {
            format!("新建 Wiki 页面：{}", w.title)
        } else {
            format!("更新 Wiki 页面：{}", w.title)
        };
        if !items
            .iter()
            .any(|i| i.text.ends_with(&format!("：{}", w.title)))
        {
            items.push(DraftItem::plain(line));
        }
    }
    Ok(if items.is_empty() {
        Vec::new()
    } else {
        vec![DraftGroup {
            title: "Wiki".into(),
            source: "wiki".into(),
            items,
        }]
    })
}

async fn workspace_work(
    ctx: &AppContext,
    from: NaiveDate,
    to: NaiveDate,
) -> Result<Vec<(String, Option<String>)>> {
    let start = local_start(from)?.timestamp_millis();
    let end = local_start(to + Duration::days(1))?.timestamp_millis();
    ctx.run_ws(move |ws| {
        let todos = ws
            .todos()?
            .into_iter()
            .filter(|t| t.done && !t.auto_done && t.source.as_deref() != Some("jira"))
            .filter(|t| t.completed_at.is_some_and(|at| at >= start && at < end))
            .filter(|t| !t.title.trim().is_empty())
            .map(|t| {
                (
                    t.title,
                    t.ref_key
                        .filter(|_| t.ref_system.as_deref() == Some("jira")),
                )
            })
            .collect();
        Ok(todos)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn issue(summary: &str) -> IssueWork {
        IssueWork {
            key: String::new(),
            summary: summary.into(),
            project: String::new(),
            progress: String::new(),
            evidence: Vec::new(),
        }
    }

    #[test]
    fn guesses_issue_of_commit_only_when_clear() {
        let issues = vec![
            issue("客户甲新增订单类型-线上团购订单"),
            issue("库存月报需将冻结库存与可用库存合并统计"),
            issue("用户导出报错"),
        ];
        assert_eq!(
            guess_issue("新增线上团购订单类型并设置结算方向", &issues),
            Some(0)
        );
        assert_eq!(
            guess_issue("修复库存月报冻结库存解冻后数量计算", &issues),
            Some(1)
        );
        assert_eq!(guess_issue("忽略编辑器配置目录", &issues), None);
        let twins = vec![issue("定时任务执行器报错"), issue("定时任务执行器并发执行")];
        assert_eq!(guess_issue("定时任务执行器", &twins), None);
    }
}
