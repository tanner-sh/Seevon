//! 工作空间、概览、周报与智能空间子命令实现。

use std::io::Read;

use clap::Subcommand;
use seevon_application::{CallerInfo, HybridBackend};
use seevon_core::Result;
use seevon_domain::{
    CheckoutMode, ExecutionTrack, InteractionMode, PermissionMode, TaskExecutionConfig, TaskSource,
    TaskSourceKind, TaskSpec,
};
use serde_json::{Value, json};

use crate::output::{print_attention, print_docs, print_json, print_tasks, print_todos, s};

pub fn read_body_input(body: Option<String>, body_file: Option<String>) -> Result<String> {
    if let Some(path) = body_file {
        if path == "-" {
            let mut buf = String::new();
            std::io::stdin().read_to_string(&mut buf)?;
            return Ok(buf);
        }
        return Ok(std::fs::read_to_string(path)?);
    }
    Ok(body.unwrap_or_default())
}

#[derive(Subcommand, Debug)]
pub enum ActivityCmd {
    /// 查看本机缓存的互动动态
    List {
        #[arg(long)]
        unread: bool,
    },
    /// 主动轮询 Jira 与 Confluence 最新动态
    Poll,
    /// 将指定或全部动态标记为已读
    Read {
        #[arg(long)]
        all: bool,
        ids: Vec<String>,
    },
}

#[derive(Subcommand, Debug)]
pub enum TodoCmd {
    /// 列出待办事项（active / today / overdue / done / all / deleted）
    List {
        #[arg(short, long, default_value = "active")]
        filter: String,
    },
    /// 查看单条待办完整 JSON
    Get { id: String },
    /// 新建待办事项
    Add {
        title: String,
        #[arg(long)]
        due: Option<String>,
        #[arg(short, long, default_value_t = 0)]
        priority: i64,
        #[arg(long)]
        notes: Option<String>,
        #[arg(long)]
        jira: Option<String>,
    },
    /// 编辑已有待办
    Edit {
        id: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        due: Option<String>,
        #[arg(short, long)]
        priority: Option<i64>,
        #[arg(long)]
        notes: Option<String>,
    },
    /// 勾选完成（或 --undo 取消完成；若来自 Wiki 任务自动同步更新 Wiki）
    Done {
        id: String,
        #[arg(long)]
        undo: bool,
    },
    /// 软删除待办
    Rm { id: String },
    /// 从回收站恢复待办
    Restore { id: String },
    /// 按“分配给我的未解决问题”刷新待办
    SyncJira,
}

#[derive(Subcommand, Debug)]
pub enum NoteCmd {
    /// 列出全部笔记（加 --deleted 查看 30 天内已软删除笔记）
    List {
        #[arg(long)]
        tag: Option<String>,
        #[arg(long)]
        deleted: bool,
    },
    /// 读取笔记全文
    Get { id: String },
    /// 新建笔记
    Create {
        #[arg(short, long)]
        title: String,
        #[arg(short, long)]
        body: Option<String>,
        #[arg(long)]
        body_file: Option<String>,
        #[arg(long, value_delimiter = ',')]
        tags: Vec<String>,
        #[arg(long)]
        pinned: bool,
    },
    /// 编辑已有笔记
    Edit {
        id: String,
        #[arg(short, long)]
        title: Option<String>,
        #[arg(short, long)]
        body: Option<String>,
        #[arg(long)]
        body_file: Option<String>,
        #[arg(long, value_delimiter = ',')]
        tags: Option<Vec<String>>,
    },
    /// 软删除笔记
    Rm { id: String },
    /// 从回收站恢复已删除笔记
    Restore { id: String },
    /// 查看标签统计
    Tags,
}

