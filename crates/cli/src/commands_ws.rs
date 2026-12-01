//! 工作空间、概览、周报与智能空间子命令实现。

use std::io::Read;

use clap::{Args, Subcommand};
use seevon_application::{CallerInfo, HybridBackend};
use seevon_core::{Error, Result};
use seevon_domain::{TaskSource, TaskSourceKind, TaskSpec};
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
    /// 列出全部笔记
    List {
        #[arg(long)]
        tag: Option<String>,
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
    /// 查看标签统计
    Tags,
}

#[derive(Args, Debug)]
pub struct DailyArgs {
    /// 日期 YYYY-MM-DD（省略则今天）
    pub day: Option<String>,
    /// 向当日日记末尾追加一段文字
    #[arg(long)]
    pub append: Option<String>,
    /// 从标准输入追加内容
    #[arg(long)]
    pub stdin: bool,
    /// 列出所有已有日记的日期
    #[arg(long)]
    pub days: bool,
}

#[derive(Subcommand, Debug)]
pub enum KbCmd {
    /// 列出知识库页面摘要
    List,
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
    /// 自动汇总 Jira / GitLab / Wiki / 待办 / 日记生成本周周报草稿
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
pub enum TaskCmd {
    /// 列出全部自主任务
    List,
    /// 查看自主任务详情
    Get { id: String },
    /// 创建自主任务草稿或提交进入本机队列
    Create {
        objective: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long, default_value = "software-delivery-v1")]
        workflow: String,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        submit: bool,
        #[arg(long, value_delimiter = ';')]
        accept: Vec<String>,
        #[arg(long)]
        from_todo: Option<String>,
        #[arg(long)]
        from_jira: Option<String>,
    },
    /// 取消任务
    Cancel { id: String },
    /// 删除任务记录
    Rm { id: String },
    /// 查看内置工作流模板
    Workflows,
    /// 查看 Provider 合规策略
    Policies,
    /// 查看已配置的 Agent Profiles
    Profiles,
    /// 查看任务审批记录
    Approvals { task_id: Option<String> },
    /// 查看交付物记录
    Artifacts { task_id: Option<String> },
    /// 查询对象关联关系
    Links { object_type: String, object_id: String },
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
        .call(c, "global_search", json!({ "query": query, "options": { "phase": p, "limit": limit } }))
        .await?;
    if json_mode {
        print_json(&v);
        return Ok(());
    }
    if let Some(ws) = v.get("workspace").and_then(Value::as_array).filter(|a| !a.is_empty()) {
        println!("=== 工作空间 ({}) ===", ws.len());
        for h in ws {
            println!("  [{}] {:<36} {}", s(h, "kind"), s(h, "id"), s(h, "title"));
        }
    }
    if let Some(issues) = v.get("issues").and_then(Value::as_array).filter(|a| !a.is_empty()) {
        println!("=== Jira 问题 ({}) ===", issues.len());
        for h in issues {
            println!("  {:<12} [{}] {}", s(h, "key"), s(&h["status"], "name"), s(h, "summary"));
        }
    }
    if let Some(pages) = v.get("pages").and_then(Value::as_array).filter(|a| !a.is_empty()) {
        println!("=== Wiki 页面 ({}) ===", pages.len());
        for p in pages {
            println!("  {:<12} [{}] {}", s(p, "id"), s(p, "space"), s(p, "title"));
        }
    }
    if let Some(mrs) = v.get("mergeRequests").and_then(Value::as_array).filter(|a| !a.is_empty()) {
        println!("=== GitLab MR ({}) ===", mrs.len());
        for m in mrs {
            println!("  {:<24} [{}] {}", s(m, "reference"), s(m, "state"), s(m, "title"));
        }
    }
    Ok(())
}

pub async fn run_worklog(b: &HybridBackend, c: &CallerInfo, day: Option<String>, json_mode: bool) -> Result<()> {
    let v = b.call(c, "ws_worklog", json!({ "day": day })).await?;
    if json_mode {
        print_json(&v);
        return Ok(());
    }
    println!("工作记录 · {}", s(&v, "day"));
    let events = v.get("events").and_then(Value::as_array).cloned().unwrap_or_default();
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
            println!("  • [{:<6} {:<10}]{} {} {}", s(&e, "system"), s(&e, "kind"), key, s(&e, "title"), s(&e, "detail"));
        }
    }
    Ok(())
}

pub async fn run_activity(b: &HybridBackend, c: &CallerInfo, cmd: Option<ActivityCmd>, json_mode: bool) -> Result<()> {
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
            let arg = if all || ids.is_empty() { Value::Null } else { json!(ids) };
            let v = b.call(c, "jira_activity_read", json!({ "ids": arg })).await?;
            if json_mode {
                print_json(&v);
            } else {
                println!("✓ 已更新已读状态（剩余未读 {} 条）", v["unread"].as_u64().unwrap_or(0));
            }
        }
    }
    Ok(())
}

