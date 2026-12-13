//! `seevon` 统一命令行与 MCP Server 入口。

mod commands_ext;
mod commands_gitlab;
mod commands_webhook;
mod commands_ws;
mod output;

use std::sync::Arc;

use clap::{Parser, Subcommand};
use seevon_application::{CallerInfo, ExecutionMode, HybridBackend};
use seevon_core::Result;
use serde_json::json;

use commands_ext::{AuthCmd, CodeRefCmd, ConfigCmd, GitlabCmd, JiraCmd, McpCmd, WikiCmd};
use commands_webhook::WebhookCmd;
use commands_ws::{ActivityCmd, KbCmd, NoteCmd, TodoCmd, WeeklyCmd};
#[cfg(feature = "intelligence")]
use commands_ws::{DaemonCmd, TaskCmd};

#[derive(Parser, Debug)]
#[command(
    name = "seevon",
    version,
    about = "Seevon（思沃）智能工作空间命令行与 MCP 服务端",
    propagate_version = true
)]
struct Cli {
    /// 以结构化 JSON 输出结果（供脚本与 Agent 调用）
    #[arg(long, global = true)]
    json: bool,

    /// 指定隔离配置/数据 Profile（也可通过环境变量 SEEVON_PROFILE 设置）
    #[arg(long, global = true)]
    profile: Option<String>,

    /// 忽略运行中的桌面端，强制使用进程内独立 SQLite/REST 直连模式
    #[arg(long, global = true, conflicts_with = "ipc_only")]
    standalone: bool,

    /// 要求必须通过运行中的 Seevon 桌面端本地 IPC 执行
    #[arg(long, global = true)]
    ipc_only: bool,

    /// 强制以只读模式执行，拦截所有本地或外部写操作（退出码 5）
    #[arg(long, global = true)]
    read_only: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// 查看“今天需要关注”的实时聚合事项
    Today,
    /// 全局跨源搜索（工作空间 + Jira + Wiki + GitLab）
    Search {
        query: String,
        #[arg(long, default_value = "all")]
        phase: String,
        #[arg(short, long, default_value_t = 10)]
        limit: usize,
    },
    /// 查看指定日期的跨系统个人工作记录（默认今天）
    Worklog { day: Option<String> },
    /// 查看、轮询或标记已读 Jira / Confluence 动态
    Activity {
        #[command(subcommand)]
        cmd: Option<ActivityCmd>,
    },
    /// 待办事项管理
    Todo {
        #[command(subcommand)]
        cmd: TodoCmd,
    },
    /// 个人笔记管理
    Note {
        /// 列出 30 天内已软删除的回收站笔记
        #[arg(long)]
        deleted: bool,
        #[command(subcommand)]
        cmd: Option<NoteCmd>,
    },
    /// 知识库管理、外部剪藏沉淀与发布到 Confluence
    Kb {
        /// 列出 30 天内已软删除的回收站知识库页面
        #[arg(long)]
        deleted: bool,
        #[command(subcommand)]
        cmd: Option<KbCmd>,
    },
    /// 个人周报读取、智能多源草稿生成与保存
    Weekly {
        #[command(subcommand)]
        cmd: WeeklyCmd,
    },
    /// Jira 连接器与本机全文问题索引
    Jira {
        #[command(subcommand)]
        cmd: JiraCmd,
    },
    /// Confluence / Wiki 连接器、无损局部编辑与本机索引
    Wiki {
        #[command(subcommand)]
        cmd: WikiCmd,
    },
    /// GitLab 仓库浏览、流水线与 Merge Request 审查
    #[command(visible_alias = "gl")]
    Gitlab {
        #[command(subcommand)]
        cmd: GitlabCmd,
    },
    /// Jira 问题 ↔ GitLab 代码双向关联追溯
    Coderef {
        #[command(subcommand)]
        cmd: CodeRefCmd,
    },
    /// 智能空间自主任务、工作流模板与关联图谱
    #[cfg(feature = "intelligence")]
    Task {
        #[command(subcommand)]
        cmd: TaskCmd,
    },
    /// 本机智能工作守护进程（保障窗口关闭或重启期间任务不中断）
    #[cfg(feature = "intelligence")]
    Daemon {
        #[command(subcommand)]
        cmd: DaemonCmd,
    },
    /// 立即触发一次 Seevon/v1/ 多设备文件夹同步
    Sync,
    /// 将本地工作空间 SQLite 数据库与资产一致备份至指定路径
    Backup { path: String },
    /// 从指定备份路径恢复本地工作空间
    Restore { path: String },
    /// 预览本地文档或表格附件（Excel/CSV/Word/ZIP/文本）
    Preview { path: String },
    /// 全链路连通性、数据库与桌面端 IPC 协同健康检查（兼容原 devtools ping）
    #[command(visible_alias = "ping")]
    Doctor {
        /// 跳过外部网络请求，仅检查本机配置与数据库
        #[arg(long)]
        offline: bool,
    },
    /// 连接器地址、代理与 MCP 默认访问策略配置
    Config {
        #[command(subcommand)]
        cmd: ConfigCmd,
    },
    /// 连接器凭据录入、清除与连通性测试
    Auth {
        #[command(subcommand)]
        cmd: AuthCmd,
    },
    /// 出站 Webhook 推送与事件自动化联动管理（Jira / GitLab MR / Wiki 动态主动回调）
    Webhook {
        #[command(subcommand)]
        cmd: Option<WebhookCmd>,
    },
    /// 查看本机 CLI / MCP 写操作审计记录
    Audit {
        #[arg(short, long, default_value_t = 30)]
        limit: u64,
    },
    /// MCP（Model Context Protocol）服务端与客户端配置工具
    Mcp {
        #[command(subcommand)]
        cmd: McpCmd,
    },
    /// 输出 Shell 自动补全脚本（zsh / bash / fish / powershell）
    Completions { shell: String },
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    let json_mode = cli.json;
    if let Err(err) = execute(cli).await {
        output::print_error(&err, json_mode);
        std::process::exit(output::exit_code_for(&err));
    }
}