#[derive(Subcommand, Debug)]
pub enum KbCmd {
    /// 列出知识库页面摘要（加 --deleted 查看 30 天内已软删除页面）
    List {
        #[arg(long)]
        deleted: bool,
    },
    /// 读取知识库页面全文
    Get { id: String },
    /// 在工作空间全文索引中搜索
    Search {
        query: String,
        #[arg(short, long, default_value_t = 20)]
        limit: u64,
    },
    /// 新建知识库页面
    Create {
        #[arg(short, long)]
        title: String,
        #[arg(long)]
        parent: Option<String>,
        #[arg(short, long)]
        body: Option<String>,
        #[arg(long)]
        body_file: Option<String>,
        #[arg(long, value_delimiter = ',')]
        tags: Vec<String>,
    },
    /// 编辑知识库页面
    Edit {
        id: String,
        #[arg(short, long)]
        title: Option<String>,
        #[arg(short, long)]
        body: Option<String>,
        #[arg(long)]
        body_file: Option<String>,
    },
    /// 移动知识库页面层级
    Move {
        id: String,
        #[arg(long)]
        parent: Option<String>,
    },
    /// 软删除知识库页面
    Rm { id: String },
    /// 从回收站恢复已删除知识库页面
    Restore { id: String },
    /// 查询指向某对象的反向链接
    Backlinks { system: String, key: String },
    /// 预览工作空间二进制资产
    AssetPreview {
        id: String,
        #[arg(long)]
        filename: Option<String>,
    },
    /// 将 Jira 问题完整剪藏沉淀为知识库页面
    ClipJira {
        key: String,
        #[arg(long)]
        parent: Option<String>,
    },
    /// 将 Confluence 页面剪藏（或更新剪藏）为知识库页面
    ClipWiki {
        page: String,
        #[arg(long)]
        parent: Option<String>,
        #[arg(long)]
        reclip: Option<String>,
    },
    /// 将知识库页面一键发布到 Confluence
    Publish {
        id: String,
        /// create | update | overwrite
        #[arg(long, default_value = "create")]
        mode: String,
        #[arg(long)]
        parent: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
pub enum WeeklyCmd {
    /// 读取线上周报页面指定或当前周小节
    Load {
        #[arg(long)]
        section: Option<String>,
    },
    /// 自动汇总 Jira / GitLab / Wiki / 待办生成本周周报草稿
    Draft {
        #[arg(long)]
        section: Option<String>,
    },
    /// 在周报页新建本周小节
    CreateWeek,
    /// 从 JSON 文件保存周报小节
    Save {
        #[arg(long)]
        file: String,
    },
}

#[derive(Subcommand, Debug)]
pub enum DaemonCmd {
    /// 在前台运行独立智能工作守护进程（监听 daemon.sock）
    Serve,
    /// 查看守护进程在线状态与活跃任务数
    Status,
    /// 启动后台独立守护进程
    Start,
    /// 优雅停止在线守护进程
    Stop,
}

#[derive(Subcommand, Debug)]
pub enum TaskCmd {
    /// 列出全部自主任务
    List,
    /// 查看自主任务详情
    Get { id: String },
    /// 查看自主任务完整工作台聚合视图
    Workbench { id: String },
    /// 节点操作，传入 JSON 或用 - 从标准输入读取
    Coordinate { id: String, input: String },
    /// 只读检查本机工作区及其直接子仓库
    WorkspacePreview { path: String },
    /// 列出多仓库任务组及逐仓状态
    GroupList,
    /// 创建多仓库任务组，传入 JSON 或用 - 从标准输入读取
    GroupCreate { input: String },
    /// 重试多仓库任务组内所有失败/已取消仓库
    GroupRetryFailed { group_id: String },
    /// 创建自主任务草稿或提交进入本机编排队列
    Create {
        objective: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long, default_value = "fast-thread-v1")]
        workflow: String,
        #[arg(long, default_value = "fast_thread")]
        track: String,
        #[arg(long, default_value = "build")]
        mode: String,
        #[arg(long, default_value = "auto_edit")]
        permission: String,
        #[arg(long, default_value = "isolated_worktree")]
        checkout: String,
        #[arg(long)]
        workspace: Option<String>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        profile_id: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        reasoning_effort: Option<String>,
        #[arg(long)]
        submit: bool,
        #[arg(long, value_delimiter = ';')]
        accept: Vec<String>,
        #[arg(long)]
        from_todo: Option<String>,
        #[arg(long)]
        from_jira: Option<String>,
    },
    /// 将草稿任务提交进入编排队列
    Submit { id: String },
    /// 向运行中会话注入实时引导（Steer；不支持时自动排队）
    Steer { id: String, message: String },
    /// 追加持久化排队追问（当前轮次完成后自动派发）
    Queue { id: String, message: String },
    /// 中断当前执行轮次
    Interrupt {
        id: String,
        #[arg(long)]
        reason: Option<String>,
    },
    /// 一键回退工作区至指定轮次隐藏检查点
    Revert { id: String, turn_seq: u32 },
    /// 查看任务三态结构化 Diff（branch / turn / unstaged）
    Diff {
        id: String,
        #[arg(long, default_value = "branch")]
        scope: String,
        #[arg(long)]
        turn_seq: Option<u32>,
    },
    /// 拉取或实时跟随（--follow）任务事件流
    Events {
        #[arg(long)]
        task_id: Option<String>,
        #[arg(long, default_value_t = 0)]
        after_seq: u64,
        #[arg(long, default_value_t = 200)]
        limit: u64,
        #[arg(short, long)]
        follow: bool,
    },
    /// 批准或拒绝挂起的审批请求
    Approve {
        id: String,
        approval_id: String,
        #[arg(long)]
        reject: bool,
        #[arg(long)]
        allow_session: bool,
        #[arg(long)]
        note: Option<String>,
    },
    /// 提交结构化澄清问题回答（JSON Map）
    Input {
        id: String,
        #[arg(long)]
        answers_json: String,
    },
    /// 运行 D-10 非 Agent 独立验收门禁
    Validate { id: String },
    /// 幂等落地已验证交付产物
    Deliver {
        id: String,
        #[arg(long)]
        apply_patch: bool,
        #[arg(long)]
        gitlab_project: Option<String>,
        #[arg(long)]
        target_branch: Option<String>,
    },
    /// 暂停任务
    Pause { id: String },
    /// 恢复任务
    Resume { id: String },
    /// 重试终态失败或已取消的任务
    Retry { id: String },
    /// 取消任务
    Cancel { id: String },
    /// 删除任务及隔离工作区与检查点引用
    Rm { id: String },
    /// 查看内置工作流模板
    Workflows,
    /// 自动探测本机已安装的 Agent CLI 与协议能力
    Providers,
    /// 查看已配置的 Agent Profiles
    Profiles,
    /// 新增或更新本机 Agent Profile（支持绑定隔离 BYOK API Key）
    ProfileSave {
        #[arg(long)]
        id: Option<String>,
        #[arg(long)]
        name: String,
        /// codex_cli | claude_code | acp_generic | open_code | gemini_cli | antigravity | deepseek_harness | custom
        #[arg(long, default_value = "codex_cli")]
        provider: String,
        #[arg(long)]
        role: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        reasoning_effort: Option<String>,
        #[arg(long)]
        executable: Option<String>,
        #[arg(long)]
        api_key: Option<String>,
    },
    /// 探测指定 Agent Profile 的可用模型与思考深度目录
    ProfileModels {
        id: String,
        #[arg(long)]
        refresh: bool,
    },
    /// 删除指定 Agent Profile 及其隔离密钥
    ProfileRm { id: String },
    /// 对指定 Agent Profile 执行连接与健康探测
    Probe { id: String },
    /// 查看任务审批记录
    Approvals {
        #[arg(value_name = "TASK_ID")]
        task_id: Option<String>,
        #[arg(long = "task-id", conflicts_with = "task_id")]
        task_id_flag: Option<String>,
    },
    /// 查看交付物记录
    Artifacts {
        #[arg(value_name = "TASK_ID")]
        task_id: Option<String>,
        #[arg(long = "task-id", conflicts_with = "task_id")]
        task_id_flag: Option<String>,
    },
    /// 查询对象关联关系
    Links {
        object_type: String,
        object_id: String,
    },
}