pub async fn run_todo(b: &HybridBackend, c: &CallerInfo, cmd: TodoCmd, json_mode: bool) -> Result<()> {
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
        TodoCmd::Add { title, due, priority, notes, jira } => {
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
        TodoCmd::Edit { id, title, due, priority, notes } => {
            let cur = b.call(c, "ws_todo_get", json!({ "id": id })).await?;
            if cur.is_null() {
                return Err(Error::Other(format!("待办不存在：{id}")));
            }
            let input = json!({
                "id": id,
                "title": title.unwrap_or_else(|| s(&cur, "title").to_string()),
                "notes": notes.unwrap_or_else(|| s(&cur, "notes").to_string()),
                "markdownNotes": true,
                "done": cur.get("done").and_then(Value::as_bool).unwrap_or(false),
                "due": due.or_else(|| cur.get("due").and_then(Value::as_str).map(str::to_string)),
                "priority": priority.or_else(|| cur.get("priority").and_then(Value::as_i64)).unwrap_or(0),
                "refSystem": cur.get("refSystem"),
                "refKey": cur.get("refKey"),
                "refTitle": cur.get("refTitle"),
                "checklist": cur.get("checklist").cloned().unwrap_or_else(|| json!([])),
            });
            let v = b.call(c, "ws_save_todo", json!({ "input": input })).await?;
            if json_mode { print_json(&v) } else { println!("✓ 已更新待办 {}", s(&v, "id")) }
        }
        TodoCmd::Done { id, undo } => {
            let v = b.call(c, "ws_set_todo_done", json!({ "id": id, "done": !undo })).await?;
            if json_mode { print_json(&v) } else { println!("✓ 已更新待办状态：{}", s(&v, "title")) }
        }
        TodoCmd::Rm { id } => {
            b.call(c, "ws_delete_todo", json!({ "id": id })).await?;
            if json_mode { print_json(&json!({ "deleted": id })) } else { println!("✓ 已移入回收站：{id}") }
        }
        TodoCmd::Restore { id } => {
            let v = b.call(c, "ws_restore_todo", json!({ "id": id })).await?;
            if json_mode { print_json(&v) } else { println!("✓ 已恢复待办：{}", s(&v, "title")) }
        }
        TodoCmd::SyncJira => {
            let v = b.call(c, "ws_refresh_jira_todos", json!({})).await?;
            print_json(&v);
        }
    }
    Ok(())
}

