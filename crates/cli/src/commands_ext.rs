//! 企业连接器（Jira / Wiki / GitLab / CodeRef）、配置凭据、审计与 MCP 接入子命令实现。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use clap::Subcommand;
use seevon_application::{CallerInfo, HybridBackend, probe_desktop_ipc};
use seevon_core::{Error, McpAccessConfig, Result, Service};
use seevon_mcp::{ALL_TOOLSETS, McpServerOptions, serve_stdio};
use serde_json::{Value, json};

use crate::commands_gitlab::{ManagementCommand, paginated};
use crate::commands_ws::read_body_input;
use crate::output::{print_doctor, print_json, s};

fn parse_service(raw: &str) -> Result<Service> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "jira" => Ok(Service::Jira),
        "confluence" | "wiki" => Ok(Service::Confluence),
        "gitlab" | "gl" => Ok(Service::Gitlab),
        other => Err(Error::Other(format!(
            "未知的服务名：{other}（支持 jira / confluence / gitlab）"
        ))),
    }
}

#[derive(Subcommand, Debug)]
pub enum JiraCmd {
    /// 查看当前登录用户名
    Me,
    /// 使用 JQL 搜索问题
    Search {
        jql: String,
        #[arg(short, long, default_value_t = 20)]
        limit: u64,
        #[arg(long, default_value_t = 0)]
        start: u64,
    },
    /// 获取问题详情
    Get { key: String },
    /// 获取面向排障的全链路聚合上下文（问题 Markdown + 相似历史单 + Wiki + 代码关联）
    Context { key: String },
    /// 查找相似历史问题
    Similar {
        key: String,
        #[arg(long)]
        summary: Option<String>,
        #[arg(long)]
        all_states: bool,
    },
    /// 查看我的问题逾期、临期与停滞提醒
    Reminders,
    /// 查看个人处理/解决问题与工时统计
    Stats {
        #[arg(short, long, default_value = "this-month")]
        period: String,
    },
    /// 列出问题可执行的状态流转
    Transitions { key: String },
    /// 执行状态流转
    Transition {
        key: String,
        transition_id: String,
        #[arg(short, long)]
        comment: Option<String>,
        #[arg(long)]
        fields_json: Option<String>,
        /// 将 Markdown 格式的 description / comment 自动转为中文与花括号安全的 Jira Wiki 标记
        #[arg(long)]
        markdown: bool,
    },
    /// 列出当前用户可创建问题的 Jira 项目及问题类型
    CreateProjects,
    /// 查询指定项目与问题类型下创建问题所需的字段定义
    CreateFields {
        project: String,
        issue_type_id: String,
    },
    /// 查询指定问题可编辑的字段定义
    EditFields { key: String },
    /// 创建问题（传入 JSON 字段对象）
    Create {
        #[arg(long)]
        fields_json: String,
        #[arg(long)]
        attach: Vec<String>,
        /// 将 Markdown 格式的 description 自动转为 Jira Wiki 标记
        #[arg(long)]
        markdown: bool,
    },
    /// 更新问题字段
    #[command(visible_alias = "update")]
    Edit {
        key: String,
        #[arg(long)]
        fields_json: String,
        /// 将 Markdown 格式的 description 自动转为 Jira Wiki 标记
        #[arg(long)]
        markdown: bool,
    },
    /// 发表评论
    Comment {
        key: String,
        #[arg(short, long)]
        body: Option<String>,
        #[arg(long)]
        body_file: Option<String>,
        /// 将 Markdown 正文自动转为中文与花括号安全的 Jira Wiki 标记
        #[arg(long)]
        markdown: bool,
    },
    /// 上传一个或多个本地附件至指定问题
    Upload {
        key: String,
        #[arg(required = true, num_args = 1..)]
        files: Vec<String>,
    },
    /// 分配经办人（不传 username 则取消分配）
    Assign {
        key: String,
        username: Option<String>,
    },
    /// 查看变更历史
    History { key: String },
    /// 查看或登记工作日志
    Worklog {
        key: String,
        #[arg(long)]
        add_spent: Option<String>,
        #[arg(long)]
        started: Option<String>,
        #[arg(long)]
        comment: Option<String>,
    },
    /// 下载或预览附件（支持传入完整附件 URL，或直接传入 Jira 问题键 + 附件文件名/ID）
    Attachment {
        #[arg(long)]
        preview: bool,
        /// 附件下载 URL，或 Jira 问题键（如 PROJ-123）
        url: String,
        /// 附件文件名（当第一参数为 Jira 问题键时，也支持传附件 ID）
        filename: String,
        #[arg(long)]
        out_dir: Option<String>,
    },
    /// 本机问题索引管理
    Index {
        #[command(subcommand)]
        cmd: JiraIndexCmd,
    },
}

#[derive(Subcommand, Debug)]
pub enum JiraIndexCmd {
    Status,
    Sync,
    Rebuild,
    Search {
        text: String,
        #[arg(long, default_value = "")]
        project: String,
        #[arg(long)]
        mine: bool,
        #[arg(short, long, default_value_t = 20)]
        limit: u32,
    },
}

#[derive(Subcommand, Debug)]
pub enum WikiCmd {
    Spaces,
    Roots {
        space: String,
    },
    Children {
        page: String,
    },
    /// 读取页面（默认转为干净 Markdown；--raw 返回原始详情 JSON）
    Get {
        page: String,
        #[arg(long)]
        raw: bool,
    },
    Search {
        text: String,
        #[arg(long, default_value = "")]
        space: String,
        #[arg(long)]
        server: bool,
        #[arg(short, long, default_value_t = 20)]
        limit: u32,
    },
    ByIssue {
        key: String,
    },
    Recent {
        #[arg(short, long, default_value_t = 20)]
        limit: u64,
    },
    Resolve {
        url: String,
    },
    Versions {
        page: String,
    },
    /// 列出 Wiki 页面附件清单
    Attachments {
        page: String,
    },
    /// 上传本地文件作为 Wiki 页面附件
    Upload {
        page: String,
        file: String,
    },
    /// 列出 Wiki 页面评论
    Comments {
        page: String,
    },
    Diff {
        page: String,
        #[arg(long)]
        from: u64,
        #[arg(long)]
        to: u64,
    },
    /// 无损编辑第 1 步：准备占位符保护会话
    EditPrepare {
        page: String,
    },
    /// 无损编辑只读预览：凭 edit_token 预览 Unified Diff（不消耗令牌、不写远端）
    EditPreview {
        edit_token: String,
        #[arg(short, long)]
        body: Option<String>,
        #[arg(long)]
        body_file: Option<String>,
    },
    /// 无损编辑第 2 步：预览 Diff 或正式提交（传 --commit 正式保存）
    EditCommit {
        edit_token: String,
        #[arg(long)]
        xhtml_file: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(short, long, default_value = "")]
        message: String,
        #[arg(long)]
        commit: bool,
    },
    /// 使用 Markdown 新建页面
    Create {
        #[arg(long)]
        space: String,
        #[arg(long)]
        parent: Option<String>,
        #[arg(short, long)]
        title: String,
        #[arg(short, long)]
        body: Option<String>,
        #[arg(long)]
        body_file: Option<String>,
    },
    Comment {
        page: String,
        #[arg(short, long)]
        body: String,
        #[arg(long)]
        parent: Option<String>,
        /// 将评论正文按 GFM Markdown 转为 Confluence Storage 格式
        #[arg(long)]
        markdown: bool,
    },
    TaskCheck {
        page: String,
        task_id: String,
        #[arg(long)]
        undo: bool,
    },
    Index {
        #[command(subcommand)]
        cmd: WikiIndexCmd,
    },
}