pub async fn run_today(b: &HybridBackend, c: &CallerInfo, json_mode: bool) -> Result<()> {
    let v = b.call(c, "today_attention", json!({})).await?;
    print_attention(&v, json_mode);
    Ok(())
}

pub async fn run_search(
    b: &HybridBackend,
    c: &CallerInfo,
    query: String,
    phase: String,
    limit: usize,
    json_mode: bool,
) -> Result<()> {
    let p = (phase != "all").then_some(phase);
    let v = b
        .call(
            c,
            "global_search",
            json!({ "query": query, "options": { "phase": p, "limit": limit } }),
        )
        .await?;
    if json_mode {
        print_json(&v);
        return Ok(());
    }
    if let Some(ws) = v
        .get("workspace")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
    {
        println!("=== 工作空间 ({}) ===", ws.len());
        for h in ws {
            println!("  [{}] {:<36} {}", s(h, "kind"), s(h, "id"), s(h, "title"));
        }
    }
    if let Some(issues) = v
        .get("issues")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
    {
        println!("=== Jira 问题 ({}) ===", issues.len());
        for h in issues {
            println!(
                "  {:<12} [{}] {}",
                s(h, "key"),
                s(&h["status"], "name"),
                s(h, "summary")
            );
        }
    }
    if let Some(pages) = v
        .get("pages")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
    {
        println!("=== Wiki 页面 ({}) ===", pages.len());
        for p in pages {
            println!("  {:<12} [{}] {}", s(p, "id"), s(p, "space"), s(p, "title"));
        }
    }
    if let Some(mrs) = v
        .get("mergeRequests")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
    {
        println!("=== GitLab MR ({}) ===", mrs.len());
        for m in mrs {
            println!(
                "  {:<24} [{}] {}",
                s(m, "reference"),
                s(m, "state"),
                s(m, "title")
            );
        }
    }
    Ok(())
}

pub async fn run_worklog(
    b: &HybridBackend,
    c: &CallerInfo,
    day: Option<String>,
    json_mode: bool,
) -> Result<()> {
    let v = b.call(c, "ws_worklog", json!({ "day": day })).await?;
    if json_mode {
        print_json(&v);
        return Ok(());
    }
    println!("工作记录 · {}", s(&v, "day"));
    let events = v
        .get("events")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if events.is_empty() {
        println!("  当日暂无记录。");
    } else {
        for e in events {
            let key = e
                .get("key")
                .and_then(Value::as_str)
                .filter(|k| !k.is_empty())
                .map(|k| format!(" [{k}]"))
                .unwrap_or_default();
            println!(
                "  • [{:<6} {:<10}]{} {} {}",
                s(&e, "system"),
                s(&e, "kind"),
                key,
                s(&e, "title"),
                s(&e, "detail")
            );
        }
    }
    Ok(())
}

pub async fn run_activity(
    b: &HybridBackend,
    c: &CallerInfo,
    cmd: Option<ActivityCmd>,
    json_mode: bool,
) -> Result<()> {
    match cmd.unwrap_or(ActivityCmd::List { unread: false }) {
        ActivityCmd::List { unread } => {
            let mut v = b.call(c, "jira_activity", json!({})).await?;
            if unread && let Some(arr) = v.get_mut("events").and_then(Value::as_array_mut) {
                arr.retain(|e| !e.get("read").and_then(Value::as_bool).unwrap_or(false));
            }
            print_json(&v);
        }
        ActivityCmd::Poll => {
            let v = b.call(c, "jira_activity_poll", json!({})).await?;
            print_json(&v);
        }
        ActivityCmd::Read { all, ids } => {
            let arg = if all || ids.is_empty() {
                Value::Null
            } else {
                json!(ids)
            };
            let v = b
                .call(c, "jira_activity_read", json!({ "ids": arg }))
                .await?;
            if json_mode {
                print_json(&v);
            } else {
                println!(
                    "✓ 已更新已读状态（剩余未读 {} 条）",
                    v["unread"].as_u64().unwrap_or(0)
                );
            }
        }
    }
    Ok(())
}

