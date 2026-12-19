//! 跨源全局搜索：工作空间（待办、笔记、知识库、自主任务）、Jira 问题、Wiki 页面、GitLab 项目与合并请求。

use seevon_confluence::SearchHit;
use seevon_confluence::index::WikiQuery;
use seevon_core::Result;
use seevon_gitlab::{MergeRequest, Project};
use seevon_jira::index::{IndexQuery, IssueHit};
use seevon_jira::normalize_issue_key;
use seevon_workspace::SearchHit as WorkspaceHit;
use serde::{Deserialize, Serialize};

use crate::context::AppContext;

const LIMIT: usize = 8;
const MAX_LIMIT: usize = 100;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SearchOptions {
    /// `local` / `remote`；为空时两步都做。
    pub phase: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SearchResults {
    pub issues: Vec<IssueHit>,
    pub issues_source: Option<String>,
    pub projects: Vec<Project>,
    pub merge_requests: Vec<MergeRequest>,
    pub pages: Vec<SearchHit>,
    pub workspace: Vec<WorkspaceHit>,
    #[serde(default)]
    pub tasks: Vec<seevon_domain::Task>,
    pub errors: Vec<String>,
}

pub async fn global_search(
    ctx: &AppContext,
    query: &str,
    options: Option<SearchOptions>,
) -> Result<SearchResults> {
    let query = query.trim().to_string();
    let mut results = SearchResults::default();
    if query.is_empty() {
        return Ok(results);
    }
    let exact_issue = normalize_issue_key(&query);
    let options = options.unwrap_or_default();
    let limit = options.limit.unwrap_or(LIMIT).clamp(1, MAX_LIMIT);
    let (local, remote) = match options.phase.as_deref() {
        Some("local") => (true, false),
        Some("remote") => (false, true),
        _ => (true, true),
    };

    let jira_local =
        ctx.jira().is_ok() && ctx.config().jira_tools.index_enabled && !index_empty(ctx).await;
    let wiki_local = ctx.confluence().is_ok()
        && ctx.config().wiki_tools.index_enabled
        && !wiki_index_empty(ctx).await;

    if local {
        let (workspace, tasks, issues, pages) = tokio::join!(
            async {
                let q = query.clone();
                ctx.run_ws(move |ws| ws.search(&q, limit)).await.ok()
            },
            async {
                if ctx.is_intelligence_enabled() {
                    let q = query.clone();
                    ctx.run_ws(move |ws| ws.search_tasks(&q, limit)).await.ok()
                } else {
                    None::<Vec<seevon_domain::Task>>
                }
            },
            async {
                if !jira_local {
                    return None;
                }
                let q = IndexQuery {
                    text: exact_issue.as_ref().unwrap_or(&query).clone(),
                    limit: limit as u32,
                    ..Default::default()
                };
                ctx.run_issue_index(move |idx| idx.search(&q, ""))
                    .await
                    .ok()
            },
            async {
                if wiki_local {
                    search_wiki_local(ctx, &query, limit)
                        .await
                        .and_then(|r| r.ok())
                } else {
                    None
                }
            },
        );
        if let Some(hits) = workspace {
            results.workspace = hits;
        }
        if let Some(found_tasks) = tasks {
            results.tasks = found_tasks;
        }
        if let Some(hits) = issues {
            results.issues = hits;
            results.issues_source = Some("local".into());
        }
        if let Some(hits) = pages {
            results.pages = hits;
        }
    }

    if remote {
        let (issues, pages, projects, mrs) = tokio::join!(
            async {
                if !jira_local || exact_issue.is_some() {
                    search_issues(ctx, &query, exact_issue.as_deref(), limit).await
                } else {
                    None
                }
            },
            async {
                if wiki_local {
                    None
                } else {
                    search_wiki_remote(ctx, &query, limit).await
                }
            },
            async {
                match ctx.gitlab() {
                    Ok(gitlab) => Some(gitlab.projects(Some(&query), limit).await),
                    Err(_) => None,
                }
            },
            async {
                match ctx.gitlab() {
                    Ok(gitlab) => Some(gitlab.search_merge_requests(&query, limit).await),
                    Err(_) => None,
                }
            },
        );
        match issues {
            Some(Ok(list)) => {
                results.issues = list;
                results.issues_source = Some("jira".into());
            }
            Some(Err(e)) => results.errors.push(format!("Jira：{e}")),
            None => {}
        }
        match pages {
            Some(Ok(list)) => results.pages = list,
            Some(Err(e)) => results.errors.push(format!("Wiki：{e}")),
            None => {}
        }
        match projects {
            Some(Ok(list)) => results.projects = list,
            Some(Err(e)) => results.errors.push(format!("GitLab：{e}")),
            None => {}
        }
        match mrs {
            Some(Ok(list)) => results.merge_requests = list,
            Some(Err(e)) => results.errors.push(format!("GitLab 合并请求：{e}")),
            None => {}
        }
    }
    Ok(results)
}

async fn index_empty(ctx: &AppContext) -> bool {
    ctx.run_issue_index(|i| i.is_empty()).await.unwrap_or(true)
}

async fn wiki_index_empty(ctx: &AppContext) -> bool {
    ctx.run_wiki_index(|i| i.is_empty()).await.unwrap_or(true)
}

async fn search_wiki_local(
    ctx: &AppContext,
    query: &str,
    limit: usize,
) -> Option<Result<Vec<SearchHit>>> {
    let confluence = ctx.confluence().ok()?;
    let q = WikiQuery {
        text: query.to_string(),
        limit: limit as u32,
        ..Default::default()
    };
    let hits = ctx.run_wiki_index(move |i| i.search(&q, "")).await;
    Some(hits.map(|hits| {
        hits.into_iter()
            .map(|h| SearchHit {
                url: confluence.page_url(&h.id),
                id: h.id,
                title: h.title,
                space: h.space_name,
                excerpt: h.snippet,
            })
            .collect()
    }))
}

async fn search_wiki_remote(
    ctx: &AppContext,
    query: &str,
    limit: usize,
) -> Option<Result<Vec<SearchHit>>> {
    let confluence = ctx.confluence().ok()?;
    Some(confluence.search(query, limit as u32).await)
}

async fn search_issues(
    ctx: &AppContext,
    query: &str,
    exact_issue: Option<&str>,
    limit: usize,
) -> Option<Result<Vec<IssueHit>>> {
    let jira = ctx.jira().ok()?;
    let result = if let Some(key) = exact_issue {
        jira.lookup_issue(key, &[])
            .await
            .map(|issue| issue.into_iter().collect::<Vec<_>>())
    } else {
        let escaped = query.replace('\\', "\\\\").replace('"', "\\\"");
        let jql = format!("text ~ \"{escaped}\" ORDER BY updated DESC");
        jira.search(&jql, 0, limit as u32).await.map(|r| r.issues)
    };
    Some(result.map(|issues| {
        issues
            .into_iter()
            .map(|issue| IssueHit {
                issue,
                resolved: None,
                comment_count: 0,
                snippet: None,
                last_comments: Vec::new(),
            })
            .collect()
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::NoopEventSink;
    use seevon_core::AppPaths;
    use seevon_core::secrets::Store;
    use seevon_workspace::CreateTaskInput;
    use std::sync::Arc;

    #[tokio::test]
    async fn global_search_local_includes_autonomous_tasks() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::from_home(dir.path());
        let ctx = AppContext::open(
            paths.clone(),
            Store::File(paths.dev_credentials_file()),
            Arc::new(NoopEventSink),
            false,
        )
        .unwrap();

        ctx.workspace
            .create_task(CreateTaskInput {
                title: Some("排查网关限流抖动".into()),
                spec: serde_json::from_value(serde_json::json!({
                    "objective": "分析 Redis 令牌桶 Lua 脚本在高并发下的边界条件",
                    "workflowId": "software-delivery-v1"
                }))
                .unwrap(),
                submit: false,
            })
            .unwrap();

        let res_off = global_search(
            &ctx,
            "令牌桶",
            Some(SearchOptions {
                phase: Some("local".into()),
                limit: Some(5),
            }),
        )
        .await
        .unwrap();
        assert!(res_off.tasks.is_empty());

        let mut cfg = ctx.config();
        cfg.intelligence.enabled = true;
        ctx.update_config(cfg).unwrap();

        let res_on = global_search(
            &ctx,
            "令牌桶",
            Some(SearchOptions {
                phase: Some("local".into()),
                limit: Some(5),
            }),
        )
        .await
        .unwrap();
        assert_eq!(res_on.tasks.len(), 1);
        assert_eq!(res_on.tasks[0].title, "排查网关限流抖动");
    }
}
