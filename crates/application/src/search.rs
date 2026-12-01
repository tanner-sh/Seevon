//! 跨源全局搜索：工作空间（待办、笔记、知识库）、Jira 问题、Wiki 页面、GitLab 项目与合并请求。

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

    let jira_local = ctx.jira().is_ok() && ctx.config().jira_tools.index_enabled && !index_empty(ctx).await;
    let wiki_local =
        ctx.confluence().is_ok() && ctx.config().wiki_tools.index_enabled && !wiki_index_empty(ctx).await;

    if local {
        let (workspace, issues, pages) = tokio::join!(
            async {
                let q = query.clone();
                ctx.run_ws(move |ws| ws.search(&q, limit)).await.ok()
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
                ctx.run_issue_index(move |idx| idx.search(&q, "")).await.ok()
            },
            async {
                if wiki_local {
                    search_wiki_local(ctx, &query, limit).await.and_then(|r| r.ok())
                } else {
                    None
                }
            },
        );
        if let Some(hits) = workspace {
            results.workspace = hits;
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

async fn search_wiki_local(ctx: &AppContext, query: &str, limit: usize) -> Option<Result<Vec<SearchHit>>> {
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

async fn search_wiki_remote(ctx: &AppContext, query: &str, limit: usize) -> Option<Result<Vec<SearchHit>>> {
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