pub async fn run_todo(
    b: &HybridBackend,
    c: &CallerInfo,
    cmd: TodoCmd,
    json_mode: bool,
) -> Result<()> {
    match cmd {
        TodoCmd::List { filter } => {
            if filter == "deleted" {
                let v = b.call(c, "ws_deleted_todos", json!({ "days": 30 })).await?;
                print_todos(&v, json_mode);
            } else {
                let all = b.call(c, "ws_todos", json!({})).await?;
                let today = chrono::Local::now().format("%Y-%m-%d").to_string();
                let filtered: Vec<Value> = all
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|t| {
                        let done = t.get("done").and_then(Value::as_bool).unwrap_or(false);
                        let due = t.get("due").and_then(Value::as_str).unwrap_or("");
                        match filter.as_str() {
                            "active" => !done,
                            "done" => done,
                            "today" => !done && !due.is_empty() && due <= today.as_str(),
                            "overdue" => !done && !due.is_empty() && due < today.as_str(),
                            _ => true,
                        }
                    })
                    .collect();
                print_todos(&Value::Array(filtered), json_mode);
            }
        }
        TodoCmd::Get { id } => {
            let v = b.call(c, "ws_todo_get", json!({ "id": id })).await?;
            print_json(&v);
        }
        TodoCmd::Add {
            title,
            due,
            priority,
            notes,
            jira,
        } => {
            let input = json!({
                "title": title,
                "notes": notes.clone().unwrap_or_default(),
                "markdownNotes": notes.is_some(),
                "due": due,
                "priority": priority,
                "refSystem": jira.as_ref().map(|_| "jira"),
                "refKey": jira,
            });
            let v = b.call(c, "ws_save_todo", json!({ "input": input })).await?;
            if json_mode {
                print_json(&v);
            } else {
                println!("✓ 已创建待办 {}：{}", s(&v, "id"), s(&v, "title"));
            }
        }
        TodoCmd::Edit {
            id,
            title,
            due,
            priority,
            notes,
        } => {
            let mut patch = serde_json::Map::new();
            if let Some(t) = title {
                patch.insert("title".into(), json!(t));
            }
            if let Some(n) = notes {
                patch.insert("notes".into(), json!(n));
                patch.insert("markdownNotes".into(), json!(true));
            }
            if let Some(d) = due {
                patch.insert("due".into(), json!(d));
            }
            if let Some(p) = priority {
                patch.insert("priority".into(), json!(p));
            }
            let v = b
                .call(
                    c,
                    "ws_patch_todo",
                    json!({ "id": id, "patch": Value::Object(patch) }),
                )
                .await?;
            if json_mode {
                print_json(&v)
            } else {
                println!("✓ 已更新待办 {}", s(&v, "id"))
            }
        }
        TodoCmd::Done { id, undo } => {
            let v = b
                .call(c, "ws_set_todo_done", json!({ "id": id, "done": !undo }))
                .await?;
            if json_mode {
                print_json(&v)
            } else {
                println!("✓ 已更新待办状态：{}", s(&v, "title"))
            }
        }
        TodoCmd::Rm { id } => {
            b.call(c, "ws_delete_todo", json!({ "id": id })).await?;
            if json_mode {
                print_json(&json!({ "deleted": id }))
            } else {
                println!("✓ 已移入回收站：{id}")
            }
        }
        TodoCmd::Restore { id } => {
            let v = b.call(c, "ws_restore_todo", json!({ "id": id })).await?;
            if json_mode {
                print_json(&v)
            } else {
                println!("✓ 已恢复待办：{}", s(&v, "title"))
            }
        }
        TodoCmd::SyncJira => {
            let v = b.call(c, "ws_refresh_jira_todos", json!({})).await?;
            print_json(&v);
        }
    }
    Ok(())
}

pub async fn run_note(
    b: &HybridBackend,
    c: &CallerInfo,
    cmd: Option<NoteCmd>,
    top_deleted: bool,
    json_mode: bool,
) -> Result<()> {
    let resolved = cmd.unwrap_or(NoteCmd::List {
        tag: None,
        deleted: top_deleted,
    });
    match resolved {
        NoteCmd::List { tag, deleted } => {
            let v = if deleted || top_deleted {
                b.call(c, "ws_deleted_docs", json!({ "kind": "note", "days": 30 }))
                    .await?
            } else {
                b.call(c, "ws_docs", json!({ "kind": "note" })).await?
            };
            let list: Vec<Value> = v
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|d| match &tag {
                    Some(t) => d
                        .get("tags")
                        .and_then(Value::as_array)
                        .is_some_and(|arr| arr.iter().any(|x| x.as_str() == Some(t.as_str()))),
                    None => true,
                })
                .collect();
            print_docs(&Value::Array(list), json_mode);
        }
        NoteCmd::Get { id } => {
            let v = b.call(c, "ws_doc", json!({ "id": id })).await?;
            if json_mode {
                print_json(&v);
            } else {
                println!("# {}\n\n{}", s(&v, "title"), s(&v, "content"));
            }
        }
        NoteCmd::Create {
            title,
            body,
            body_file,
            tags,
            pinned,
        } => {
            let content = read_body_input(body, body_file)?;
            let v = b
                .call(
                    c,
                    "ws_save_doc",
                    json!({ "input": { "kind": "note", "title": title, "content": content, "tags": tags, "pinned": pinned } }),
                )
                .await?;
            if json_mode {
                print_json(&v)
            } else {
                println!("✓ 已创建笔记 {}", s(&v, "id"))
            }
        }
        NoteCmd::Edit {
            id,
            title,
            body,
            body_file,
            tags,
        } => {
            let mut patch = serde_json::Map::new();
            if let Some(t) = title {
                patch.insert("title".into(), json!(t));
            }
            if body.is_some() || body_file.is_some() {
                patch.insert("content".into(), json!(read_body_input(body, body_file)?));
            }
            if let Some(t) = tags {
                patch.insert("tags".into(), json!(t));
            }
            let v = b
                .call(
                    c,
                    "ws_patch_doc",
                    json!({ "id": id, "patch": Value::Object(patch) }),
                )
                .await?;
            if json_mode {
                print_json(&v)
            } else {
                println!("✓ 已保存笔记 {}", s(&v, "id"))
            }
        }
        NoteCmd::Rm { id } => {
            let n = b.call(c, "ws_delete_doc", json!({ "id": id })).await?;
            if json_mode {
                print_json(&json!({ "deleted": n }))
            } else {
                println!("✓ 已删除笔记：{id}")
            }
        }
        NoteCmd::Restore { id } => {
            let n = b.call(c, "ws_restore_doc", json!({ "id": id })).await?;
            if json_mode {
                print_json(&json!({ "restored": n, "id": id }));
            } else {
                println!("✓ 已恢复笔记：{id}（共 {n} 条）");
            }
        }
        NoteCmd::Tags => {
            let v = b.call(c, "ws_tags", json!({})).await?;
            print_json(&v);
        }
    }
    Ok(())
}