async fn execute(cli: Cli) -> Result<()> {
    if let Commands::Completions { shell } = &cli.command {
        return commands_ext::print_completions(shell);
    }
    #[cfg(feature = "intelligence")]
    if let Commands::Daemon {
        cmd: DaemonCmd::Serve,
    } = &cli.command
    {
        let ctx = seevon_application::AppContext::open_standalone(cli.profile.as_deref())?;
        return seevon_application::intelligence::run_daemon_serve(ctx).await;
    }

    let mode = if cli.standalone {
        ExecutionMode::Standalone
    } else if cli.ipc_only {
        ExecutionMode::IpcOnly
    } else {
        ExecutionMode::Auto
    };
    let backend = Arc::new(HybridBackend::from_profile(cli.profile.as_deref(), mode)?);
    let caller = CallerInfo::cli(cli.read_only);
    let json_mode = cli.json;

    match cli.command {
        Commands::Today => commands_ws::run_today(&backend, &caller, json_mode).await,
        Commands::Search {
            query,
            phase,
            limit,
        } => commands_ws::run_search(&backend, &caller, query, phase, limit, json_mode).await,
        Commands::Worklog { day } => {
            commands_ws::run_worklog(&backend, &caller, day, json_mode).await
        }
        Commands::Activity { cmd } => {
            commands_ws::run_activity(&backend, &caller, cmd, json_mode).await
        }
        Commands::Todo { cmd } => commands_ws::run_todo(&backend, &caller, cmd, json_mode).await,
        Commands::Note { deleted, cmd } => {
            commands_ws::run_note(&backend, &caller, cmd, deleted, json_mode).await
        }
        Commands::Kb { deleted, cmd } => {
            commands_ws::run_kb(&backend, &caller, cmd, deleted, json_mode).await
        }
        Commands::Weekly { cmd } => {
            commands_ws::run_weekly(&backend, &caller, cmd, json_mode).await
        }
        Commands::Jira { cmd } => commands_ext::run_jira(&backend, &caller, cmd, json_mode).await,
        Commands::Wiki { cmd } => commands_ext::run_wiki(&backend, &caller, cmd, json_mode).await,
        Commands::Gitlab { cmd } => {
            commands_ext::run_gitlab(&backend, &caller, cmd, json_mode).await
        }
        Commands::Coderef { cmd } => commands_ext::run_coderef(&backend, &caller, cmd).await,
        #[cfg(feature = "intelligence")]
        Commands::Task { cmd } => commands_ws::run_task(&backend, &caller, cmd, json_mode).await,
        #[cfg(feature = "intelligence")]
        Commands::Daemon { cmd } => {
            commands_ws::run_daemon(&backend, &caller, cmd, json_mode).await
        }
        Commands::Sync => {
            let v = backend.call(&caller, "ws_sync", json!({})).await?;
            output::print_json(&v);
            Ok(())
        }
        Commands::Backup { path } => {
            let v = backend
                .call(&caller, "ws_backup", json!({ "path": path }))
                .await?;
            if json_mode {
                output::print_json(&v);
            } else {
                #[cfg(feature = "intelligence")]
                println!(
                    "✓ 已备份工作空间至 {}（待办 {} · 文档 {} · 任务 {}）",
                    output::s(&v, "path"),
                    output::u(&v, "todoCount"),
                    output::u(&v, "docCount"),
                    output::u(&v, "taskCount")
                );
                #[cfg(not(feature = "intelligence"))]
                println!(
                    "✓ 已备份工作空间至 {}（待办 {} · 文档 {}）",
                    output::s(&v, "path"),
                    output::u(&v, "todoCount"),
                    output::u(&v, "docCount")
                );
            }
            Ok(())
        }
        Commands::Restore { path } => {
            let v = backend
                .call(&caller, "ws_restore", json!({ "path": path }))
                .await?;
            if json_mode {
                output::print_json(&v);
            } else {
                #[cfg(feature = "intelligence")]
                println!(
                    "✓ 已从 {} 恢复工作空间（待办 {} · 文档 {} · 任务 {}）",
                    output::s(&v, "path"),
                    output::u(&v, "todoCount"),
                    output::u(&v, "docCount"),
                    output::u(&v, "taskCount")
                );
                #[cfg(not(feature = "intelligence"))]
                println!(
                    "✓ 已从 {} 恢复工作空间（待办 {} · 文档 {}）",
                    output::s(&v, "path"),
                    output::u(&v, "todoCount"),
                    output::u(&v, "docCount")
                );
            }
            Ok(())
        }
        Commands::Preview { path } => {
            let v = backend
                .call(&caller, "preview_local_file", json!({ "path": path }))
                .await?;
            output::print_json(&v);
            Ok(())
        }
        Commands::Doctor { offline } => {
            commands_ext::run_doctor(&backend, &caller, offline, json_mode).await
        }
        Commands::Config { cmd } => commands_ext::run_config(&backend, &caller, cmd).await,
        Commands::Auth { cmd } => commands_ext::run_auth(&backend, &caller, cmd, json_mode).await,
        Commands::Webhook { cmd } => {
            commands_webhook::run_webhook(&backend, &caller, cmd, json_mode).await
        }
        Commands::Audit { limit } => {
            let v = backend
                .call(&caller, "audit_logs", json!({ "limit": limit }))
                .await?;
            output::print_json(&v);
            Ok(())
        }
        Commands::Mcp { cmd } => commands_ext::run_mcp(backend, &caller, cmd, json_mode).await,
        Commands::Completions { .. } => unreachable!(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_command_schema_and_new_subcommands_parse_cleanly() {
        Cli::command().debug_assert();

        let cases: &[&[&str]] = &[
            &["seevon", "backup", "/tmp/ws.bak"],
            &["seevon", "restore", "/tmp/ws.bak"],
            &["seevon", "note", "--deleted"],
            &["seevon", "note", "list", "--deleted"],
            &["seevon", "note", "restore", "doc-1"],
            &["seevon", "kb", "--deleted"],
            &["seevon", "kb", "list", "--deleted"],
            &["seevon", "kb", "restore", "page-1"],
            &[
                "seevon",
                "jira",
                "create",
                "--fields-json",
                "{}",
                "--markdown",
            ],
            &[
                "seevon",
                "jira",
                "update",
                "ABC-1",
                "--fields-json",
                "{}",
                "--markdown",
            ],
            &[
                "seevon",
                "jira",
                "edit",
                "ABC-1",
                "--fields-json",
                "{}",
                "--markdown",
            ],
            &[
                "seevon",
                "jira",
                "comment",
                "ABC-1",
                "--body",
                "**ok**",
                "--markdown",
            ],
            &[
                "seevon",
                "jira",
                "transition",
                "ABC-1",
                "31",
                "--comment",
                "done",
                "--markdown",
            ],
            &["seevon", "jira", "create-projects"],
            &["seevon", "jira", "create-fields", "ABC", "10001"],
            &["seevon", "jira", "edit-fields", "ABC-1"],
            &["seevon", "jira", "upload", "ABC-1", "a.png", "b.log"],
            &["seevon", "wiki", "attachments", "12345"],
            &["seevon", "wiki", "upload", "12345", "arch.png"],
            &["seevon", "auth", "use-local-store"],
            &["seevon", "wiki", "comments", "12345"],
            &[
                "seevon",
                "gitlab",
                "pipelines",
                "group/repo",
                "--ref",
                "main",
            ],
            &["seevon", "gitlab", "jobs", "group/repo", "8899"],
            &[
                "seevon",
                "gitlab",
                "mr",
                "list",
                "--scope",
                "authored",
                "--page",
                "2",
                "--per-page",
                "20",
            ],
            &[
                "seevon",
                "gitlab",
                "mr",
                "update",
                "group/repo",
                "4",
                "--clear-reviewers",
                "--state",
                "reopen",
            ],
            &[
                "seevon",
                "gitlab",
                "read",
                "job-trace",
                "--project",
                "group/repo",
                "--job-id",
                "42",
            ],
            &[
                "seevon",
                "gitlab",
                "write",
                "issue-update",
                "--project",
                "group/repo",
                "--iid",
                "4",
                "--assignee-ids",
                "9",
                "--assignee-ids",
                "10",
            ],
            &["seevon", "webhook"],
            &["seevon", "webhook", "list"],
            &[
                "seevon",
                "webhook",
                "add",
                "--name",
                "OpenClaw",
                "--url",
                "http://127.0.0.1:18789/hook",
                "--format",
                "json",
                "--events",
                "jira.issue.assigned,gitlab.mr.review_requested",
                "--auto-todo",
            ],
            &[
                "seevon",
                "webhook",
                "test",
                "ep-1",
                "--event",
                "gitlab.mr.review_requested",
            ],
            &["seevon", "webhook", "poll"],
            &["seevon", "webhook", "deliveries", "--limit", "10"],
            &["seevon", "webhook", "retry", "deliv-1"],
        ];
        for argv in cases {
            Cli::try_parse_from(*argv).unwrap_or_else(|e| panic!("解析失败 {argv:?}: {e}"));
        }
        assert!(Cli::try_parse_from(["seevon", "daily"]).is_err());
        assert!(Cli::try_parse_from(["seevon", "gitlab", "read", "issue-create"]).is_err());
        #[cfg(feature = "intelligence")]
        {
            assert!(Cli::try_parse_from(["seevon", "task", "list"]).is_ok());
            assert!(Cli::try_parse_from(["seevon", "task", "steer", "t1", "fix test"]).is_ok());
            assert!(
                Cli::try_parse_from(["seevon", "task", "events", "--task-id", "t1", "--follow"])
                    .is_ok()
            );
            assert!(Cli::try_parse_from(["seevon", "daemon", "serve"]).is_ok());
            assert!(Cli::try_parse_from(["seevon", "daemon", "status"]).is_ok());
            assert!(Cli::try_parse_from(["seevon", "daemon", "stop"]).is_ok());
        }
        #[cfg(not(feature = "intelligence"))]
        {
            assert!(Cli::try_parse_from(["seevon", "task", "list"]).is_err());
            assert!(Cli::try_parse_from(["seevon", "daemon", "status"]).is_err());
        }
    }
}
