//! GitLab 应用服务：仓库项目缓存与合并请求审查全链路上下文聚合。

use seevon_core::{Result, Service};
use seevon_gitlab::{Approvals, Commit, Discussion, MergeRequest, MrChanges, Project};
use serde::Serialize;

use crate::code_refs::{self, CodeTarget, RelatedIssue};
use crate::context::AppContext;

pub use seevon_gitlab::management::{Operation, READ_OPERATIONS, WRITE_OPERATIONS, find_operation};

const PROJECTS_CACHE_KEY: &str = "gitlab:projects";

pub fn cached_projects(ctx: &AppContext) -> Option<Vec<Project>> {
    ctx.cache_get(Service::Gitlab, PROJECTS_CACHE_KEY)
}

pub async fn projects(ctx: &AppContext, search: Option<&str>) -> Result<Vec<Project>> {
    let scope = ctx.cache_scope(Service::Gitlab);
    let gitlab = ctx.gitlab()?;
    let list = gitlab.projects(search, 300).await?;
    if search.is_none_or(|s| s.trim().is_empty()) {
        scope.put(&ctx.cache, PROJECTS_CACHE_KEY, &list);
    }
    Ok(list)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MrContextBundle {
    pub mr: MergeRequest,
    pub approvals: Option<Approvals>,
    pub discussions: Vec<Discussion>,
    pub commits: Vec<Commit>,
    pub changes: MrChanges,
    pub related_issues: Vec<RelatedIssue>,
}

/// 面向 Code Review Agent 的单次聚合上下文：MR 详情 + 审批状态 + 讨论 + 提交 + 文件 Diff + 关联 Jira 问题。
pub async fn gitlab_mr_context(
    ctx: &AppContext,
    project: &str,
    iid: u64,
) -> Result<MrContextBundle> {
    let gitlab = ctx.gitlab()?;
    let mr = gitlab.merge_request(project, iid).await?;
    let base = gitlab.base_url().trim_end_matches('/').to_string();
    let project_path = seevon_gitlab::links::parse_link(&base, &mr.web_url)
        .map(|l| l.project_path)
        .unwrap_or_else(|| project.to_string());
    let target = CodeTarget {
        project_path,
        branch: Some(mr.source_branch.clone()),
        sha: None,
        iid: Some(iid),
        text: format!("{} {} {}", mr.title, mr.source_branch, mr.description),
    };

    let (approvals, discussions, commits, changes, related_issues) = tokio::join!(
        async { gitlab.mr_approvals(project, iid).await.ok() },
        async {
            gitlab
                .mr_discussions(project, iid)
                .await
                .unwrap_or_default()
        },
        async { gitlab.mr_commits(project, iid).await.unwrap_or_default() },
        gitlab.mr_changes(project, iid),
        async {
            code_refs::code_related_issues(ctx, target)
                .await
                .unwrap_or_default()
        },
    );

    Ok(MrContextBundle {
        mr,
        approvals,
        discussions,
        commits,
        changes: changes?,
        related_issues,
    })
}