pub async fn run_kb(
    b: &HybridBackend,
    c: &CallerInfo,
    cmd: Option<KbCmd>,
    top_deleted: bool,
    json_mode: bool,
) -> Result<()> {
    let resolved = cmd.unwrap_or(KbCmd::List {
        deleted: top_deleted,
    });
    match resolved {
        KbCmd::List { deleted } => {
            let v = if deleted || top_deleted {
                b.call(c, "ws_deleted_docs", json!({ "kind": "page", "days": 30 }))
                    .await?
            } else {
                b.call(c, "ws_docs", json!({ "kind": "page" })).await?
            };
            print_docs(&v, json_mode);
        }
        KbCmd::Get { id } => {
            let v = b.call(c, "ws_doc", json!({ "id": id })).await?;
            if json_mode {
                print_json(&v)
            } else {
                println!("# {}\n\n{}", s(&v, "title"), s(&v, "content"))
            }
        }
        KbCmd::Search { query, limit } => {
            let v = b
                .call(c, "ws_search", json!({ "query": query, "limit": limit }))
                .await?;
            print_json(&v);
        }
        KbCmd::Create {
            title,
            parent,
            body,
            body_file,
            tags,
        } => {
            let content = read_body_input(body, body_file)?;
            let v = b
                .call(
                    c,
                    "ws_save_doc",
                    json!({ "input": { "kind": "page", "title": title, "content": content, "parentId": parent, "tags": tags } }),
                )
                .await?;
            if json_mode {
                print_json(&v)
            } else {
                println!("✓ 已创建知识库页面 {}", s(&v, "id"))
            }
        }
        KbCmd::Edit {
            id,
            title,
            body,
            body_file,
        } => {
            let mut patch = serde_json::Map::new();
            if let Some(t) = title {
                patch.insert("title".into(), json!(t));
            }
            if body.is_some() || body_file.is_some() {
                patch.insert("content".into(), json!(read_body_input(body, body_file)?));
            }
            let v = b
                .call(
                    c,
                    "ws_patch_doc",
                    json!({ "id": id, "patch": Value::Object(patch) }),
                )
                .await?;
            if json_mode {
                print_json(&v)
            } else {
                println!("✓ 已更新知识库页面 {}", s(&v, "id"))
            }
        }
        KbCmd::Move { id, parent } => {
            let v = b
                .call(
                    c,
                    "ws_move_doc",
                    json!({ "id": id, "parentId": parent, "sort": 0.0 }),
                )
                .await?;
            print_json(&v);
        }
        KbCmd::Rm { id } => {
            let n = b.call(c, "ws_delete_doc", json!({ "id": id })).await?;
            if json_mode {
                print_json(&json!({ "deleted": n }))
            } else {
                println!("✓ 已删除知识库页面（共 {n} 页）")
            }
        }
        KbCmd::Restore { id } => {
            let n = b.call(c, "ws_restore_doc", json!({ "id": id })).await?;
            if json_mode {
                print_json(&json!({ "restored": n, "id": id }));
            } else {
                println!("✓ 已恢复知识库页面：{id}（共 {n} 页）");
            }
        }
        KbCmd::Backlinks { system, key } => {
            let v = b
                .call(c, "ws_backlinks", json!({ "system": system, "key": key }))
                .await?;
            print_json(&v);
        }
        KbCmd::AssetPreview { id, filename } => {
            let v = b
                .call(
                    c,
                    "ws_preview_asset",
                    json!({ "id": id, "filename": filename }),
                )
                .await?;
            print_json(&v);
        }
        KbCmd::ClipJira { key, parent } => {
            let v = b
                .call(c, "kb_clip_jira", json!({ "key": key, "parentId": parent }))
                .await?;
            if json_mode {
                print_json(&v)
            } else {
                println!(
                    "✓ 已将 Jira {key} 沉淀为知识库页面 {} ({})",
                    s(&v, "id"),
                    s(&v, "title")
                )
            }
        }
        KbCmd::ClipWiki {
            page,
            parent,
            reclip,
        } => {
            let v = b
                .call(
                    c,
                    "kb_clip_wiki",
                    json!({ "page": page, "parentId": parent, "reclipDocId": reclip }),
                )
                .await?;
            if json_mode {
                print_json(&v)
            } else {
                println!(
                    "✓ 已剪藏 Wiki 页面为知识库文档 {} ({})",
                    s(&v, "id"),
                    s(&v, "title")
                )
            }
        }
        KbCmd::Publish { id, mode, parent } => {
            let v = b
                .call(
                    c,
                    "kb_publish_to_wiki",
                    json!({ "docId": id, "mode": mode, "parent": parent }),
                )
                .await?;
            if json_mode {
                print_json(&v)
            } else {
                println!("✓ 已发布到 Confluence：{}", s(&v, "url"))
            }
        }
    }
    Ok(())
}