#[derive(Subcommand, Debug)]
pub enum WikiIndexCmd {
    Status,
    Sync,
    Rebuild,
    Search {
        text: String,
        #[arg(long, default_value = "")]
        space: String,
        #[arg(short, long, default_value_t = 20)]
        limit: u32,
    },
}

#[derive(Subcommand, Debug)]
pub enum GitlabCmd {
    Me,
    Projects {
        search: Option<String>,
        #[command(flatten)]
        pagination: GitlabPagination,
    },
    Project {
        id_or_path: String,
    },
    Branches {
        project_id: u64,
        #[arg(long)]
        search: Option<String>,
        #[command(flatten)]
        pagination: GitlabPagination,
    },
    Tree {
        project_id: u64,
        git_ref: String,
        #[arg(default_value = "")]
        path: String,
        #[command(flatten)]
        pagination: GitlabPagination,
    },
    File {
        project_id: u64,
        git_ref: String,
        path: String,
    },
    Commits {
        project_id: u64,
        git_ref: String,
        #[arg(long)]
        path: Option<String>,
        #[arg(long, default_value_t = 1)]
        page: u64,
        #[arg(long)]
        per_page: Option<u32>,
    },
    Commit {
        project_id: u64,
        sha: String,
    },
    Compare {
        project_id: u64,
        from: String,
        to: String,
    },
    /// 查询项目流水线（Pipelines）列表
    Pipelines {
        project: String,
        #[arg(long = "ref", alias = "git-ref")]
        git_ref: Option<String>,
        #[arg(short, long, default_value_t = 20)]
        limit: u64,
        #[command(flatten)]
        pagination: GitlabPagination,
    },
    /// 查询指定流水线下的全部 Job 状态
    Jobs {
        project: String,
        pipeline_id: u64,
        #[command(flatten)]
        pagination: GitlabPagination,
    },
    /// 查询 GitLab Issues、CI 日志、搜索、成员、Wiki、环境等对象。
    Read {
        #[command(subcommand)]
        cmd: ManagementCommand<false>,
    },
    /// 执行 GitLab Issue、CI、分支、文件、标签、里程碑等写操作。
    Write {
        #[command(subcommand)]
        cmd: ManagementCommand<true>,
    },
    Mr {
        #[command(subcommand)]
        cmd: MrCmd,
    },
}

#[derive(clap::Args, Debug)]
pub struct GitlabPagination {
    /// 返回指定页及 nextPage 分页信息。
    #[arg(long)]
    page: Option<u32>,
    #[arg(long)]
    per_page: Option<u32>,
}

impl GitlabPagination {
    fn requested(&self) -> bool {
        self.page.is_some() || self.per_page.is_some()
    }
}