pub async fn run_note(b: &HybridBackend, c: &CallerInfo, cmd: NoteCmd, json_mode: bool) -> Result<()> {
    match cmd {
        NoteCmd::List { tag } => {
            let v = b.call(c, "ws_docs", json!({ "kind": "note" })).await?;
            let list: Vec<Value> = v
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|d| match &tag {
                    Some(t) => d
                        .get("tags")
                        .and_then(Value::as_array)
                        .is_some_and(| arr| arr.iter().any(|x| x.as_str() == Some(t.as_str()))),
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
        NoteCmd::Create { title, body, body_file, tags, pinned } => {
            let content = read_body_input(body, body_file)?;
            let v = b
                .call(
                    c,
                    "ws_save_doc",
                    json!({ "input": { "kind": "note", "title": title, "content": content, "tags": tags, "pinned": pinned } }),
                )
                .await?;
            if json_mode { print_json(&v) } else { println!("✓ 已创建笔记 {}", s(&v, "id")) }
        }
        NoteCmd::Edit { id, title, body, body_file, tags } => {
            let cur = b.call(c, "ws_doc", json!({ "id": id })).await?;
            if cur.is_null() {
                return Err(Error::Other(format!("笔记不存在：{id}")));
            }
            let new_body = if body.is_some() || body_file.is_some() {
                read_body_input(body, body_file)?
            } else {
                s(&cur, "content").to_string()
            };
            let v = b
                .call(
                    c,
                    "ws_save_doc",
                    json!({
                        "input": {
                            "id": id,
                            "kind": "note",
                            "title": title.unwrap_or_else(|| s(&cur, "title").to_string()),
                            "content": new_body,
                            "tags": tags.map(|t| json!(t)).unwrap_or_else(|| cur.get("tags").cloned().unwrap_or_else(|| json!([]))),
                            "pinned": cur.get("pinned").and_then(Value::as_bool).unwrap_or(false),
                        }
                    }),
                )
                .await?;
            if json_mode { print_json(&v) } else { println!("✓ 已保存笔记 {}", s(&v, "id")) }
        }
        NoteCmd::Rm { id } => {
            let n = b.call(c, "ws_delete_doc", json!({ "id": id })).await?;
            if json_mode { print_json(&json!({ "deleted": n })) } else { println!("✓ 已删除笔记：{id}") }
        }
        NoteCmd::Tags => {
            let v = b.call(c, "ws_tags", json!({})).await?;
            print_json(&v);
        }
    }
    Ok(())
}

pub async fn run_daily(b: &HybridBackend, c: &CallerInfo, args: DailyArgs, json_mode: bool) -> Result<()> {
    if args.days {
        let v = b.call(c, "ws_daily_days", json!({})).await?;
        print_json(&v);
        return Ok(());
    }
    let day = args
        .day
        .unwrap_or_else(|| chrono::Local::now().format("%Y-%m-%d").to_string());
    let cur = b.call(c, "ws_daily", json!({ "day": day })).await?;
    if args.append.is_some() || args.stdin {
        let extra = if args.stdin {
            read_body_input(None, Some("-".into()))?
        } else {
            args.append.unwrap_or_default()
        };
        let old = s(&cur, "content");
        let merged = if old.trim().is_empty() {
            extra
        } else {
            format!("{}\n\n{}", old.trim_end(), extra)
        };
        let saved = b
            .call(
                c,
                "ws_save_doc",
                json!({ "input": { "id": cur["id"], "kind": "daily", "title": day, "content": merged } }),
            )
            .await?;
        if json_mode { print_json(&saved) } else { println!("✓ 已追加到 {day} 日记") }
    } else if json_mode {
        print_json(&cur);
    } else {
        println!("# 日记 {day}\n\n{}", s(&cur, "content"));
    }
    Ok(())
}

pub async fn run_kb(b: &HybridBackend, c: &CallerInfo, cmd: KbCmd, json_mode: bool) -> Result<()> {
    match cmd {
        KbCmd::List => {
            let v = b.call(c, "ws_docs", json!({ "kind": "page" })).await?;
            print_docs(&v, json_mode);
        }
        KbCmd::Get { id } => {
            let v = b.call(c, "ws_doc", json!({ "id": id })).await?;
            if json_mode { print_json(&v) } else { println!("# {}\n\n{}", s(&v, "title"), s(&v, "content")) }
        }
        KbCmd::Search { query, limit } => {
            let v = b.call(c, "ws_search", json!({ "query": query, "limit": limit })).await?;
            print_json(&v);
        }
        KbCmd::Create { title, parent, body, body_file, tags } => {
            let content = read_body_input(body, body_file)?;
            let v = b
                .call(
                    c,
                    "ws_save_doc",
                    json!({ "input": { "kind": "page", "title": title, "content": content, "parentId": parent, "tags": tags } }),
                )
                .await?;
            if json_mode { print_json(&v) } else { println!("✓ 已创建知识库页面 {}", s(&v, "id")) }
        }
        KbCmd::Edit { id, title, body, body_file } => {
            let cur = b.call(c, "ws_doc", json!({ "id": id })).await?;
            if cur.is_null() {
                return Err(Error::Other(format!("知识库页面不存在：{id}")));
            }
            let content = if body.is_some() || body_file.is_some() {
                read_body_input(body, body_file)?
            } else {
                s(&cur, "content").to_string()
            };
            let v = b
                .call(
                    c,
                    "ws_save_doc",
                    json!({
                        "input": {
                            "id": id,
                            "kind": "page",
                            "title": title.unwrap_or_else(|| s(&cur, "title").to_string()),
                            "content": content,
                            "parentId": cur.get("parentId"),
                            "tags": cur.get("tags").cloned().unwrap_or_else(|| json!([])),
                            "pinned": cur.get("pinned").and_then(Value::as_bool).unwrap_or(false),
                            "sourceSystem": cur.get("sourceSystem"),
                            "sourceKey": cur.get("sourceKey"),
                            "sourceUrl": cur.get("sourceUrl"),
                            "publishedUrl": cur.get("publishedUrl"),
                        }
                    }),
                )
                .await?;
            if json_mode { print_json(&v) } else { println!("✓ 已更新知识库页面 {}", s(&v, "id")) }
        }
        KbCmd::Move { id, parent } => {
            let v = b.call(c, "ws_move_doc", json!({ "id": id, "parentId": parent, "sort": 0.0 })).await?;
            print_json(&v);
        }
        KbCmd::Rm { id } => {
            let n = b.call(c, "ws_delete_doc", json!({ "id": id })).await?;
            if json_mode { print_json(&json!({ "deleted": n })) } else { println!("✓ 已删除知识库页面（共 {n} 页）") }
        }
        KbCmd::Backlinks { system, key } => {
            let v = b.call(c, "ws_backlinks", json!({ "system": system, "key": key })).await?;
            print_json(&v);
        }
        KbCmd::AssetPreview { id, filename } => {
            let v = b.call(c, "ws_preview_asset", json!({ "id": id, "filename": filename })).await?;
            print_json(&v);
        }
        KbCmd::ClipJira { key, parent } => {
            let v = b.call(c, "kb_clip_jira", json!({ "key": key, "parentId": parent })).await?;
            if json_mode { print_json(&v) } else { println!("✓ 已将 Jira {key} 沉淀为知识库页面 {} ({})", s(&v, "id"), s(&v, "title")) }
        }
        KbCmd::ClipWiki { page, parent, reclip } => {
            let v = b
                .call(c, "kb_clip_wiki", json!({ "page": page, "parentId": parent, "reclipDocId": reclip }))
                .await?;
            if json_mode { print_json(&v) } else { println!("✓ 已剪藏 Wiki 页面为知识库文档 {} ({})", s(&v, "id"), s(&v, "title")) }
        }
        KbCmd::Publish { id, mode, parent } => {
            let v = b
                .call(c, "kb_publish_to_wiki", json!({ "docId": id, "mode": mode, "parent": parent }))
                .await?;
            if json_mode { print_json(&v) } else { println!("✓ 已发布到 Confluence：{}", s(&v, "url")) }
        }
    }
    Ok(())
}

pub async fn run_weekly(b: &HybridBackend, c: &CallerInfo, cmd: WeeklyCmd, json_mode: bool) -> Result<()> {
    match cmd {
        WeeklyCmd::Load { section } => {
            let v = b.call(c, "weekly_load", json!({ "section": section })).await?;
            print_json(&v);
        }
        WeeklyCmd::Draft { section } => {
            let v = b.call(c, "weekly_draft", json!({ "section": section })).await?;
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

pub async fn run_task(b: &HybridBackend, c: &CallerInfo, cmd: TaskCmd, json_mode: bool) -> Result<()> {
    match cmd {
        TaskCmd::List => {
            let v = b.call(c, "task_list", json!({})).await?;
            print_tasks(&v, json_mode);
        }
        TaskCmd::Get { id } => {
            let v = b.call(c, "task_get", json!({ "id": id })).await?;
            print_json(&v);
        }
        TaskCmd::Create {
            objective,
            title,
            workflow,
            project,
            submit,
            accept,
            from_todo,
            from_jira,
        } => {
            let source = if let Some(tid) = from_todo {
                TaskSource { kind: TaskSourceKind::TodoDelegation, ref_id: Some(tid), ref_title: None }
            } else if let Some(jkey) = from_jira {
                TaskSource { kind: TaskSourceKind::Jira, ref_id: Some(jkey), ref_title: None }
            } else {
                TaskSource::default()
            };
            let spec = TaskSpec {
                schema_version: 1,
                source,
                objective,
                project_id: project,
                workflow_id: workflow,
                role_profiles: Default::default(),
                acceptance_criteria: accept,
                context_refs: Vec::new(),
                approval: Default::default(),
                execution: Default::default(),
                deliverables: Vec::new(),
            };
            let v = b
                .call(c, "task_create", json!({ "input": { "title": title, "spec": spec, "submit": submit } }))
                .await?;
            if json_mode {
                print_json(&v);
            } else {
                println!("✓ 已创建自主任务 {} [{}]：{}", s(&v, "id"), s(&v, "status"), s(&v, "title"));
            }
        }
        TaskCmd::Cancel { id } => {
            let v = b.call(c, "task_cancel", json!({ "id": id })).await?;
            if json_mode { print_json(&v) } else { println!("✓ 任务已进入 {}", s(&v, "status")) }
        }
        TaskCmd::Rm { id } => {
            b.call(c, "task_delete", json!({ "id": id })).await?;
            if json_mode { print_json(&json!({ "deleted": id })) } else { println!("✓ 已删除任务 {id}") }
        }
        TaskCmd::Workflows => print_json(&b.call(c, "workflow_templates", json!({})).await?),
        TaskCmd::Policies => print_json(&b.call(c, "provider_policies", json!({})).await?),
        TaskCmd::Profiles => print_json(&b.call(c, "agent_profiles", json!({})).await?),
        TaskCmd::Approvals { task_id } => print_json(&b.call(c, "task_approvals", json!({ "taskId": task_id })).await?),
        TaskCmd::Artifacts { task_id } => print_json(&b.call(c, "artifact_list", json!({ "taskId": task_id })).await?),
        TaskCmd::Links { object_type, object_id } => {
            print_json(&b.call(c, "object_links_for", json!({ "objectType": object_type, "objectId": object_id })).await?)
        }
    }
    Ok(())
}