pub async fn run_weekly(
    b: &HybridBackend,
    c: &CallerInfo,
    cmd: WeeklyCmd,
    json_mode: bool,
) -> Result<()> {
    match cmd {
        WeeklyCmd::Load { section } => {
            let v = b
                .call(c, "weekly_load", json!({ "section": section }))
                .await?;
            print_json(&v);
        }
        WeeklyCmd::Draft { section } => {
            let v = b
                .call(c, "weekly_draft", json!({ "section": section }))
                .await?;
            if json_mode {
                print_json(&v);
            } else {
                println!("周报草稿（{} ~ {}）", s(&v, "from"), s(&v, "to"));
                if let Some(groups) = v.get("groups").and_then(Value::as_array) {
                    for g in groups {
                        println!("\n### {}", s(g, "title"));
                        if let Some(items) = g.get("items").and_then(Value::as_array) {
                            for (i, item) in items.iter().enumerate() {
                                println!("  {}. {}", i + 1, s(item, "text"));
                            }
                        }
                    }
                }
            }
        }
        WeeklyCmd::CreateWeek => {
            let v = b.call(c, "weekly_create_week", json!({})).await?;
            print_json(&v);
        }
        WeeklyCmd::Save { file } => {
            let raw = read_body_input(None, Some(file))?;
            let input: Value = serde_json::from_str(&raw)?;
            let v = b.call(c, "weekly_save", json!({ "input": input })).await?;
            print_json(&v);
        }
    }
    Ok(())
}

pub async fn run_daemon(
    b: &HybridBackend,
    c: &CallerInfo,
    cmd: DaemonCmd,
    json_mode: bool,
) -> Result<()> {
    match cmd {
        DaemonCmd::Serve => unreachable!("handled directly in main"),
        DaemonCmd::Status => {
            let v = b.call(c, "daemon_status", json!({})).await?;
            if json_mode {
                print_json(&v);
            } else {
                println!(
                    "守护进程：{}（启用={} · PID={} · 活跃任务={}）",
                    if v["online"].as_bool().unwrap_or(false) {
                        "在线"
                    } else {
                        "离线"
                    },
                    v["enabled"].as_bool().unwrap_or(false),
                    v["pid"]
                        .as_u64()
                        .map(|p| p.to_string())
                        .unwrap_or_else(|| "-".into()),
                    v["activeTasks"].as_u64().unwrap_or(0),
                );
            }
        }
        DaemonCmd::Start => {
            let v = b.call(c, "daemon_start", json!({})).await?;
            if json_mode {
                print_json(&v);
            } else {
                println!(
                    "✓ 后台守护进程已就绪（PID={}）",
                    v["pid"].as_u64().unwrap_or(0)
                );
            }
        }
        DaemonCmd::Stop => {
            let v = b.call(c, "daemon_stop", json!({})).await?;
            if json_mode {
                print_json(&v);
            } else {
                println!("✓ 已停止后台守护进程");
            }
        }
    }
    Ok(())
}