#[derive(Subcommand, Debug)]
pub enum MrCmd {
    /// 列出合并请求（reviewer / authored / assigned / all）
    List {
        /// 跨项目默认 reviewer，指定项目时默认 all。
        #[arg(long, value_parser = ["reviewer", "authored", "assigned", "all", "created_by_me", "assigned_to_me"])]
        scope: Option<String>,
        #[arg(long, default_value = "opened")]
        state: String,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        search: Option<String>,
        #[arg(long)]
        labels: Option<String>,
        #[arg(long)]
        milestone: Option<String>,
        #[command(flatten)]
        pagination: GitlabPagination,
    },
    Get {
        project: String,
        iid: u64,
    },
    /// 获取全链路审查上下文（详情 + 审批 + 讨论 + Diff + 关联 Jira）
    Context {
        project: String,
        iid: u64,
    },
    Diff {
        project: String,
        iid: u64,
    },
    Discussions {
        project: String,
        iid: u64,
        #[command(flatten)]
        pagination: GitlabPagination,
    },
    Create {
        project: String,
        #[arg(long)]
        source: String,
        #[arg(long)]
        target: String,
        #[arg(short, long)]
        title: String,
        #[arg(short, long, default_value = "")]
        description: String,
        #[arg(long)]
        squash: bool,
        #[arg(long)]
        remove_source: bool,
    },
    Note {
        project: String,
        iid: u64,
        #[arg(short, long)]
        body: String,
        /// 行级评论坐标，使用 MR 的 diffRefs 和文件路径、行号。
        #[arg(long, conflicts_with = "position_file")]
        position: Option<String>,
        #[arg(long)]
        position_file: Option<String>,
    },
    Reply {
        project: String,
        iid: u64,
        discussion: String,
        #[arg(short, long)]
        body: String,
    },
    Resolve {
        project: String,
        iid: u64,
        discussion: String,
        #[arg(long)]
        undo: bool,
    },
    Update {
        project: String,
        iid: u64,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        description: Option<String>,
        #[arg(long)]
        target: Option<String>,
        #[arg(long, value_parser = ["close", "reopen"])]
        state: Option<String>,
        #[arg(long)]
        labels: Option<String>,
        #[arg(long = "reviewer-id", conflicts_with = "clear_reviewers")]
        reviewer_ids: Option<Vec<u64>>,
        #[arg(long)]
        clear_reviewers: bool,
        #[arg(long = "assignee-id", conflicts_with = "clear_assignees")]
        assignee_ids: Option<Vec<u64>>,
        #[arg(long)]
        clear_assignees: bool,
        #[arg(long)]
        milestone_id: Option<u64>,
    },
    Rebase {
        project: String,
        iid: u64,
        #[arg(long)]
        skip_ci: bool,
    },
    Approve {
        project: String,
        iid: u64,
        #[arg(long)]
        undo: bool,
    },
    /// 合并 MR（高危操作，必须显式传入 --yes 确认）
    Merge {
        project: String,
        iid: u64,
        #[arg(long)]
        squash: bool,
        #[arg(long)]
        remove_source: bool,
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum CodeRefCmd {
    /// 查找某 Jira 问题关联的 GitLab MR、分支与提交
    FromIssue { key: String },
    /// 反查与某代码分支/提交/MR 关联的 Jira 问题
    ToIssues {
        #[arg(long)]
        project: String,
        #[arg(long)]
        mr: Option<u64>,
        #[arg(long)]
        branch: Option<String>,
        #[arg(long)]
        sha: Option<String>,
        #[arg(long, default_value = "")]
        text: String,
    },
}

#[derive(Subcommand, Debug)]
pub enum ConfigCmd {
    /// 查看当前连接器与 MCP 配置（绝不回显明文凭据）
    Show,
    /// 设置连接器服务地址（jira / confluence / gitlab）
    SetUrl { service: String, url: String },
    /// 设置或清空 HTTP/SOCKS5 代理（传空字符串清空）
    SetProxy { proxy: String },
    /// 开启或关闭「智能工作（Beta）」实验性功能（true / false）
    SetIntelligence {
        #[arg(action = clap::ArgAction::Set)]
        enabled: bool,
    },
    /// 配置默认 MCP 安全策略
    Mcp {
        #[arg(long)]
        read_only: Option<bool>,
        /// 允许外部写入的连接器逗号列表（如 jira,confluence；传 none 清空）
        #[arg(long)]
        allow_write: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
pub enum AuthCmd {
    /// 查看各连接器认证配置与网页会话状态
    Status,
    /// 设置连接器 Token（支持 --stdin 从标准输入读取，避免留在 Shell 历史中）
    SetToken {
        service: String,
        #[arg(long)]
        token: Option<String>,
        #[arg(long)]
        stdin: bool,
    },
    /// 清除指定连接器 Token
    ClearToken { service: String },
    /// 测试连接器连通性（不传服务名则测试全部已配置服务）
    Test { service: Option<String> },
    /// 将当前连接器凭据切换并固化至本机私有 0600 文件存储（供无 Apple Team ID 的本地自签构建消除重装钥匙串弹窗）
    UseLocalStore,
}

#[derive(Subcommand, Debug)]
pub enum McpCmd {
    /// 启动标准 MCP Server（JSON-RPC 2.0 over stdio）
    Serve {
        /// 强制纯只读模式（隐藏并拦截一切本地与外部写工具）
        #[arg(long)]
        read_only: bool,
        /// 启用的工具集逗号列表（可选：core,workspace,weekly,jira,wiki,gitlab,tasks）
        #[arg(long, value_delimiter = ',')]
        toolsets: Vec<String>,
        /// 允许执行外部写入的连接器逗号列表（可选：jira,confluence,gitlab）
        #[arg(long, value_delimiter = ',')]
        allow_write: Vec<String>,
    },
    /// 列出当前策略下对 Agent 暴露的 MCP 工具清单与风险注解
    Tools {
        #[arg(long)]
        read_only: bool,
        #[arg(long, value_delimiter = ',')]
        toolsets: Vec<String>,
        #[arg(long, value_delimiter = ',')]
        allow_write: Vec<String>,
    },
    /// 输出或一键注册客户端配置（claude-code / codex / antigravity / cursor / claude-desktop / path）
    Install {
        #[arg(long, default_value = "snippet")]
        target: String,
        #[arg(long, value_delimiter = ',')]
        allow_write: Vec<String>,
        #[arg(long)]
        read_only: bool,
    },
}

async fn resolve_gitlab_project_id(
    b: &HybridBackend,
    c: &CallerInfo,
    project: &str,
) -> Result<u64> {
    let trimmed = project.trim();
    if let Ok(id) = trimmed.parse::<u64>() {
        return Ok(id);
    }
    let p = b.call(c, "gl_project", json!({ "path": trimmed })).await?;
    p.get("id")
        .and_then(Value::as_u64)
        .ok_or_else(|| Error::Other(format!("无法解析 GitLab 项目 ID：{project}")))
}

fn is_appimage_runtime(exe: &std::path::Path) -> bool {
    exe.to_string_lossy().contains("/tmp/.mount_")
        || std::env::var_os("APPIMAGE").is_some_and(|v| !v.is_empty())
}

fn copy_executable_atomically(src: &std::path::Path, dst: &std::path::Path) -> Result<()> {
    let tmp = dst.with_extension("install-tmp");
    std::fs::copy(src, &tmp)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
    }
    std::fs::rename(&tmp, dst)?;
    Ok(())
}

pub async fn run_jira(
    b: &HybridBackend,
    c: &CallerInfo,
    cmd: JiraCmd,
    json_mode: bool,
) -> Result<()> {
    match cmd {
        JiraCmd::Me => {
            let me = b.call(c, "jira_me", json!({})).await?;
            if json_mode {
                print_json(&json!({ "username": me }));
            } else {
                println!("{}", me.as_str().unwrap_or_default());
            }
        }
        JiraCmd::Search { jql, limit, start } => {
            let v = b.call(c, "jira_search", json!({ "jql": jql, "startAt": start, "maxResults": limit })).await?;
            if json_mode {
                print_json(&v);
            } else if let Some(issues) = v.get("issues").and_then(Value::as_array) {
                println!("共匹配 {} 条（展示 {} 条）：", v["total"].as_u64().unwrap_or(0), issues.len());
                for i in issues {
                    println!("  {:<12} [{:<10}] {}", s(i, "key"), s(&i["status"], "name"), s(i, "summary"));
                }
            }
        }
        JiraCmd::Get { key } => print_json(&b.call(c, "jira_issue", json!({ "key": key })).await?),
        JiraCmd::Context { key } => print_json(&b.call(c, "jira_issue_context", json!({ "key": key })).await?),
        JiraCmd::Similar { key, summary, all_states } => {
            print_json(&b.call(c, "jira_similar_issues", json!({ "key": key, "summary": summary, "resolvedOnly": !all_states })).await?)
        }
        JiraCmd::Reminders => print_json(&b.call(c, "jira_reminders", json!({})).await?),
        JiraCmd::Stats { period } => print_json(&b.call(c, "jira_stats", json!({ "period": period })).await?),
        JiraCmd::Transitions { key } => print_json(&b.call(c, "jira_transitions", json!({ "key": key })).await?),
        JiraCmd::Transition { key, transition_id, comment, fields_json, markdown } => {
            let fields: Value = match fields_json {
                Some(raw) => serde_json::from_str(&raw)?,
                None => json!({}),
            };
            let v = b
                .call(
                    c,
                    "jira_transition",
                    json!({
                        "key": key,
                        "transitionId": transition_id,
                        "fields": fields,
                        "comment": comment,
                        "markdown": markdown
                    }),
                )
                .await?;
            if json_mode { print_json(&v) } else { println!("✓ {key} 已流转至 {}", s(&v["status"], "name")) }
        }
        JiraCmd::CreateProjects => {
            print_json(&b.call(c, "jira_create_projects", json!({})).await?);
        }
        JiraCmd::CreateFields { project, issue_type_id } => {
            print_json(
                &b.call(
                    c,
                    "jira_create_fields",
                    json!({ "projectKey": project, "issueTypeId": issue_type_id }),
                )
                .await?,
            );
        }
        JiraCmd::EditFields { key } => {
            print_json(&b.call(c, "jira_edit_fields", json!({ "key": key })).await?);
        }
        JiraCmd::Create { fields_json, attach, markdown } => {
            let fields: Value = serde_json::from_str(&fields_json)?;
            print_json(
                &b.call(
                    c,
                    "jira_create_issue",
                    json!({ "fields": fields, "attachments": attach, "markdown": markdown }),
                )
                .await?,
            );
        }
        JiraCmd::Edit { key, fields_json, markdown } => {
            let fields: Value = serde_json::from_str(&fields_json)?;
            print_json(
                &b.call(
                    c,
                    "jira_update_issue",
                    json!({ "key": key, "fields": fields, "markdown": markdown }),
                )
                .await?,
            );
        }
        JiraCmd::Comment { key, body, body_file, markdown } => {
            let content = read_body_input(body, body_file)?;
            print_json(
                &b.call(
                    c,
                    "jira_add_comment",
                    json!({ "key": key, "body": content, "markdown": markdown }),
                )
                .await?,
            );
        }
        JiraCmd::Upload { key, files } => {
            print_json(
                &b.call(
                    c,
                    "jira_upload_attachments",
                    json!({ "key": key, "paths": files }),
                )
                .await?,
            );
        }
        JiraCmd::Assign { key, username } => {
            let v = b.call(c, "jira_assign", json!({ "key": key, "assignee": username })).await?;
            if json_mode { print_json(&v) } else { println!("✓ 已更新 {key} 经办人") }
        }
        JiraCmd::History { key } => print_json(&b.call(c, "jira_history", json!({ "key": key })).await?),
        JiraCmd::Worklog { key, add_spent, started, comment } => {
            if let Some(spent) = add_spent {
                let st = started.unwrap_or_else(|| chrono::Local::now().format("%Y-%m-%dT%H:%M:%S.000%z").to_string());
                let v = b
                    .call(
                        c,
                        "jira_save_worklog",
                        json!({ "key": key, "input": { "started": st, "timeSpent": spent, "comment": comment.unwrap_or_default() } }),
                    )
                    .await?;
                print_json(&v);
            } else {
                print_json(&b.call(c, "jira_worklogs", json!({ "key": key })).await?);
            }
        }
        JiraCmd::Attachment {
            preview,
            url,
            filename,
            out_dir,
        } => {
            let (resolved_url, resolved_filename) =
                if !url.starts_with("http://") && !url.starts_with("https://") && !url.starts_with('/') {
                    let trimmed = url.trim();
                    let is_issue_key = trimmed
                        .split_once('-')
                        .is_some_and(|(proj, num)| {
                            !proj.is_empty()
                                && proj.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                                && !num.is_empty()
                                && num.chars().all(|c| c.is_ascii_digit())
                        });
                    if is_issue_key {
                        let issue_key = trimmed.to_ascii_uppercase();
                        let issue = b
                            .call(c, "jira_issue", json!({ "key": issue_key }))
                            .await?;
                        let matched = issue
                            .get("attachments")
                            .and_then(Value::as_array)
                            .and_then(|list| {
                                list.iter().find(|a| {
                                    a.get("id").and_then(Value::as_str) == Some(filename.as_str())
                                        || a.get("filename").and_then(Value::as_str)
                                            == Some(filename.as_str())
                                        || a.get("filename")
                                            .and_then(Value::as_str)
                                            .is_some_and(|n| n.eq_ignore_ascii_case(&filename))
                                })
                            })
                            .ok_or_else(|| {
                                seevon_core::Error::Other(format!(
                                    "问题 {issue_key} 中未找到附件：{filename}"
                                ))
                            })?;
                        let u = matched
                            .get("contentUrl")
                            .and_then(Value::as_str)
                            .ok_or_else(|| {
                                seevon_core::Error::Other("附件缺少 contentUrl".into())
                            })?
                            .to_string();
                        let f = matched
                            .get("filename")
                            .and_then(Value::as_str)
                            .unwrap_or(&filename)
                            .to_string();
                        (u, f)
                    } else {
                        (url, filename)
                    }
                } else {
                    (url, filename)
                };
            if preview {
                print_json(
                    &b.call(
                        c,
                        "jira_preview_attachment",
                        json!({ "url": resolved_url, "filename": resolved_filename }),
                    )
                    .await?,
                );
            } else {
                let saved = b
                    .call(
                        c,
                        "jira_download_attachment",
                        json!({ "url": resolved_url, "filename": resolved_filename, "outDir": out_dir }),
                    )
                    .await?;
                if json_mode {
                    print_json(&json!({ "ok": true, "path": saved, "filename": resolved_filename }));
                } else {
                    println!("{}", saved.as_str().unwrap_or_default());
                }
            }
        }
        JiraCmd::Index { cmd } => match cmd {
            JiraIndexCmd::Status => print_json(&b.call(c, "jira_index_status", json!({})).await?),
            JiraIndexCmd::Sync => print_json(&b.call(c, "jira_index_sync", json!({ "wait": true })).await?),
            JiraIndexCmd::Rebuild => print_json(&b.call(c, "jira_index_rebuild", json!({})).await?),
            JiraIndexCmd::Search { text, project, mine, limit } => {
                print_json(&b.call(c, "jira_index_search", json!({ "query": { "text": text, "project": project, "mine": mine, "limit": limit } })).await?)
            }
        },
    }
    Ok(())
}

pub async fn run_wiki(
    b: &HybridBackend,
    c: &CallerInfo,
    cmd: WikiCmd,
    json_mode: bool,
) -> Result<()> {
    match cmd {
        WikiCmd::Spaces => print_json(&b.call(c, "wiki_spaces", json!({})).await?),
        WikiCmd::Roots { space } => print_json(&b.call(c, "wiki_space_roots", json!({ "space": space })).await?),
        WikiCmd::Children { page } => print_json(&b.call(c, "wiki_children", json!({ "page": page })).await?),
        WikiCmd::Get { page, raw } => {
            if raw {
                print_json(&b.call(c, "wiki_page", json!({ "page": page })).await?);
            } else {
                let v = b.call(c, "wiki_page", json!({ "page": page, "format": "markdown" })).await?;
                if json_mode {
                    print_json(&v);
                } else {
                    println!("# {} (v{})\n\n{}", s(&v, "title"), v["version"].as_u64().unwrap_or(0), s(&v, "markdown"));
                }
            }
        }
        WikiCmd::Search { text, space, server, limit } => {
            print_json(
                &b.call(
                    c,
                    "wiki_search",
                    json!({ "query": { "text": text, "space": space, "mine": false, "days": 0, "kind": "", "limit": limit }, "server": server, "start": 0 }),
                )
                .await?,
            );
        }
        WikiCmd::ByIssue { key } => print_json(&b.call(c, "wiki_issue_pages", json!({ "key": key })).await?),
        WikiCmd::Recent { limit } => print_json(&b.call(c, "wiki_recent", json!({ "limit": limit })).await?),
        WikiCmd::Resolve { url } => print_json(&b.call(c, "wiki_resolve", json!({ "input": url })).await?),
        WikiCmd::Versions { page } => print_json(&b.call(c, "wiki_versions", json!({ "page": page })).await?),
        WikiCmd::Attachments { page } => print_json(&b.call(c, "wiki_attachments", json!({ "page": page })).await?),
        WikiCmd::Upload { page, file } => {
            b.call(c, "wiki_upload_attachment", json!({ "page": page, "path": file })).await?;
            if json_mode {
                print_json(&json!({ "ok": true, "page": page, "path": file }));
            } else {
                println!("✓ 已上传附件至 Wiki 页面 {page}：{file}");
            }
        }
        WikiCmd::Comments { page } => print_json(&b.call(c, "wiki_comments", json!({ "page": page })).await?),
        WikiCmd::Diff { page, from, to } => {
            let d = b.call(c, "wiki_diff", json!({ "page": page, "from": from, "to": to })).await?;
            if json_mode { print_json(&d) } else { println!("{}", d.as_str().unwrap_or_default()) }
        }
        WikiCmd::EditPrepare { page } => print_json(&b.call(c, "wiki_agent_prepare_edit", json!({ "page": page })).await?),
        WikiCmd::EditPreview { edit_token, body, body_file } => {
            let content = read_body_input(body, body_file)?;
            print_json(
                &b.call(
                    c,
                    "wiki_agent_preview_edit",
                    json!({ "editToken": edit_token, "markdown": content }),
                )
                .await?,
            );
        }
        WikiCmd::EditCommit { edit_token, xhtml_file, title, message, commit } => {
            let xhtml = read_body_input(None, Some(xhtml_file))?;
            print_json(
                &b.call(
                    c,
                    "wiki_agent_commit_edit",
                    json!({ "editToken": edit_token, "title": title, "editableXhtml": xhtml, "message": message, "dryRun": !commit }),
                )
                .await?,
            );
        }
        WikiCmd::Create { space, parent, title, body, body_file } => {
            let md = read_body_input(body, body_file)?;
            print_json(&b.call(c, "wiki_create_markdown", json!({ "space": space, "parent": parent, "title": title, "markdown": md })).await?);
        }
        WikiCmd::Comment { page, body, parent, markdown } => {
            print_json(&b.call(c, "wiki_add_comment", json!({ "page": page, "parent": parent, "text": body, "markdown": markdown })).await?);
        }
        WikiCmd::TaskCheck { page, task_id, undo } => {
            let done = !undo;
            b.call(c, "wiki_set_task", json!({ "page": page, "task": task_id, "done": done })).await?;
            if json_mode {
                print_json(&json!({ "ok": true, "page": page, "taskId": task_id, "done": done }));
            } else {
                println!("✓ 已更新 Wiki 内联任务状态");
            }
        }
        WikiCmd::Index { cmd } => match cmd {
            WikiIndexCmd::Status => print_json(&b.call(c, "wiki_index_status", json!({})).await?),
            WikiIndexCmd::Sync => print_json(&b.call(c, "wiki_index_sync", json!({ "wait": true })).await?),
            WikiIndexCmd::Rebuild => print_json(&b.call(c, "wiki_index_rebuild", json!({})).await?),
            WikiIndexCmd::Search { text, space, limit } => {
                print_json(
                    &b.call(
                        c,
                        "wiki_search",
                        json!({ "query": { "text": text, "space": space, "mine": false, "days": 0, "kind": "", "limit": limit }, "server": false, "start": 0 }),
                    )
                    .await?,
                )
            }
        },
    }
    Ok(())
}

pub async fn run_gitlab(
    b: &HybridBackend,
    c: &CallerInfo,
    cmd: GitlabCmd,
    _json_mode: bool,
) -> Result<()> {
    match cmd {
        GitlabCmd::Me => print_json(&b.call(c, "gl_me", json!({})).await?),
        GitlabCmd::Projects { search, pagination } => {
            if pagination.requested() {
                return paginated(
                    b,
                    c,
                    "projects",
                    json!({"search":search}),
                    pagination.page,
                    pagination.per_page,
                )
                .await;
            }
            print_json(
                &b.call(c, "gl_projects", json!({ "search": search }))
                    .await?,
            );
        }
        GitlabCmd::Project { id_or_path } => {
            let params = match id_or_path.parse::<u64>() {
                Ok(id) => json!({ "id": id }),
                Err(_) => json!({ "path": id_or_path }),
            };
            print_json(&b.call(c, "gl_project", params).await?);
        }
        GitlabCmd::Branches {
            project_id,
            search,
            pagination,
        } => {
            if pagination.requested() {
                return paginated(
                    b,
                    c,
                    "branches",
                    json!({"project":project_id,"search":search}),
                    pagination.page,
                    pagination.per_page,
                )
                .await;
            }
            print_json(
                &b.call(
                    c,
                    "gl_branches",
                    json!({ "project": project_id, "search": search }),
                )
                .await?,
            )
        }
        GitlabCmd::Tree {
            project_id,
            git_ref,
            path,
            pagination,
        } => {
            if pagination.requested() {
                return paginated(
                    b,
                    c,
                    "tree",
                    json!({"project":project_id,"ref":git_ref,"path":path}),
                    pagination.page,
                    pagination.per_page,
                )
                .await;
            }
            print_json(
                &b.call(
                    c,
                    "gl_tree",
                    json!({ "project": project_id, "gitRef": git_ref, "path": path }),
                )
                .await?,
            )
        }
        GitlabCmd::File {
            project_id,
            git_ref,
            path,
        } => print_json(
            &b.call(
                c,
                "gl_file",
                json!({ "project": project_id, "gitRef": git_ref, "path": path }),
            )
            .await?,
        ),
        GitlabCmd::Commits {
            project_id,
            git_ref,
            path,
            page,
            per_page,
        } => {
            if per_page.is_some() {
                let page =
                    u32::try_from(page).map_err(|_| Error::Other("page 超出允许范围".into()))?;
                return paginated(
                    b,
                    c,
                    "commits",
                    json!({"project":project_id,"ref_name":git_ref,"path":path}),
                    Some(page),
                    per_page,
                )
                .await;
            }
            print_json(
                &b.call(
                    c,
                    "gl_commits",
                    json!({ "project": project_id, "gitRef": git_ref, "path": path, "page": page }),
                )
                .await?,
            )
        }
        GitlabCmd::Commit { project_id, sha } => print_json(
            &b.call(c, "gl_commit", json!({ "project": project_id, "sha": sha }))
                .await?,
        ),
        GitlabCmd::Compare {
            project_id,
            from,
            to,
        } => print_json(
            &b.call(
                c,
                "gl_compare",
                json!({ "project": project_id, "from": from, "to": to }),
            )
            .await?,
        ),
        GitlabCmd::Pipelines {
            project,
            git_ref,
            limit,
            pagination,
        } => {
            if pagination.requested() {
                let per_page = pagination.per_page.or(Some(limit.clamp(1, 100) as u32));
                return paginated(
                    b,
                    c,
                    "pipelines",
                    json!({"project":project,"ref":git_ref}),
                    pagination.page,
                    per_page,
                )
                .await;
            }
            let pid = resolve_gitlab_project_id(b, c, &project).await?;
            print_json(
                &b.call(
                    c,
                    "gl_pipelines",
                    json!({ "projectId": pid, "refName": git_ref, "perPage": limit }),
                )
                .await?,
            );
        }
        GitlabCmd::Jobs {
            project,
            pipeline_id,
            pagination,
        } => {
            if pagination.requested() {
                return paginated(
                    b,
                    c,
                    "jobs",
                    json!({"project":project,"pipeline_id":pipeline_id}),
                    pagination.page,
                    pagination.per_page,
                )
                .await;
            }
            let pid = resolve_gitlab_project_id(b, c, &project).await?;
            print_json(
                &b.call(
                    c,
                    "gl_pipeline_jobs",
                    json!({ "projectId": pid, "pipelineId": pipeline_id }),
                )
                .await?,
            );
        }
        GitlabCmd::Read { cmd } => return cmd.run(b, c).await,
        GitlabCmd::Write { cmd } => return cmd.run(b, c).await,
        GitlabCmd::Mr { cmd } => {
            match cmd {
                MrCmd::List {
                    scope,
                    state,
                    project,
                    search,
                    labels,
                    milestone,
                    pagination,
                } => {
                    if pagination.requested()
                        || labels.is_some()
                        || milestone.is_some()
                        || (scope.is_some() && project.is_some())
                    {
                        return paginated(b, c, "merge_requests", json!({"scope":scope,"state":state,"project":project,"search":search,"labels":labels,"milestone":milestone}), pagination.page, pagination.per_page).await;
                    }
                    let q = json!({ "state": state, "search": search });
                    if let Some(proj) = project {
                        print_json(
                            &b.call(
                                c,
                                "gl_project_merge_requests",
                                json!({ "project": proj, "query": q }),
                            )
                            .await?,
                        );
                    } else {
                        print_json(&b.call(c, "gl_merge_requests", json!({ "scope": scope.as_deref().unwrap_or("reviewer"), "query": q })).await?);
                    }
                }
                MrCmd::Get { project, iid } => print_json(
                    &b.call(
                        c,
                        "gl_merge_request",
                        json!({ "project": project, "iid": iid }),
                    )
                    .await?,
                ),
                MrCmd::Context { project, iid } => print_json(
                    &b.call(
                        c,
                        "gl_mr_context",
                        json!({ "project": project, "iid": iid }),
                    )
                    .await?,
                ),
                MrCmd::Diff { project, iid } => print_json(
                    &b.call(
                        c,
                        "gl_mr_changes",
                        json!({ "project": project, "iid": iid }),
                    )
                    .await?,
                ),
                MrCmd::Discussions {
                    project,
                    iid,
                    pagination,
                } => {
                    if pagination.requested() {
                        return paginated(
                            b,
                            c,
                            "mr_discussions",
                            json!({"project":project,"iid":iid}),
                            pagination.page,
                            pagination.per_page,
                        )
                        .await;
                    }
                    print_json(
                        &b.call(
                            c,
                            "gl_mr_discussions",
                            json!({ "project": project, "iid": iid }),
                        )
                        .await?,
                    );
                }
                MrCmd::Create {
                    project,
                    source,
                    target,
                    title,
                    description,
                    squash,
                    remove_source,
                } => {
                    print_json(
                        &b.call(
                            c,
                            "gl_mr_create",
                            json!({
                                "project": project,
                                "mr": {
                                    "sourceBranch": source,
                                    "targetBranch": target,
                                    "title": title,
                                    "description": description,
                                    "squash": squash,
                                    "removeSourceBranch": remove_source
                                }
                            }),
                        )
                        .await?,
                    );
                }
                MrCmd::Note {
                    project,
                    iid,
                    body,
                    position,
                    position_file,
                } => {
                    let position: Option<Value> = if position.is_some() || position_file.is_some() {
                        let value: Value =
                            serde_json::from_str(&read_body_input(position, position_file)?)?;
                        if !value.is_object() {
                            return Err(Error::Other("行级评论坐标必须是 JSON 对象".into()));
                        }
                        Some(value)
                    } else {
                        None
                    };
                    print_json(&b.call(c, "gl_mr_add_note", json!({ "project": project, "iid": iid, "body": body, "position": position })).await?);
                }
                MrCmd::Reply {
                    project,
                    iid,
                    discussion,
                    body,
                } => {
                    print_json(&b.call(c, "gl_mr_reply", json!({"project":project,"iid":iid,"discussion":discussion,"body":body})).await?);
                }
                MrCmd::Resolve {
                    project,
                    iid,
                    discussion,
                    undo,
                } => {
                    print_json(&b.call(c, "gl_mr_resolve", json!({"project":project,"iid":iid,"discussion":discussion,"resolved":!undo})).await?);
                }
                MrCmd::Update {
                    project,
                    iid,
                    title,
                    description,
                    target,
                    state,
                    labels,
                    reviewer_ids,
                    clear_reviewers,
                    assignee_ids,
                    clear_assignees,
                    milestone_id,
                } => {
                    let reviewers = if clear_reviewers {
                        Some(Vec::new())
                    } else {
                        reviewer_ids
                    };
                    let assignees = if clear_assignees {
                        Some(Vec::new())
                    } else {
                        assignee_ids
                    };
                    let update = json!({"title":title,"description":description,"targetBranch":target,"stateEvent":state,"labels":labels,"reviewerIds":reviewers,"assigneeIds":assignees,"milestoneId":milestone_id});
                    print_json(
                        &b.call(
                            c,
                            "gl_mr_update",
                            json!({"project":project,"iid":iid,"update":update}),
                        )
                        .await?,
                    );
                }
                MrCmd::Rebase {
                    project,
                    iid,
                    skip_ci,
                } => {
                    print_json(&b.call(c, "gl_write", json!({"action":"mr_rebase","arguments":{"project":project,"iid":iid,"skip_ci":skip_ci}})).await?);
                }
                MrCmd::Approve { project, iid, undo } => {
                    print_json(
                        &b.call(
                            c,
                            "gl_mr_approve",
                            json!({ "project": project, "iid": iid, "approve": !undo }),
                        )
                        .await?,
                    );
                }
                MrCmd::Merge {
                    project,
                    iid,
                    squash,
                    remove_source,
                    yes,
                } => {
                    if !yes {
                        return Err(Error::PolicyDenied(
                        "合并 Merge Request 属于不可逆操作，请核对目标分支后显式附加 `--yes` 确认执行".into(),
                    ));
                    }
                    print_json(
                    &b.call(
                        c,
                        "gl_mr_merge",
                        json!({ "project": project, "iid": iid, "options": { "squash": squash, "removeSourceBranch": remove_source, "sha": null } }),
                    )
                    .await?,
                );
                }
            }
        }
    }
    Ok(())
}

pub async fn run_coderef(b: &HybridBackend, c: &CallerInfo, cmd: CodeRefCmd) -> Result<()> {
    match cmd {
        CodeRefCmd::FromIssue { key } => {
            print_json(&b.call(c, "issue_code_refs", json!({ "key": key })).await?);
        }
        CodeRefCmd::ToIssues {
            project,
            mr,
            branch,
            sha,
            text,
        } => {
            print_json(
                &b.call(
                    c,
                    "code_related_issues",
                    json!({ "target": { "projectPath": project, "iid": mr, "branch": branch, "sha": sha, "text": text } }),
                )
                .await?,
            );
        }
    }
    Ok(())
}

pub async fn run_doctor(
    b: &HybridBackend,
    c: &CallerInfo,
    offline: bool,
    json_mode: bool,
) -> Result<()> {
    let ipc_pid = probe_desktop_ipc(&b.paths).await;
    let v = b
        .call(c, "doctor", json!({ "probeNetwork": !offline }))
        .await?;
    print_doctor(&v, ipc_pid, json_mode);
    Ok(())
}

pub async fn run_config(b: &HybridBackend, c: &CallerInfo, cmd: ConfigCmd) -> Result<()> {
    match cmd {
        ConfigCmd::Show => {
            let settings = b.call(c, "get_settings", json!({})).await?;
            let mcp = b.call(c, "mcp_get_settings", json!({})).await?;
            print_json(&json!({ "settings": settings, "mcp": mcp }));
        }
        ConfigCmd::SetUrl { service, url } => {
            let svc = parse_service(&service)?;
            let cur = b.call(c, "get_settings", json!({})).await?;
            let mut base_urls: HashMap<String, String> = HashMap::new();
            if let Some(arr) = cur.get("services").and_then(Value::as_array) {
                for item in arr {
                    if let (Some(k), Some(u)) = (
                        item.get("service").and_then(Value::as_str),
                        item.get("baseUrl").and_then(Value::as_str),
                    ) {
                        base_urls.insert(k.to_string(), u.to_string());
                    }
                }
            }
            base_urls.insert(svc.key().to_string(), url);
            let res = b
                .call(
                    c,
                    "save_settings",
                    json!({
                        "input": {
                            "proxy": cur["proxy"],
                            "baseUrls": base_urls,
                            "tokens": {},
                            "weeklyPage": cur["weeklyPageId"],
                            "weeklyPersonName": cur["weeklyPersonName"],
                            "webAccounts": {}
                        }
                    }),
                )
                .await?;
            print_json(&res);
        }
        ConfigCmd::SetProxy { proxy } => {
            let cur = b.call(c, "get_settings", json!({})).await?;
            let mut base_urls: HashMap<String, String> = HashMap::new();
            if let Some(arr) = cur.get("services").and_then(Value::as_array) {
                for item in arr {
                    if let (Some(k), Some(u)) = (
                        item.get("service").and_then(Value::as_str),
                        item.get("baseUrl").and_then(Value::as_str),
                    ) {
                        base_urls.insert(k.to_string(), u.to_string());
                    }
                }
            }
            let res = b
                .call(
                    c,
                    "save_settings",
                    json!({
                        "input": {
                            "proxy": proxy,
                            "baseUrls": base_urls,
                            "tokens": {},
                            "weeklyPage": cur["weeklyPageId"],
                            "weeklyPersonName": cur["weeklyPersonName"],
                            "webAccounts": {}
                        }
                    }),
                )
                .await?;
            print_json(&res);
        }
        ConfigCmd::SetIntelligence { enabled } => {
            let cur = b.call(c, "intelligence_get_settings", json!({})).await?;
            let mut config: seevon_core::IntelligenceConfig =
                serde_json::from_value(cur["config"].clone())?;
            config.enabled = enabled;
            let saved = b
                .call(c, "intelligence_save_settings", json!({ "config": config }))
                .await?;
            print_json(&saved);
        }
        ConfigCmd::Mcp {
            read_only,
            allow_write,
        } => {
            let cur: McpAccessConfig =
                serde_json::from_value(b.call(c, "mcp_get_settings", json!({})).await?)?;
            let allow_services = match allow_write {
                Some(raw) if raw.trim().eq_ignore_ascii_case("none") || raw.trim().is_empty() => {
                    Vec::new()
                }
                Some(raw) => raw
                    .split(',')
                    .filter(|s| !s.trim().is_empty())
                    .map(parse_service)
                    .collect::<Result<Vec<_>>>()?,
                None => cur.allow_write_services,
            };
            let next = McpAccessConfig {
                read_only: read_only.unwrap_or(cur.read_only),
                allow_write_services: allow_services,
                enabled_toolsets: cur.enabled_toolsets,
            };
            print_json(
                &b.call(c, "mcp_save_settings", json!({ "settings": next }))
                    .await?,
            );
        }
    }
    Ok(())
}

pub async fn run_auth(
    b: &HybridBackend,
    c: &CallerInfo,
    cmd: AuthCmd,
    json_mode: bool,
) -> Result<()> {
    match cmd {
        AuthCmd::Status => {
            let settings = b.call(c, "get_settings", json!({})).await?;
            let web = b.call(c, "web_access_status", json!({})).await?;
            print_json(&json!({ "services": settings["services"], "webAccess": web }));
        }
        AuthCmd::SetToken {
            service,
            token,
            stdin,
        } => {
            let svc = parse_service(&service)?;
            let tok = if stdin {
                read_body_input(None, Some("-".into()))?.trim().to_string()
            } else {
                token.ok_or_else(|| {
                    Error::Other("请传入 --token <TOKEN> 或使用 --stdin 从标准输入提供".into())
                })?
            };
            if tok.is_empty() {
                return Err(Error::Other("Token 不能为空".into()));
            }
            let cur = b.call(c, "get_settings", json!({})).await?;
            let mut base_urls: HashMap<String, String> = HashMap::new();
            if let Some(arr) = cur.get("services").and_then(Value::as_array) {
                for item in arr {
                    if let (Some(k), Some(u)) = (
                        item.get("service").and_then(Value::as_str),
                        item.get("baseUrl").and_then(Value::as_str),
                    ) {
                        base_urls.insert(k.to_string(), u.to_string());
                    }
                }
            }
            let mut tokens = HashMap::new();
            tokens.insert(svc.key().to_string(), tok);
            let saved = b
                .call(
                    c,
                    "save_settings",
                    json!({
                        "input": {
                            "proxy": cur["proxy"],
                            "baseUrls": base_urls,
                            "tokens": tokens,
                            "weeklyPage": cur["weeklyPageId"],
                            "weeklyPersonName": cur["weeklyPersonName"],
                            "webAccounts": {}
                        }
                    }),
                )
                .await?;
            if json_mode {
                print_json(&json!({
                    "ok": true,
                    "service": svc.key(),
                    "label": svc.label(),
                    "hasToken": true,
                    "settings": saved,
                }));
            } else {
                println!("✓ 已保存 {} 的认证 Token", svc.label());
            }
        }
        AuthCmd::ClearToken { service } => {
            let svc = parse_service(&service)?;
            let saved = b.call(c, "clear_token", json!({ "service": svc })).await?;
            if json_mode {
                print_json(&json!({
                    "ok": true,
                    "service": svc.key(),
                    "label": svc.label(),
                    "hasToken": false,
                    "settings": saved,
                }));
            } else {
                println!("✓ 已清除 {} 的 Token", svc.label());
            }
        }
        AuthCmd::Test { service } => {
            let list = match service {
                Some(raw) => vec![parse_service(&raw)?],
                None => {
                    let cur = b.call(c, "get_settings", json!({})).await?;
                    let configured: Vec<Service> = cur
                        .get("services")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter(|item| {
                                    let has_url = item
                                        .get("baseUrl")
                                        .and_then(Value::as_str)
                                        .is_some_and(|u| !u.trim().is_empty());
                                    let has_tok = item
                                        .get("hasToken")
                                        .and_then(Value::as_bool)
                                        .unwrap_or(false);
                                    has_url || has_tok
                                })
                                .filter_map(|item| {
                                    item.get("service")
                                        .and_then(Value::as_str)
                                        .and_then(|s| parse_service(s).ok())
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    if configured.is_empty() {
                        Service::ALL.to_vec()
                    } else {
                        configured
                    }
                }
            };

            let mut results = Vec::with_capacity(list.len());
            let mut first_err: Option<Error> = None;
            for svc in list {
                match b
                    .call(c, "test_connection", json!({ "service": svc }))
                    .await
                {
                    Ok(info) => {
                        if !json_mode {
                            println!(
                                "✓ {:<10} {} ({}) 版本 {}",
                                svc.label(),
                                s(&info, "displayName"),
                                s(&info, "username"),
                                info.get("serverVersion")
                                    .and_then(Value::as_str)
                                    .unwrap_or("未知")
                            );
                        }
                        results.push(json!({
                            "service": svc.key(),
                            "label": svc.label(),
                            "ok": true,
                            "connected": true,
                            "info": info,
                        }));
                    }
                    Err(e) => {
                        if !json_mode {
                            println!("✗ {:<10} {e}", svc.label());
                        }
                        results.push(json!({
                            "service": svc.key(),
                            "label": svc.label(),
                            "ok": false,
                            "connected": false,
                            "code": crate::output::error_code_str(&e),
                            "error": e.to_string(),
                        }));
                        if first_err.is_none() {
                            first_err = Some(e);
                        }
                    }
                }
            }

            if json_mode {
                print_json(&json!({
                    "ok": first_err.is_none(),
                    "results": results,
                }));
            }
            if let Some(err) = first_err {
                return Err(err);
            }
        }
        AuthCmd::UseLocalStore => {
            let res = b.call(c, "auth_use_local_store", json!({})).await?;
            if json_mode {
                print_json(&res);
            } else {
                let created = res.get("created").and_then(Value::as_bool).unwrap_or(false);
                let count = res
                    .get("migratedCount")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let path = s(&res, "path");
                if created {
                    println!(
                        "✓ 已切换为本机私有 0600 凭据存储：{path}（无损迁移 {count} 项凭据，后续重装零钥匙串弹窗）"
                    );
                } else {
                    println!("✓ 当前已启用本机私有 0600 凭据存储：{path}");
                }
            }
        }
    }
    Ok(())
}

fn build_mcp_override(
    caller_force_read_only: bool,
    read_only: bool,
    toolsets: Vec<String>,
    allow_write: Vec<String>,
) -> Result<Option<seevon_core::McpPolicyOverride>> {
    let effective_read_only = caller_force_read_only || read_only;
    if !effective_read_only && toolsets.is_empty() && allow_write.is_empty() {
        return Ok(None);
    }
    let enabled_toolsets = if toolsets.is_empty() {
        None
    } else {
        for ts in &toolsets {
            if !ALL_TOOLSETS.iter().any(|k| k.eq_ignore_ascii_case(ts)) {
                return Err(Error::Other(format!(
                    "未知的工具集 `{ts}`（可选：{}）",
                    ALL_TOOLSETS.join(", ")
                )));
            }
        }
        Some(toolsets)
    };
    let allow_write_services = if allow_write.is_empty() {
        None
    } else if allow_write.len() == 1 && allow_write[0].trim().eq_ignore_ascii_case("none") {
        Some(Vec::new())
    } else {
        let services = allow_write
            .into_iter()
            .filter(|s| !s.trim().is_empty())
            .map(|s| parse_service(&s))
            .collect::<Result<Vec<_>>>()?;
        Some(services)
    };
    Ok(Some(seevon_core::McpPolicyOverride {
        read_only: effective_read_only.then_some(true),
        allow_write_services,
        enabled_toolsets,
    }))
}

pub async fn run_mcp(
    backend: Arc<HybridBackend>,
    caller: &CallerInfo,
    cmd: McpCmd,
    json_mode: bool,
) -> Result<()> {
    match cmd {
        McpCmd::Serve {
            read_only,
            toolsets,
            allow_write,
        } => {
            let policy_override =
                build_mcp_override(caller.force_read_only, read_only, toolsets, allow_write)?;
            serve_stdio(
                backend,
                McpServerOptions {
                    policy_override,
                    ..Default::default()
                },
            )
            .await
        }
        McpCmd::Tools {
            read_only,
            toolsets,
            allow_write,
        } => {
            let ov = build_mcp_override(caller.force_read_only, read_only, toolsets, allow_write)?;
            let base: McpAccessConfig =
                serde_json::from_value(backend.call(caller, "mcp_get_settings", json!({})).await?)?;
            let policy = base.with_override(ov.as_ref());
            let catalog = seevon_mcp::tools::catalog();
            let active: Vec<Value> = catalog
                .iter()
                .filter(|t| t.is_enabled(&policy))
                .map(|t| {
                    json!({
                        "name": t.name,
                        "toolset": t.toolset,
                        "risk": t.risk.label(),
                        "description": t.description
                    })
                })
                .collect();
            if json_mode {
                print_json(&Value::Array(active));
            } else {
                println!(
                    "当前策略下启用 {} / {} 个 MCP 工具：",
                    active.len(),
                    catalog.len()
                );
                for t in active {
                    println!(
                        "  [{:<10}] {:<28} ({})",
                        s(&t, "toolset"),
                        s(&t, "name"),
                        s(&t, "risk")
                    );
                }
            }
            Ok(())
        }
        McpCmd::Install {
            target,
            allow_write,
            read_only,
        } => {
            let normalized_target = target.trim().to_ascii_lowercase();
            const VALID_TARGETS: &[&str] = &[
                "snippet",
                "claude-code",
                "codex",
                "antigravity",
                "cursor",
                "claude-desktop",
                "path",
            ];
            if !VALID_TARGETS.contains(&normalized_target.as_str()) {
                return Err(Error::Other(format!(
                    "未知的 --target `{target}`（可选：{}）",
                    VALID_TARGETS.join(" / ")
                )));
            }
            if !allow_write.is_empty()
                && !(allow_write.len() == 1 && allow_write[0].trim().eq_ignore_ascii_case("none"))
            {
                for raw in allow_write.iter().filter(|s| !s.trim().is_empty()) {
                    parse_service(raw)?;
                }
            }

            let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("seevon"));
            let mut mcp_args = vec!["mcp".to_string(), "serve".to_string()];
            if read_only {
                mcp_args.push("--read-only".into());
            }
            if !allow_write.is_empty() {
                mcp_args.push("--allow-write".into());
                mcp_args.push(allow_write.join(","));
            }

            if normalized_target == "path" {
                let home = std::env::var_os("HOME")
                    .or_else(|| std::env::var_os("USERPROFILE"))
                    .map(PathBuf::from)
                    .ok_or_else(|| Error::Other("无法解析用户主目录".into()))?;
                let link = home.join(".local").join("bin").join(if cfg!(windows) {
                    "seevon.exe"
                } else {
                    "seevon"
                });
                if let Some(p) = link.parent() {
                    std::fs::create_dir_all(p)?;
                }
                let use_copy = cfg!(not(unix)) || is_appimage_runtime(&exe);
                let method = if use_copy {
                    copy_executable_atomically(&exe, &link)?;
                    "copy"
                } else {
                    if (link.exists() || link.symlink_metadata().is_ok()) && link != exe {
                        let _ = std::fs::remove_file(&link);
                    }
                    #[cfg(unix)]
                    if link != exe {
                        std::os::unix::fs::symlink(&exe, &link)?;
                    }
                    "symlink"
                };
                if json_mode {
                    print_json(&json!({
                        "ok": true,
                        "target": "path",
                        "method": method,
                        "installedPath": link.to_string_lossy(),
                        "sourcePath": exe.to_string_lossy(),
                    }));
                } else if use_copy {
                    println!(
                        "✓ 已复制可执行文件：{} <- {}",
                        link.display(),
                        exe.display()
                    );
                } else {
                    println!("✓ 已安装命令软链：{} -> {}", link.display(), exe.display());
                }
                return Ok(());
            }

            let cmd_str = exe.to_string_lossy().into_owned();
            let snippet = json!({
                "mcpServers": {
                    "seevon": {
                        "command": cmd_str,
                        "args": mcp_args
                    }
                }
            });
            match normalized_target.as_str() {
                "claude-code" => {
                    let shell_cmd = format!(
                        "claude mcp add seevon -- \"{}\" {}",
                        cmd_str,
                        mcp_args.join(" ")
                    );
                    if json_mode {
                        print_json(&json!({
                            "target": "claude-code",
                            "command": cmd_str,
                            "args": mcp_args,
                            "cliCommand": shell_cmd,
                            "mcpServers": snippet["mcpServers"],
                        }));
                    } else {
                        println!("{shell_cmd}");
                    }
                }
                "codex" => {
                    let quoted_args: Vec<String> =
                        mcp_args.iter().map(|a| format!("\"{a}\"")).collect();
                    let toml_snippet = format!(
                        "[mcp_servers.seevon]\ncommand = \"{}\"\nargs = [{}]",
                        cmd_str,
                        quoted_args.join(", ")
                    );
                    if json_mode {
                        print_json(&json!({
                            "target": "codex",
                            "command": cmd_str,
                            "args": mcp_args,
                            "toml": toml_snippet,
                        }));
                    } else {
                        println!("{toml_snippet}");
                    }
                }
                _ => print_json(&snippet),
            }
            Ok(())
        }
    }
}

pub fn print_completions(shell: &str) -> Result<()> {
    let subs = "today search worklog activity todo note kb weekly jira wiki gitlab gl coderef task daemon webhook sync backup restore doctor config auth audit preview mcp completions";
    match shell {
        "zsh" => println!(
            "#compdef seevon\n_seevon() {{\n  local -a subcmds\n  subcmds=({subs})\n  if (( CURRENT == 2 )); then\n    _describe 'command' subcmds\n  fi\n}}\ncompdef _seevon seevon"
        ),
        "bash" => println!(
            "_seevon_completions() {{\n  if [ \"${{#COMP_WORDS[@]}}\" == \"2\" ]; then\n    COMPREPLY=($(compgen -W \"{subs}\" -- \"${{COMP_WORDS[1]}}\"))\n  fi\n}}\ncomplete -F _seevon_completions seevon"
        ),
        "fish" => {
            for sub in subs.split_whitespace() {
                println!("complete -c seevon -n '__fish_use_subcommand' -a '{sub}'");
            }
        }
        "powershell" => println!(
            "Register-ArgumentCompleter -Native -CommandName seevon -ScriptBlock {{ param($wordToComplete) @({}) | Where-Object {{ $_ -like \"$wordToComplete*\" }} }}",
            subs.split_whitespace()
                .map(|s| format!("'{s}'"))
                .collect::<Vec<_>>()
                .join(",")
        ),
        other => {
            return Err(Error::Other(format!(
                "不支持的 Shell：{other}（可选 zsh / bash / fish / powershell）"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn detects_appimage_mount_paths() {
        assert!(is_appimage_runtime(Path::new(
            "/tmp/.mount_SeevonAbCdEf/usr/bin/seevon"
        )));
        if std::env::var_os("APPIMAGE").is_none() {
            assert!(!is_appimage_runtime(Path::new("/usr/local/bin/seevon")));
        }
    }
}