pub async fn run_task(
    b: &HybridBackend,
    c: &CallerInfo,
    cmd: TaskCmd,
    json_mode: bool,
) -> Result<()> {
    match cmd {
        TaskCmd::List => {
            let v = b.call(c, "task_list", json!({})).await?;
            print_tasks(&v, json_mode);
        }
        TaskCmd::Get { id } => {
            let v = b.call(c, "task_get", json!({ "id": id })).await?;
            print_json(&v);
        }
        TaskCmd::Coordinate { id, input } => {
            let raw = if input == "-" {
                read_body_input(None, Some(input))?
            } else {
                input
            };
            let data: Value = serde_json::from_str(&raw)?;
            print_json(
                &b.call(c, "task_coordinate", json!({"id":id,"input":data}))
                    .await?,
            );
        }
        TaskCmd::WorkspacePreview { path } => {
            let path = std::fs::canonicalize(path)?;
            print_json(
                &b.call(c, "task_workspace_preview", json!({ "path": path }))
                    .await?,
            );
        }
        TaskCmd::GroupList => {
            print_json(&b.call(c, "task_group_list", json!({})).await?);
        }
        TaskCmd::GroupCreate { input } => {
            let raw = if input == "-" {
                read_body_input(None, Some(input))?
            } else {
                input
            };
            let data: Value = serde_json::from_str(&raw)?;
            print_json(
                &b.call(c, "task_group_create", json!({ "input": data }))
                    .await?,
            );
        }
        TaskCmd::GroupRetryFailed { group_id } => {
            print_json(
                &b.call(c, "task_group_retry_failed", json!({ "groupId": group_id }))
                    .await?,
            );
        }
        TaskCmd::Workbench { id } => {
            let v = b.call(c, "task_workbench", json!({ "id": id })).await?;
            print_json(&v);
        }
        TaskCmd::Create {
            objective,
            title,
            workflow,
            track,
            mode,
            permission,
            checkout,
            workspace,
            project,
            profile_id,
            model,
            reasoning_effort,
            submit,
            accept,
            from_todo,
            from_jira,
        } => {
            let source = if let Some(tid) = from_todo {
                TaskSource {
                    kind: TaskSourceKind::TodoDelegation,
                    ref_id: Some(tid),
                    ref_title: None,
                }
            } else if let Some(jkey) = from_jira {
                TaskSource {
                    kind: TaskSourceKind::Jira,
                    ref_id: Some(jkey),
                    ref_title: None,
                }
            } else {
                TaskSource::default()
            };
            let parsed_track = if track == "governed_workflow" {
                ExecutionTrack::GovernedWorkflow
            } else {
                ExecutionTrack::FastThread
            };
            let parsed_mode = if mode == "plan" {
                InteractionMode::Plan
            } else {
                InteractionMode::Build
            };
            let parsed_perm = match permission.as_str() {
                "supervised" => PermissionMode::Supervised,
                "auto" => PermissionMode::Auto,
                _ => PermissionMode::AutoEdit,
            };
            let parsed_checkout = match checkout.as_str() {
                "in_place_local" => CheckoutMode::InPlaceLocal,
                "scratch_workspace" => CheckoutMode::ScratchWorkspace,
                _ => CheckoutMode::IsolatedWorktree,
            };
            let spec = TaskSpec {
                source,
                objective,
                track: parsed_track,
                interaction_mode: parsed_mode,
                permission_mode: parsed_perm,
                checkout_mode: parsed_checkout,
                project_id: project,
                workflow_id: workflow,
                default_profile_id: profile_id,
                model,
                reasoning_effort,
                acceptance_criteria: accept,
                execution: TaskExecutionConfig {
                    workspace_path: workspace,
                    ..Default::default()
                },
                ..Default::default()
            };
            let v = b
                .call(
                    c,
                    "task_create",
                    json!({ "input": { "title": title, "spec": spec, "submit": submit } }),
                )
                .await?;
            if json_mode {
                print_json(&v);
            } else {
                println!(
                    "✓ 已创建自主任务 {} [{}]：{}",
                    s(&v, "id"),
                    s(&v, "status"),
                    s(&v, "title")
                );
            }
        }
        TaskCmd::Submit { id } => {
            let v = b.call(c, "task_submit", json!({ "id": id })).await?;
            if json_mode {
                print_json(&v)
            } else {
                println!("✓ 任务已提交进入 {}", s(&v, "status"))
            }
        }
        TaskCmd::Steer { id, message } => {
            let v = b
                .call(c, "task_steer", json!({ "id": id, "message": message }))
                .await?;
            if json_mode {
                print_json(&v);
            } else {
                println!("✓ 已发送引导指令（模式：{}）", s(&v, "mode"));
            }
        }
        TaskCmd::Queue { id, message } => {
            let v = b
                .call(
                    c,
                    "task_queue_input",
                    json!({ "id": id, "message": message }),
                )
                .await?;
            if json_mode {
                print_json(&v)
            } else {
                println!("✓ 已追加排队追问（任务 {}）", s(&v, "id"))
            }
        }
        TaskCmd::Interrupt { id, reason } => {
            let v = b
                .call(c, "task_interrupt", json!({ "id": id, "reason": reason }))
                .await?;
            if json_mode {
                print_json(&v)
            } else {
                println!("✓ 已中断当前轮次（状态 {}）", s(&v, "status"))
            }
        }
        TaskCmd::Revert { id, turn_seq } => {
            let v = b
                .call(
                    c,
                    "task_revert_checkpoint",
                    json!({ "id": id, "turnSeq": turn_seq }),
                )
                .await?;
            if json_mode {
                print_json(&v)
            } else {
                println!(
                    "✓ 已回退工作区至 Turn #{turn_seq}（状态 {}）",
                    s(&v, "status")
                )
            }
        }
        TaskCmd::Diff {
            id,
            scope,
            turn_seq,
        } => {
            let v = b
                .call(
                    c,
                    "task_diff",
                    json!({ "id": id, "scope": scope, "turnSeq": turn_seq }),
                )
                .await?;
            if json_mode {
                print_json(&v);
            } else {
                println!("{}", s(&v, "rawPatch"));
            }
        }
        TaskCmd::Events {
            task_id,
            after_seq,
            limit,
            follow,
        } => {
            if !follow {
                let v = b
                    .call(
                        c,
                        "task_events",
                        json!({ "taskId": task_id, "afterSeq": after_seq, "limit": limit }),
                    )
                    .await?;
                print_json(&v);
                return Ok(());
            }

            let (_stop_tx, stop_rx) = tokio::sync::watch::channel(false);
            let print_env = |env: seevon_domain::TaskEventEnvelope| -> bool {
                if let Ok(line) = serde_json::to_string(&env) {
                    println!("{line}");
                }
                true
            };

            let daemon_ep = b.paths.daemon_meta_file();
            if daemon_ep.is_file()
                && seevon_application::ipc::subscribe_endpoint_events(
                    &daemon_ep,
                    c,
                    task_id.as_deref(),
                    after_seq,
                    stop_rx.clone(),
                    print_env,
                )
                .await
                .is_ok()
            {
                return Ok(());
            }
            let desktop_ep = b.paths.ipc_endpoint_file();
            if desktop_ep.is_file()
                && seevon_application::ipc::subscribe_endpoint_events(
                    &desktop_ep,
                    c,
                    task_id.as_deref(),
                    after_seq,
                    stop_rx,
                    print_env,
                )
                .await
                .is_ok()
            {
                return Ok(());
            }
            let v = b
                .call(
                    c,
                    "task_events",
                    json!({ "taskId": task_id, "afterSeq": after_seq, "limit": limit }),
                )
                .await?;
            print_json(&v);
        }
        TaskCmd::Approve {
            id,
            approval_id,
            reject,
            allow_session,
            note,
        } => {
            let v = b
                .call(
                    c,
                    "task_decide_approval",
                    json!({
                        "id": id,
                        "approvalId": approval_id,
                        "approved": !reject,
                        "allowForSession": allow_session,
                        "note": note,
                    }),
                )
                .await?;
            if json_mode {
                print_json(&v)
            } else if !reject && s(&v, "status") == "DELIVERING" {
                println!(
                    "✓ 已批准交付（任务状态 DELIVERING）。请运行 `seevon task deliver {id}` 完成产物落地与回执归档"
                )
            } else {
                println!("✓ 已提交审批决策（任务状态 {}）", s(&v, "status"))
            }
        }
        TaskCmd::Input { id, answers_json } => {
            let answers: Value = serde_json::from_str(&answers_json)?;
            let v = b
                .call(
                    c,
                    "task_provide_input",
                    json!({ "id": id, "answers": answers }),
                )
                .await?;
            if json_mode {
                print_json(&v)
            } else {
                println!("✓ 已提交澄清输入（任务状态 {}）", s(&v, "status"))
            }
        }
        TaskCmd::Validate { id } => {
            let v = b
                .call(c, "task_run_validation", json!({ "id": id }))
                .await?;
            print_json(&v);
        }
        TaskCmd::Deliver {
            id,
            apply_patch,
            gitlab_project,
            target_branch,
        } => {
            let v = b
                .call(
                    c,
                    "task_land_deliverables",
                    json!({
                        "id": id,
                        "input": {
                            "applyPatchToRepo": apply_patch,
                            "gitlabProject": gitlab_project,
                            "targetBranch": target_branch,
                            "completeTask": true
                        }
                    }),
                )
                .await?;
            print_json(&v);
        }
        TaskCmd::Pause { id } => {
            let v = b.call(c, "task_pause", json!({ "id": id })).await?;
            if json_mode {
                print_json(&v)
            } else {
                println!("✓ 任务已进入 {}", s(&v, "status"))
            }
        }
        TaskCmd::Resume { id } => {
            let v = b.call(c, "task_resume", json!({ "id": id })).await?;
            if json_mode {
                print_json(&v)
            } else {
                println!("✓ 任务已恢复至 {}", s(&v, "status"))
            }
        }
        TaskCmd::Retry { id } => {
            let v = b.call(c, "task_retry", json!({ "id": id })).await?;
            if json_mode {
                print_json(&v)
            } else {
                println!("✓ 任务已重新入队 {}", s(&v, "status"))
            }
        }
        TaskCmd::Cancel { id } => {
            let v = b.call(c, "task_cancel", json!({ "id": id })).await?;
            if json_mode {
                print_json(&v)
            } else {
                println!("✓ 任务已进入 {}", s(&v, "status"))
            }
        }
        TaskCmd::Rm { id } => {
            b.call(c, "task_delete", json!({ "id": id })).await?;
            if json_mode {
                print_json(&json!({ "deleted": id }))
            } else {
                println!("✓ 已删除任务 {id}")
            }
        }
        TaskCmd::Workflows => print_json(&b.call(c, "workflow_templates", json!({})).await?),
        TaskCmd::Providers => print_json(&b.call(c, "agent_providers_discover", json!({})).await?),
        TaskCmd::Profiles => print_json(&b.call(c, "agent_profiles", json!({})).await?),
        TaskCmd::ProfileSave {
            id,
            name,
            provider,
            role,
            model,
            reasoning_effort,
            executable,
            api_key,
        } => {
            let v = b
                .call(
                    c,
                    "agent_profile_save",
                    json!({
                        "input": {
                            "id": id,
                            "name": name,
                            "providerType": provider,
                            "roleDefault": role,
                            "model": model,
                            "reasoningEffort": reasoning_effort,
                            "executablePath": executable,
                            "apiKey": api_key,
                            "enabled": true,
                        }
                    }),
                )
                .await?;
            if json_mode {
                print_json(&v);
            } else {
                println!("✓ 已保存 Agent Profile {}：{}", s(&v, "id"), s(&v, "name"));
            }
        }
        TaskCmd::ProfileModels { id, refresh } => print_json(
            &b.call(
                c,
                "agent_provider_models",
                json!({ "input": { "profileId": id, "refresh": refresh } }),
            )
            .await?,
        ),
        TaskCmd::ProfileRm { id } => {
            b.call(c, "agent_profile_delete", json!({ "id": id }))
                .await?;
            if json_mode {
                print_json(&json!({ "deleted": id }));
            } else {
                println!("✓ 已删除 Agent Profile {id}");
            }
        }
        TaskCmd::Probe { id } => print_json(
            &b.call(c, "agent_profile_probe", json!({ "id": id }))
                .await?,
        ),
        TaskCmd::Approvals {
            task_id,
            task_id_flag,
        } => {
            let resolved = task_id.or(task_id_flag);
            print_json(
                &b.call(c, "task_approvals", json!({ "taskId": resolved }))
                    .await?,
            )
        }
        TaskCmd::Artifacts {
            task_id,
            task_id_flag,
        } => {
            let resolved = task_id.or(task_id_flag);
            print_json(
                &b.call(c, "artifact_list", json!({ "taskId": resolved }))
                    .await?,
            )
        }
        TaskCmd::Links {
            object_type,
            object_id,
        } => print_json(
            &b.call(
                c,
                "object_links_for",
                json!({ "objectType": object_type, "objectId": object_id }),
            )
            .await?,
        ),
    }
    Ok(())
}
