//! MCP Tools 定义、动态权限过滤与执行路由（7 大 Toolset，34 个面向 LLM 优化的高内聚语义工具）。

use seevon_application::{CallerInfo, HybridBackend, RiskLevel};
use seevon_core::{Error, McpAccessConfig, Result, Service};
use seevon_domain::{TaskSource, TaskSourceKind, TaskSpec};
use serde_json::{Value, json};

use crate::guard::{DEFAULT_MAX_CHARS, format_json_result};

pub const ALL_TOOLSETS: &[&str] = &["core", "workspace", "weekly", "jira", "wiki", "gitlab", "tasks"];

pub struct ToolDef {
    pub name: &'static str,
    pub toolset: &'static str,
    pub risk: RiskLevel,
    pub description: &'static str,
    pub input_schema: Value,
}

impl ToolDef {
    pub fn is_enabled(&self, policy: &McpAccessConfig) -> bool {
        if !policy.enabled_toolsets.is_empty()
            && !policy
                .enabled_toolsets
                .iter()
                .any(|s| s.eq_ignore_ascii_case(self.toolset))
        {
            return false;
        }
        match self.risk {
            RiskLevel::ReadOnly => true,
            RiskLevel::WorkspaceWrite => !policy.read_only,
            RiskLevel::ExternalWrite(svc) => !policy.read_only && policy.allow_write_services.contains(&svc),
            RiskLevel::PrivilegedAdmin => false,
        }
    }

    pub fn to_mcp_json(&self) -> Value {
        let (read_only, destructive, open_world) = match self.risk {
            RiskLevel::ReadOnly => (true, false, false),
            RiskLevel::WorkspaceWrite => (false, false, false),
            RiskLevel::ExternalWrite(_) => (false, true, true),
            RiskLevel::PrivilegedAdmin => (false, true, true),
        };
        json!({
            "name": self.name,
            "description": self.description,
            "inputSchema": self.input_schema,
            "annotations": {
                "readOnlyHint": read_only,
                "destructiveHint": destructive,
                "openWorldHint": open_world
            }
        })
    }
}

pub fn catalog() -> Vec<ToolDef> {
    vec![
        // ==================== 1. core (4) ====================
        ToolDef {
            name: "seevon_today_attention",
            toolset: "core",
            risk: RiskLevel::ReadOnly,
            description: "获取用户『今天需要关注』的实时聚合列表：待介入自主任务、逾期待办、未读可操作动态、Jira 逾期/今日到期问题与待我审核的 GitLab MR。",
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        ToolDef {
            name: "seevon_global_search",
            toolset: "core",
            risk: RiskLevel::ReadOnly,
            description: "跨源全局搜索：一次搜遍本地工作空间（待办、笔记、知识库）、Jira 问题、Wiki 页面、GitLab 项目与合并请求。phase='local' 仅查本机离线库（毫秒级）。",
            input_schema: json!({
                "type": "object",
                "required": ["query"],
                "properties": {
                    "query": { "type": "string", "description": "搜索关键词或 Jira 单号（如 PROJ-123）" },
                    "phase": { "type": "string", "enum": ["all", "local", "remote"], "description": "默认 all" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50, "description": "每类结果上限，默认 10" }
                }
            }),
        },
        ToolDef {
            name: "seevon_worklog",
            toolset: "core",
            risk: RiskLevel::ReadOnly,
            description: "获取指定日期（YYYY-MM-DD，默认今天）我在 Jira、GitLab、Confluence 与本地待办上的完整工作时间线，适合生成日报或复盘。",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "day": { "type": "string", "description": "日期 YYYY-MM-DD，省略则为今天" }
                }
            }),
        },
        ToolDef {
            name: "seevon_activity",
            toolset: "core",
            risk: RiskLevel::ReadOnly,
            description: "查看或轮询 Jira 与 Confluence 上与我相关的互动动态（评论、提及、状态变更、关注页更新）。",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["list", "poll"], "description": "list 读取缓存动态；poll 主动拉取最新增量动态" },
                    "unread_only": { "type": "boolean", "description": "仅返回未读动态，默认 false" }
                }
            }),
        },

        // ==================== 2. workspace (7) ====================
        ToolDef {
            name: "ws_todo_list",
            toolset: "workspace",
            risk: RiskLevel::ReadOnly,
            description: "查询本地工作空间待办事项列表或按 id 获取单条待办详情。",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "指定待办 ID 时直接返回该条详情" },
                    "filter": { "type": "string", "enum": ["active", "today", "overdue", "done", "all", "deleted"], "description": "列表过滤条件，默认 active" }
                }
            }),
        },
        ToolDef {
            name: "ws_todo_upsert",
            toolset: "workspace",
            risk: RiskLevel::WorkspaceWrite,
            description: "新建或更新本地待办事项（支持 Markdown 备注、优先级、截止日期及关联外部 Jira 单号）。",
            input_schema: json!({
                "type": "object",
                "required": ["title"],
                "properties": {
                    "id": { "type": "string", "description": "更新已有待办时传入 ID；省略则新建" },
                    "title": { "type": "string", "description": "待办标题" },
                    "notes": { "type": "string", "description": "Markdown 备注详情" },
                    "due": { "type": "string", "description": "截止日期 YYYY-MM-DD" },
                    "priority": { "type": "integer", "minimum": 0, "maximum": 3, "description": "优先级：0 无，1 低，2 中，3 高" },
                    "jira_key": { "type": "string", "description": "可选：关联的 Jira 单号（如 ABC-123）" }
                }
            }),
        },
        ToolDef {
            name: "ws_todo_complete",
            toolset: "workspace",
            risk: RiskLevel::WorkspaceWrite,
            description: "完成/取消完成待办（若来源于 Wiki 任务会自动同步勾选 Wiki 页面）、软删除待办、从回收站恢复或从 Jira 同步未解决待办。",
            input_schema: json!({
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["done", "undone", "delete", "restore", "sync_jira"] },
                    "id": { "type": "string", "description": "除 sync_jira 外必填：目标待办 ID" }
                }
            }),
        },
        ToolDef {
            name: "ws_doc_read",
            toolset: "workspace",
            risk: RiskLevel::ReadOnly,
            description: "读取本地笔记（note）、知识库页面（page）、日记（daily）、标签统计或对象反向链接。",
            input_schema: json!({
                "type": "object",
                "required": ["mode"],
                "properties": {
                    "mode": { "type": "string", "enum": ["list", "get", "daily", "daily_days", "tags", "backlinks"] },
                    "kind": { "type": "string", "enum": ["note", "page", "jira-template"], "description": "mode=list 时必填，默认 page" },
                    "id": { "type": "string", "description": "mode=get 时的文档 ID" },
                    "day": { "type": "string", "description": "mode=daily 时的日期 YYYY-MM-DD（省略则今天）" },
                    "ref_system": { "type": "string", "description": "mode=backlinks 时的系统名（doc/jira/wiki/task）" },
                    "ref_key": { "type": "string", "description": "mode=backlinks 时的目标标识" }
                }
            }),
        },
        ToolDef {
            name: "ws_doc_search",
            toolset: "workspace",
            risk: RiskLevel::ReadOnly,
            description: "在本地工作空间 FTS5 全文索引中检索笔记、知识库与待办。",
            input_schema: json!({
                "type": "object",
                "required": ["query"],
                "properties": {
                    "query": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100 }
                }
            }),
        },
        ToolDef {
            name: "ws_doc_upsert",
            toolset: "workspace",
            risk: RiskLevel::WorkspaceWrite,
            description: "新建、编辑、追加日记、移动目录层级或软删除/恢复本地笔记与知识库文档。",
            input_schema: json!({
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["save", "append_daily", "move", "delete", "restore"] },
                    "id": { "type": "string", "description": "编辑/移动/删除/恢复时的文档 ID" },
                    "kind": { "type": "string", "enum": ["note", "page"], "description": "action=save 时的文档类型，默认 note" },
                    "title": { "type": "string" },
                    "content": { "type": "string", "description": "Markdown 正文（append_daily 时为追加内容）" },
                    "day": { "type": "string", "description": "append_daily 时的日期 YYYY-MM-DD（默认今天）" },
                    "parent_id": { "type": "string", "description": "知识库上级页面 ID" },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "pinned": { "type": "boolean" }
                }
            }),
        },
        ToolDef {
            name: "ws_preview_file_or_asset",
            toolset: "workspace",
            risk: RiskLevel::ReadOnly,
            description: "解析并预览工作空间资产（asset_id）或本地文件（file_path），支持 Excel/CSV 表格、Word(.docx)、ZIP 目录树及文本文件。",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "asset_id": { "type": "string", "description": "工作空间资产 ID（ws://asset/<id>）" },
                    "filename": { "type": "string", "description": "配合 asset_id 推断格式的文件名" },
                    "file_path": { "type": "string", "description": "或直接传入本地文件路径" }
                }
            }),
        },

        // ==================== 3. weekly (2) ====================
        ToolDef {
            name: "weekly_generate_draft",
            toolset: "weekly",
            risk: RiskLevel::ReadOnly,
            description: "读取个人周报页面，或自动汇总本周 Jira、Worklog、GitLab 提交/MR、Wiki 编辑、完成待办与日记生成周报草稿（含上周遗留进展对比）。",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "mode": { "type": "string", "enum": ["draft", "load"], "description": "默认 draft 生成草稿；load 读取线上周报小节" },
                    "section": { "type": "string", "description": "可选：周报小节标题" }
                }
            }),
        },
        ToolDef {
            name: "weekly_save_section",
            toolset: "weekly",
            risk: RiskLevel::ExternalWrite(Service::Confluence),
            description: "在 Confluence 周报页创建本周小节或保存个人周报内容与风险项（受乐观锁保护，不会覆盖同事内容）。",
            input_schema: json!({
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create_week", "save"] },
                    "input": { "type": "object", "description": "action=save 时传入 { section, contentRaw, riskRaw, content, risk }" }
                }
            }),
        },

        // ==================== 4. jira (7) ====================
        ToolDef {
            name: "jira_issue_context",
            toolset: "jira",
            risk: RiskLevel::ReadOnly,
            description: "【推荐排障首选】单次调用获取 Jira 问题的完整 Markdown 描述、评论、本机库相似已解决历史单（含解决评论）、关联 Wiki 页面与关联 GitLab 代码提交/MR。",
            input_schema: json!({
                "type": "object",
                "required": ["key"],
                "properties": {
                    "key": { "type": "string", "description": "Jira 问题单号，例如 PROJ-123" },
                    "max_chars": { "type": "integer", "minimum": 2000, "maximum": 100000 }
                }
            }),
        },
        ToolDef {
            name: "jira_search",
            toolset: "jira",
            risk: RiskLevel::ReadOnly,
            description: "检索 Jira 问题（支持本机离线索引库全文搜索或远端 JQL 搜索），以及查看单据可执行流转、变更历史与工时记录。",
            input_schema: json!({
                "type": "object",
                "required": ["mode"],
                "properties": {
                    "mode": { "type": "string", "enum": ["jql", "local_index", "similar", "transitions", "history", "worklogs", "index_status"] },
                    "jql": { "type": "string", "description": "mode=jql 时的 JQL 语句" },
                    "text": { "type": "string", "description": "mode=local_index 时的搜索词" },
                    "project": { "type": "string", "description": "mode=local_index 时限定的项目键" },
                    "mine": { "type": "boolean", "description": "mode=local_index 时仅看我参与的问题" },
                    "key": { "type": "string", "description": "mode=similar/transitions/history/worklogs 时的问题单号" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100 }
                }
            }),
        },
        ToolDef {
            name: "jira_reminders_and_stats",
            toolset: "jira",
            risk: RiskLevel::ReadOnly,
            description: "查询分配给我的逾期/即将到期/长期停滞问题提醒，或统计指定时间段内经手、解决的问题分布与总工时。",
            input_schema: json!({
                "type": "object",
                "required": ["mode"],
                "properties": {
                    "mode": { "type": "string", "enum": ["reminders", "stats"] },
                    "period": { "type": "string", "description": "mode=stats 时可选：this-week / last-week / this-month / last-month / last-90 / this-year 或 YYYY-MM-DD..YYYY-MM-DD" }
                }
            }),
        },
        ToolDef {
            name: "jira_preview_attachment",
            toolset: "jira",
            risk: RiskLevel::ReadOnly,
            description: "直接在线读取并解析 Jira 或 Confluence 附件内容（Excel/CSV/Word/ZIP/日志文本），无需下载执行脚本。",
            input_schema: json!({
                "type": "object",
                "required": ["url", "filename"],
                "properties": {
                    "url": { "type": "string", "description": "附件 contentUrl 或本系统相对路径" },
                    "filename": { "type": "string" },
                    "mime": { "type": "string" },
                    "service": { "type": "string", "enum": ["jira", "confluence"] }
                }
            }),
        },
        ToolDef {
            name: "jira_mutate_issue",
            toolset: "jira",
            risk: RiskLevel::ExternalWrite(Service::Jira),
            description: "创建或修改 Jira 问题：支持创建单据、更新字段、执行状态流转、分配经办人、修改优先级或添加问题关联。",
            input_schema: json!({
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "update", "transition", "assign", "priority", "add_link"] },
                    "key": { "type": "string", "description": "除 create 外必填：问题单号" },
                    "fields": { "type": "object", "description": "create/update/transition 时的字段 JSON 对象" },
                    "transition_id": { "type": "string", "description": "action=transition 时的流转 ID（先用 jira_search transitions 查询）" },
                    "comment": { "type": "string", "description": "transition 时附带的评论" },
                    "assignee": { "type": ["string", "null"], "description": "action=assign 时的用户名（null 取消分配）" },
                    "priority_id": { "type": "string", "description": "action=priority 时的优先级 ID" },
                    "link_type_id": { "type": "string" },
                    "other_key": { "type": "string" },
                    "outward": { "type": "boolean" }
                }
            }),
        },
        ToolDef {
            name: "jira_comment",
            toolset: "jira",
            risk: RiskLevel::ExternalWrite(Service::Jira),
            description: "在 Jira 问题上发表、修改或删除评论（支持 Jira Wiki 标记）。",
            input_schema: json!({
                "type": "object",
                "required": ["action", "key"],
                "properties": {
                    "action": { "type": "string", "enum": ["add", "update", "delete"] },
                    "key": { "type": "string" },
                    "comment_id": { "type": "string", "description": "update/delete 时必填" },
                    "body": { "type": "string", "description": "add/update 时的评论内容" }
                }
            }),
        },
        ToolDef {
            name: "jira_worklog_mutate",
            toolset: "jira",
            risk: RiskLevel::ExternalWrite(Service::Jira),
            description: "在 Jira 问题上登记、修改或删除工作日志（工时）。",
            input_schema: json!({
                "type": "object",
                "required": ["action", "key"],
                "properties": {
                    "action": { "type": "string", "enum": ["add", "update", "delete"] },
                    "key": { "type": "string" },
                    "worklog_id": { "type": "string", "description": "update/delete 时必填" },
                    "started": { "type": "string", "description": "开始时间，如 2026-12-01T09:30:00.000+0800" },
                    "time_spent": { "type": "string", "description": "耗时，如 '2h 30m'" },
                    "comment": { "type": "string" }
                }
            }),
        },

        // ==================== 5. wiki (6) ====================
        ToolDef {
            name: "wiki_search_and_browse",
            toolset: "wiki",
            risk: RiskLevel::ReadOnly,
            description: "搜索或浏览 Confluence Wiki：支持优先查本机全文索引、空间列表、目录树（roots/children）、最近访问及查找引用某 Jira 问题的页面。",
            input_schema: json!({
                "type": "object",
                "required": ["mode"],
                "properties": {
                    "mode": { "type": "string", "enum": ["search", "spaces", "roots", "children", "recent", "by_issue", "resolve", "index_status"] },
                    "text": { "type": "string", "description": "mode=search 时的关键词，或 mode=resolve 时的 URL" },
                    "space": { "type": "string", "description": "空间 Key" },
                    "page": { "type": "string", "description": "mode=children 时的父页面 ID" },
                    "issue_key": { "type": "string", "description": "mode=by_issue 时的 Jira 单号" },
                    "server": { "type": "boolean", "description": "mode=search 时强制走 Confluence 服务端检索" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50 }
                }
            }),
        },
        ToolDef {
            name: "wiki_page_read",
            toolset: "wiki",
            risk: RiskLevel::ReadOnly,
            description: "读取 Confluence 页面详情（默认自动清洗转换为干净 Markdown）、附件清单、评论列表或历史版本。",
            input_schema: json!({
                "type": "object",
                "required": ["page"],
                "properties": {
                    "page": { "type": "string", "description": "页面 ID 或完整 Wiki 页面链接" },
                    "include": { "type": "string", "enum": ["markdown", "detail", "versions", "comments", "attachments"], "description": "默认 markdown" },
                    "max_chars": { "type": "integer", "minimum": 2000, "maximum": 100000 }
                }
            }),
        },
        ToolDef {
            name: "wiki_page_diff",
            toolset: "wiki",
            risk: RiskLevel::ReadOnly,
            description: "比较 Confluence 页面任意两个历史版本之间的段落级 Unified Diff。",
            input_schema: json!({
                "type": "object",
                "required": ["page", "from_version", "to_version"],
                "properties": {
                    "page": { "type": "string" },
                    "from_version": { "type": "integer", "minimum": 1 },
                    "to_version": { "type": "integer", "minimum": 1 }
                }
            }),
        },
        ToolDef {
            name: "wiki_edit_prepare",
            toolset: "wiki",
            risk: RiskLevel::ReadOnly,
            description: "【无损编辑第 1 步】准备编辑已有 Confluence 页面：将复杂宏锁定为只读占位标签，返回 editToken、baseVersion 与可安全局部修改的 XHTML。",
            input_schema: json!({
                "type": "object",
                "required": ["page"],
                "properties": {
                    "page": { "type": "string", "description": "页面 ID 或 URL" }
                }
            }),
        },
        ToolDef {
            name: "wiki_edit_commit",
            toolset: "wiki",
            risk: RiskLevel::ExternalWrite(Service::Confluence),
            description: "【无损编辑第 2 步 / 新建 / 评论】凭 editToken 无损还原宏并提交修改（建议先 dry_run=true 预览 Diff），或在指定空间用 Markdown 新建页面、发表评论、勾选页面内联任务。",
            input_schema: json!({
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["commit_edit", "create_markdown", "add_comment", "set_task"] },
                    "edit_token": { "type": "string", "description": "commit_edit 时必填：wiki_edit_prepare 返回的令牌" },
                    "editable_xhtml": { "type": "string", "description": "commit_edit 时必填：保留占位标签后的可编辑 XHTML" },
                    "dry_run": { "type": "boolean", "description": "commit_edit 时默认 true（仅生成 Diff 不保存）；确认无误后传 false 正式提交" },
                    "title": { "type": "string" },
                    "message": { "type": "string", "description": "版本变更说明" },
                    "minor_edit": { "type": "boolean" },
                    "space": { "type": "string", "description": "create_markdown 时的空间 Key" },
                    "parent": { "type": "string", "description": "create_markdown 时的父页面 ID，或 add_comment 时的父评论 ID" },
                    "markdown": { "type": "string", "description": "create_markdown 时的 Markdown 正文" },
                    "page": { "type": "string", "description": "add_comment / set_task 时的页面 ID" },
                    "text": { "type": "string", "description": "add_comment 时的评论正文" },
                    "task_id": { "type": "string", "description": "set_task 时的内联任务 ID" },
                    "done": { "type": "boolean", "description": "set_task 时的完成状态" }
                }
            }),
        },
        ToolDef {
            name: "wiki_kb_bridge",
            toolset: "wiki",
            risk: RiskLevel::WorkspaceWrite,
            description: "工作空间知识库与外部系统互通：将 Jira 问题或 Wiki 页面剪藏沉淀为本地知识库 Markdown，或将本地知识库页面发布到 Confluence（publish 需开启 Confluence 写权限）。",
            input_schema: json!({
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["clip_jira", "clip_wiki", "publish_to_wiki"] },
                    "jira_key": { "type": "string", "description": "clip_jira 时的 Jira 单号" },
                    "wiki_page": { "type": "string", "description": "clip_wiki 时的页面 ID 或 URL" },
                    "parent_doc_id": { "type": "string", "description": "剪藏到本地知识库时的父文档 ID" },
                    "reclip_doc_id": { "type": "string", "description": "clip_wiki 更新已有剪藏文档时传入文档 ID" },
                    "doc_id": { "type": "string", "description": "publish_to_wiki 时的本地知识库文档 ID" },
                    "publish_mode": { "type": "string", "enum": ["create", "update", "overwrite"] },
                    "wiki_parent_page": { "type": "string", "description": "publish_to_wiki 新建时的上级 Wiki 页面 ID 或 URL" }
                }
            }),
        },

        // ==================== 6. gitlab (5，硬性不含 merge) ====================
        ToolDef {
            name: "gitlab_repo_read",
            toolset: "gitlab",
            risk: RiskLevel::ReadOnly,
            description: "浏览 GitLab 仓库只读信息：项目搜索/详情、分支列表、目录树（tree）、文件内容（file）、提交列表/详情（commit）及分支对比（compare）与代码关联问题反查。",
            input_schema: json!({
                "type": "object",
                "required": ["mode"],
                "properties": {
                    "mode": { "type": "string", "enum": ["projects", "project", "branches", "tree", "file", "commits", "commit", "compare", "related_issues", "issue_code_refs"] },
                    "search": { "type": "string" },
                    "project_id": { "type": "integer" },
                    "project_path": { "type": "string" },
                    "git_ref": { "type": "string", "description": "分支名、Tag 或 Commit SHA" },
                    "path": { "type": "string", "description": "目录或文件相对路径" },
                    "sha": { "type": "string" },
                    "from": { "type": "string" },
                    "to": { "type": "string" },
                    "issue_key": { "type": "string", "description": "mode=issue_code_refs 时的 Jira 单号" },
                    "page": { "type": "integer", "minimum": 1 }
                }
            }),
        },
        ToolDef {
            name: "gitlab_mr_context",
            toolset: "gitlab",
            risk: RiskLevel::ReadOnly,
            description: "【推荐代码审查首选】查询 GitLab Merge Request 列表，或单次获取指定 MR 的全量审查上下文（详情 + 流水线 + 审批 + 讨论 + 文件 Diff + 反向关联的 Jira 需求问题）。",
            input_schema: json!({
                "type": "object",
                "required": ["mode"],
                "properties": {
                    "mode": { "type": "string", "enum": ["list", "project_list", "full_context", "changes", "discussions"] },
                    "scope": { "type": "string", "enum": ["reviewer", "authored", "assigned", "all"], "description": "mode=list 时默认 reviewer" },
                    "state": { "type": "string", "enum": ["opened", "merged", "closed", "all"], "description": "默认 opened" },
                    "search": { "type": "string" },
                    "project": { "type": "string", "description": "项目 ID 或 group/project 路径" },
                    "iid": { "type": "integer", "description": "MR 编号（不含 !）" },
                    "max_chars": { "type": "integer", "minimum": 2000, "maximum": 100000 }
                }
            }),
        },
        ToolDef {
            name: "gitlab_mr_create_or_update",
            toolset: "gitlab",
            risk: RiskLevel::ExternalWrite(Service::Gitlab),
            description: "在 GitLab 创建新的 Merge Request 或更新已有 MR 的标题、描述、目标分支与开关状态（不含直接合并分支）。",
            input_schema: json!({
                "type": "object",
                "required": ["action", "project"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "update"] },
                    "project": { "type": "string", "description": "项目 ID 或 group/project 路径" },
                    "iid": { "type": "integer", "description": "action=update 时必填" },
                    "source_branch": { "type": "string" },
                    "target_branch": { "type": "string" },
                    "title": { "type": "string" },
                    "description": { "type": "string" },
                    "remove_source_branch": { "type": "boolean" },
                    "squash": { "type": "boolean" },
                    "state_event": { "type": "string", "enum": ["close", "reopen"] }
                }
            }),
        },
        ToolDef {
            name: "gitlab_mr_discuss",
            toolset: "gitlab",
            risk: RiskLevel::ExternalWrite(Service::Gitlab),
            description: "在 GitLab MR 中发表普通评论、行级代码 Diff 评论（需传 position）、回复已有讨论线程或将讨论标记为已解决。",
            input_schema: json!({
                "type": "object",
                "required": ["action", "project", "iid"],
                "properties": {
                    "action": { "type": "string", "enum": ["add_note", "reply", "resolve"] },
                    "project": { "type": "string" },
                    "iid": { "type": "integer" },
                    "body": { "type": "string", "description": "评论或回复正文" },
                    "discussion_id": { "type": "string", "description": "reply/resolve 时必填" },
                    "resolved": { "type": "boolean", "description": "resolve 时默认 true" },
                    "position": {
                        "type": "object",
                        "description": "可选行级代码评论坐标：{ baseSha, startSha, headSha, oldPath, newPath, oldLine?, newLine? }"
                    }
                }
            }),
        },
        ToolDef {
            name: "gitlab_mr_approve",
            toolset: "gitlab",
            risk: RiskLevel::ExternalWrite(Service::Gitlab),
            description: "批准（Approve）或撤销批准 GitLab Merge Request。",
            input_schema: json!({
                "type": "object",
                "required": ["project", "iid"],
                "properties": {
                    "project": { "type": "string" },
                    "iid": { "type": "integer" },
                    "approve": { "type": "boolean", "description": "默认 true" }
                }
            }),
        },

        // ==================== 7. tasks (3) ====================
        ToolDef {
            name: "task_query",
            toolset: "tasks",
            risk: RiskLevel::ReadOnly,
            description: "查询 Seevon 智能空间自主任务列表、任务详情、内置工作流模板、Provider 合规策略、审批记录与交付物清单。",
            input_schema: json!({
                "type": "object",
                "required": ["mode"],
                "properties": {
                    "mode": { "type": "string", "enum": ["list", "get", "workflows", "policies", "profiles", "approvals", "artifacts"] },
                    "task_id": { "type": "string" }
                }
            }),
        },
        ToolDef {
            name: "task_delegate",
            toolset: "tasks",
            risk: RiskLevel::WorkspaceWrite,
            description: "在 Seevon 智能空间中创建自主任务草稿或提交进入待执行队列，以及更新草稿或取消任务。",
            input_schema: json!({
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "cancel"] },
                    "task_id": { "type": "string", "description": "cancel 时必填" },
                    "title": { "type": "string" },
                    "objective": { "type": "string", "description": "create 时必填：明确的任务目标描述" },
                    "workflow_id": { "type": "string", "description": "默认 software-delivery-v1" },
                    "project_id": { "type": "string", "description": "本地工作区目录或项目标识" },
                    "acceptance_criteria": { "type": "array", "items": { "type": "string" } },
                    "source_kind": { "type": "string", "enum": ["manual", "todo_delegation", "doc_delegation", "jira", "gitlab"] },
                    "source_ref_id": { "type": "string" },
                    "submit": { "type": "boolean", "description": "true 则进入 QUEUED 队列，默认 false 保存为 DRAFT 草稿" }
                }
            }),
        },
        ToolDef {
            name: "object_links_query",
            toolset: "tasks",
            risk: RiskLevel::ReadOnly,
            description: "查询 Seevon 统一工作图谱中与指定对象（todo / doc / task / jira / wiki / gitlab）关联的所有双向引用与委托关系。",
            input_schema: json!({
                "type": "object",
                "required": ["object_type", "object_id"],
                "properties": {
                    "object_type": { "type": "string" },
                    "object_id": { "type": "string" }
                }
            }),
        },
    ]
}

pub fn execute_tool<'a>(
    backend: &'a HybridBackend,
    caller: &'a CallerInfo,
    name: &'a str,
    args: Value,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String>> + Send + 'a>> {
    Box::pin(execute_tool_inner(backend, caller, name, args))
}

async fn execute_tool_inner(
    backend: &HybridBackend,
    caller: &CallerInfo,
    name: &str,
    args: Value,
) -> Result<String> {
    let str_arg = |k: &str| args.get(k).and_then(Value::as_str).map(str::to_string);
    let req_str = |k: &str| {
        str_arg(k).ok_or_else(|| Error::Other(format!("缺少必填参数：{k}")))
    };
    let max_chars = args
        .get("max_chars")
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .unwrap_or(DEFAULT_MAX_CHARS);

    let (result, untrusted_src): (Value, Option<String>) = match name {
        // ---------- core ----------
        "seevon_today_attention" => (backend.call(caller, "today_attention", json!({})).await?, None),
        "seevon_global_search" => {
            let query = req_str("query")?;
            let phase = str_arg("phase").filter(|p| p != "all");
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(10);
            let res = backend
                .call(
                    caller,
                    "global_search",
                    json!({ "query": query, "options": { "phase": phase, "limit": limit } }),
                )
                .await?;
            (res, Some("external:global-search".into()))
        }
        "seevon_worklog" => {
            let day = str_arg("day");
            (backend.call(caller, "ws_worklog", json!({ "day": day })).await?, None)
        }
        "seevon_activity" => {
            let action = str_arg("action").unwrap_or_else(|| "list".into());
            let unread_only = args.get("unread_only").and_then(Value::as_bool).unwrap_or(false);
            let mut feed = if action == "poll" {
                backend.call(caller, "jira_activity_poll", json!({})).await?
            } else {
                backend.call(caller, "jira_activity", json!({})).await?
            };
            if unread_only && let Some(arr) = feed.get_mut("events").and_then(Value::as_array_mut) {
                arr.retain(|e| !e.get("read").and_then(Value::as_bool).unwrap_or(false));
            }
            (feed, Some("external:activity".into()))
        }

        // ---------- workspace ----------
        "ws_todo_list" => {
            if let Some(id) = str_arg("id") {
                (backend.call(caller, "ws_todo_get", json!({ "id": id })).await?, None)
            } else {
                let filter = str_arg("filter").unwrap_or_else(|| "active".into());
                if filter == "deleted" {
                    (backend.call(caller, "ws_deleted_todos", json!({ "days": 30 })).await?, None)
                } else {
                    let all = backend.call(caller, "ws_todos", json!({})).await?;
                    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
                    let list: Vec<Value> = all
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
                    (Value::Array(list), None)
                }
            }
        }
        "ws_todo_upsert" => {
            let title = req_str("title")?;
            if let Some(id) = str_arg("id") {
                let mut patch = serde_json::Map::new();
                patch.insert("title".into(), json!(title));
                if let Some(notes_val) = args.get("notes") {
                    patch.insert("notes".into(), json!(notes_val.as_str().unwrap_or_default()));
                    patch.insert("markdownNotes".into(), json!(true));
                }
                if let Some(due_val) = args.get("due") {
                    patch.insert("due".into(), json!(due_val.as_str().unwrap_or_default()));
                }
                if let Some(prio_val) = args.get("priority").and_then(Value::as_i64) {
                    patch.insert("priority".into(), json!(prio_val));
                }
                if let Some(jira_val) = args.get("jira_key") {
                    let key_str = jira_val.as_str().unwrap_or_default().trim();
                    if key_str.is_empty() {
                        patch.insert("refSystem".into(), json!(""));
                        patch.insert("refKey".into(), json!(""));
                        patch.insert("refTitle".into(), json!(""));
                    } else {
                        patch.insert("refSystem".into(), json!("jira"));
                        patch.insert("refKey".into(), json!(key_str));
                    }
                }
                (
                    backend
                        .call(caller, "ws_patch_todo", json!({ "id": id, "patch": Value::Object(patch) }))
                        .await?,
                    None,
                )
            } else {
                let jira_key = str_arg("jira_key");
                let input = json!({
                    "title": title,
                    "notes": str_arg("notes").unwrap_or_default(),
                    "markdownNotes": args.get("notes").is_some(),
                    "due": str_arg("due"),
                    "priority": args.get("priority").and_then(Value::as_i64).unwrap_or(0),
                    "refSystem": jira_key.as_ref().map(|_| "jira"),
                    "refKey": jira_key,
                });
                (backend.call(caller, "ws_save_todo", json!({ "input": input })).await?, None)
            }
        }
        "ws_todo_complete" => {
            let action = req_str("action")?;
            let v = match action.as_str() {
                "sync_jira" => backend.call(caller, "ws_refresh_jira_todos", json!({})).await?,
                "done" => backend.call(caller, "ws_set_todo_done", json!({ "id": req_str("id")?, "done": true })).await?,
                "undone" => backend.call(caller, "ws_set_todo_done", json!({ "id": req_str("id")?, "done": false })).await?,
                "delete" => {
                    let id = req_str("id")?;
                    backend.call(caller, "ws_delete_todo", json!({ "id": id })).await?;
                    json!({ "deleted": id })
                }
                "restore" => backend.call(caller, "ws_restore_todo", json!({ "id": req_str("id")? })).await?,
                other => return Err(Error::Other(format!("不支持的 action：{other}"))),
            };
            (v, None)
        }
        "ws_doc_read" => {
            let mode = req_str("mode")?;
            let v = match mode.as_str() {
                "list" => {
                    let kind = str_arg("kind").unwrap_or_else(|| "page".into());
                    backend.call(caller, "ws_docs", json!({ "kind": kind })).await?
                }
                "get" => backend.call(caller, "ws_doc", json!({ "id": req_str("id")? })).await?,
                "daily" => backend.call(caller, "ws_daily", json!({ "day": str_arg("day") })).await?,
                "daily_days" => backend.call(caller, "ws_daily_days", json!({})).await?,
                "tags" => backend.call(caller, "ws_tags", json!({})).await?,
                "backlinks" => {
                    backend
                        .call(
                            caller,
                            "ws_backlinks",
                            json!({ "system": req_str("ref_system")?, "key": req_str("ref_key")? }),
                        )
                        .await?
                }
                other => return Err(Error::Other(format!("不支持的 mode：{other}"))),
            };
            (v, None)
        }
        "ws_doc_search" => {
            let query = req_str("query")?;
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(20);
            (backend.call(caller, "ws_search", json!({ "query": query, "limit": limit })).await?, None)
        }
        "ws_doc_upsert" => {
            let action = req_str("action")?;
            let v = match action.as_str() {
                "save" => {
                    if let Some(id) = str_arg("id") {
                        let mut patch = serde_json::Map::new();
                        if let Some(t) = args.get("title").and_then(Value::as_str) {
                            patch.insert("title".into(), json!(t));
                        }
                        if let Some(c) = args.get("content").and_then(Value::as_str) {
                            patch.insert("content".into(), json!(c));
                        }
                        if let Some(p) = args.get("parent_id") {
                            patch.insert("parentId".into(), json!(p.as_str().unwrap_or_default()));
                        }
                        if let Some(tags) = args.get("tags")
                            && !tags.is_null()
                        {
                            patch.insert("tags".into(), tags.clone());
                        }
                        if let Some(pinned) = args.get("pinned").and_then(Value::as_bool) {
                            patch.insert("pinned".into(), json!(pinned));
                        }
                        backend
                            .call(caller, "ws_patch_doc", json!({ "id": id, "patch": Value::Object(patch) }))
                            .await?
                    } else {
                        let input = json!({
                            "kind": str_arg("kind").unwrap_or_else(|| "note".into()),
                            "title": str_arg("title").unwrap_or_default(),
                            "content": str_arg("content").unwrap_or_default(),
                            "parentId": str_arg("parent_id"),
                            "tags": args.get("tags").cloned().unwrap_or_else(|| json!([])),
                            "pinned": args.get("pinned").and_then(Value::as_bool).unwrap_or(false),
                        });
                        backend.call(caller, "ws_save_doc", json!({ "input": input })).await?
                    }
                }
                "append_daily" => {
                    let day = str_arg("day").unwrap_or_else(|| chrono::Local::now().format("%Y-%m-%d").to_string());
                    let existing = backend.call(caller, "ws_daily", json!({ "day": day })).await?;
                    let old_content = existing.get("content").and_then(Value::as_str).unwrap_or("");
                    let append = req_str("content")?;
                    let merged = if old_content.trim().is_empty() {
                        append
                    } else {
                        format!("{}\n\n{}", old_content.trim_end(), append)
                    };
                    let input = json!({
                        "id": existing.get("id"),
                        "kind": "daily",
                        "title": day,
                        "content": merged,
                    });
                    backend.call(caller, "ws_save_doc", json!({ "input": input })).await?
                }
                "move" => {
                    backend
                        .call(
                            caller,
                            "ws_move_doc",
                            json!({ "id": req_str("id")?, "parentId": str_arg("parent_id"), "sort": 0.0 }),
                        )
                        .await?
                }
                "delete" => {
                    let count = backend.call(caller, "ws_delete_doc", json!({ "id": req_str("id")? })).await?;
                    json!({ "deletedCount": count })
                }
                "restore" => {
                    let count = backend.call(caller, "ws_restore_doc", json!({ "id": req_str("id")? })).await?;
                    json!({ "restoredCount": count })
                }
                other => return Err(Error::Other(format!("不支持的 action：{other}"))),
            };
            (v, None)
        }
        "ws_preview_file_or_asset" => {
            if let Some(asset_id) = str_arg("asset_id") {
                let fname = str_arg("filename").unwrap_or_else(|| asset_id.clone());
                (
                    backend
                        .call(caller, "ws_preview_asset", json!({ "id": asset_id, "filename": fname }))
                        .await?,
                    None,
                )
            } else {
                let path = req_str("file_path")?;
                (backend.call(caller, "preview_local_file", json!({ "path": path })).await?, None)
            }
        }

        // ---------- weekly ----------
        "weekly_generate_draft" => {
            let mode = str_arg("mode").unwrap_or_else(|| "draft".into());
            let section = str_arg("section");
            if mode == "load" {
                (
                    backend.call(caller, "weekly_load", json!({ "section": section })).await?,
                    Some("confluence:weekly".into()),
                )
            } else {
                (backend.call(caller, "weekly_draft", json!({ "section": section })).await?, None)
            }
        }
        "weekly_save_section" => {
            let action = req_str("action")?;
            let v = if action == "create_week" {
                backend.call(caller, "weekly_create_week", json!({})).await?
            } else {
                let input = args
                    .get("input")
                    .cloned()
                    .ok_or_else(|| Error::Other("缺少 input 参数".into()))?;
                backend.call(caller, "weekly_save", json!({ "input": input })).await?
            };
            (v, None)
        }

        // ---------- jira ----------
        "jira_issue_context" => {
            let key = req_str("key")?;
            let v = backend.call(caller, "jira_issue_context", json!({ "key": key })).await?;
            (v, Some(format!("jira:{key}")))
        }
        "jira_search" => {
            let mode = req_str("mode")?;
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(20);
            let v = match mode.as_str() {
                "jql" => {
                    backend
                        .call(
                            caller,
                            "jira_search",
                            json!({ "jql": req_str("jql")?, "startAt": 0, "maxResults": limit }),
                        )
                        .await?
                }
                "local_index" => {
                    backend
                        .call(
                            caller,
                            "jira_index_search",
                            json!({
                                "query": {
                                    "text": str_arg("text").unwrap_or_default(),
                                    "project": str_arg("project").unwrap_or_default(),
                                    "mine": args.get("mine").and_then(Value::as_bool).unwrap_or(false),
                                    "limit": limit
                                }
                            }),
                        )
                        .await?
                }
                "similar" => {
                    backend
                        .call(
                            caller,
                            "jira_similar_issues",
                            json!({ "key": req_str("key")?, "resolvedOnly": true }),
                        )
                        .await?
                }
                "transitions" => backend.call(caller, "jira_transitions", json!({ "key": req_str("key")? })).await?,
                "history" => backend.call(caller, "jira_history", json!({ "key": req_str("key")? })).await?,
                "worklogs" => backend.call(caller, "jira_worklogs", json!({ "key": req_str("key")? })).await?,
                "index_status" => backend.call(caller, "jira_index_status", json!({})).await?,
                other => return Err(Error::Other(format!("不支持的 mode：{other}"))),
            };
            (v, Some("jira:search".into()))
        }
        "jira_reminders_and_stats" => {
            let mode = req_str("mode")?;
            let v = if mode == "stats" {
                backend
                    .call(caller, "jira_stats", json!({ "period": str_arg("period").unwrap_or_else(|| "this-month".into()) }))
                    .await?
            } else {
                backend.call(caller, "jira_reminders", json!({})).await?
            };
            (v, None)
        }
        "jira_preview_attachment" => {
            let v = backend
                .call(
                    caller,
                    "jira_preview_attachment",
                    json!({
                        "url": req_str("url")?,
                        "filename": req_str("filename")?,
                        "mime": str_arg("mime"),
                        "service": str_arg("service").unwrap_or_else(|| "jira".into())
                    }),
                )
                .await?;
            (v, Some("external:attachment".into()))
        }
        "jira_mutate_issue" => {
            let action = req_str("action")?;
            let v = match action.as_str() {
                "create" => {
                    let fields = args.get("fields").cloned().ok_or_else(|| Error::Other("缺少 fields".into()))?;
                    backend.call(caller, "jira_create_issue", json!({ "fields": fields, "attachments": [] })).await?
                }
                "update" => {
                    let fields = args.get("fields").cloned().ok_or_else(|| Error::Other("缺少 fields".into()))?;
                    backend.call(caller, "jira_update_issue", json!({ "key": req_str("key")?, "fields": fields })).await?
                }
                "transition" => {
                    backend
                        .call(
                            caller,
                            "jira_transition",
                            json!({
                                "key": req_str("key")?,
                                "transitionId": req_str("transition_id")?,
                                "fields": args.get("fields").cloned().unwrap_or_else(|| json!({})),
                                "comment": str_arg("comment")
                            }),
                        )
                        .await?
                }
                "assign" => {
                    backend
                        .call(
                            caller,
                            "jira_assign",
                            json!({ "key": req_str("key")?, "assignee": args.get("assignee").cloned().unwrap_or(Value::Null) }),
                        )
                        .await?
                }
                "priority" => {
                    backend
                        .call(
                            caller,
                            "jira_set_priority",
                            json!({ "key": req_str("key")?, "priorityId": req_str("priority_id")? }),
                        )
                        .await?
                }
                "add_link" => {
                    backend
                        .call(
                            caller,
                            "jira_add_link",
                            json!({
                                "key": req_str("key")?,
                                "typeId": req_str("link_type_id")?,
                                "other": req_str("other_key")?,
                                "outward": args.get("outward").and_then(Value::as_bool).unwrap_or(true)
                            }),
                        )
                        .await?
                }
                other => return Err(Error::Other(format!("不支持的 action：{other}"))),
            };
            (v, None)
        }
        "jira_comment" => {
            let action = req_str("action")?;
            let key = req_str("key")?;
            let v = match action.as_str() {
                "add" => backend.call(caller, "jira_add_comment", json!({ "key": key, "body": req_str("body")? })).await?,
                "update" => {
                    backend
                        .call(
                            caller,
                            "jira_update_comment",
                            json!({ "key": key, "id": req_str("comment_id")?, "body": req_str("body")? }),
                        )
                        .await?
                }
                "delete" => {
                    let cid = req_str("comment_id")?;
                    backend.call(caller, "jira_delete_comment", json!({ "key": key, "id": cid })).await?;
                    json!({ "deleted": cid })
                }
                other => return Err(Error::Other(format!("不支持的 action：{other}"))),
            };
            (v, None)
        }
        "jira_worklog_mutate" => {
            let action = req_str("action")?;
            let key = req_str("key")?;
            let v = match action.as_str() {
                "add" | "update" => {
                    backend
                        .call(
                            caller,
                            "jira_save_worklog",
                            json!({
                                "key": key,
                                "id": str_arg("worklog_id"),
                                "input": {
                                    "started": req_str("started")?,
                                    "timeSpent": req_str("time_spent")?,
                                    "comment": str_arg("comment").unwrap_or_default()
                                }
                            }),
                        )
                        .await?
                }
                "delete" => {
                    backend
                        .call(caller, "jira_delete_worklog", json!({ "key": key, "id": req_str("worklog_id")? }))
                        .await?
                }
                other => return Err(Error::Other(format!("不支持的 action：{other}"))),
            };
            (v, None)
        }

        // ---------- wiki ----------
        "wiki_search_and_browse" => {
            let mode = req_str("mode")?;
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(20);
            let v = match mode.as_str() {
                "search" => {
                    backend
                        .call(
                            caller,
                            "wiki_search",
                            json!({
                                "query": {
                                    "text": req_str("text")?,
                                    "space": str_arg("space").unwrap_or_default(),
                                    "mine": false,
                                    "days": 0,
                                    "kind": "",
                                    "limit": limit
                                },
                                "server": args.get("server").and_then(Value::as_bool).unwrap_or(false),
                                "start": 0
                            }),
                        )
                        .await?
                }
                "spaces" => backend.call(caller, "wiki_spaces", json!({})).await?,
                "roots" => backend.call(caller, "wiki_space_roots", json!({ "space": req_str("space")? })).await?,
                "children" => backend.call(caller, "wiki_children", json!({ "page": req_str("page")? })).await?,
                "recent" => backend.call(caller, "wiki_recent", json!({ "limit": limit })).await?,
                "by_issue" => backend.call(caller, "wiki_issue_pages", json!({ "key": req_str("issue_key")? })).await?,
                "resolve" => backend.call(caller, "wiki_resolve", json!({ "input": req_str("text")? })).await?,
                "index_status" => backend.call(caller, "wiki_index_status", json!({})).await?,
                other => return Err(Error::Other(format!("不支持的 mode：{other}"))),
            };
            (v, Some("confluence:browse".into()))
        }
        "wiki_page_read" => {
            let page = req_str("page")?;
            let include = str_arg("include").unwrap_or_else(|| "markdown".into());
            let v = match include.as_str() {
                "markdown" => backend.call(caller, "wiki_page", json!({ "page": page, "format": "markdown" })).await?,
                "detail" => backend.call(caller, "wiki_page", json!({ "page": page })).await?,
                "versions" => backend.call(caller, "wiki_versions", json!({ "page": page })).await?,
                "comments" => backend.call(caller, "wiki_comments", json!({ "page": page })).await?,
                "attachments" => backend.call(caller, "wiki_attachments", json!({ "page": page })).await?,
                other => return Err(Error::Other(format!("不支持的 include：{other}"))),
            };
            (v, Some(format!("wiki:{page}")))
        }
        "wiki_page_diff" => {
            let page = req_str("page")?;
            let from = args.get("from_version").and_then(Value::as_u64).ok_or_else(|| Error::Other("缺少 from_version".into()))?;
            let to = args.get("to_version").and_then(Value::as_u64).ok_or_else(|| Error::Other("缺少 to_version".into()))?;
            let v = backend.call(caller, "wiki_diff", json!({ "page": page, "from": from, "to": to })).await?;
            (v, Some(format!("wiki:{page}")))
        }
        "wiki_edit_prepare" => {
            let page = req_str("page")?;
            let v = backend.call(caller, "wiki_agent_prepare_edit", json!({ "page": page })).await?;
            (v, Some(format!("wiki:{page}")))
        }
        "wiki_edit_commit" => {
            let action = req_str("action")?;
            let v = match action.as_str() {
                "commit_edit" => {
                    backend
                        .call(
                            caller,
                            "wiki_agent_commit_edit",
                            json!({
                                "editToken": req_str("edit_token")?,
                                "title": str_arg("title"),
                                "editableXhtml": req_str("editable_xhtml")?,
                                "minorEdit": args.get("minor_edit").and_then(Value::as_bool).unwrap_or(false),
                                "message": str_arg("message").unwrap_or_default(),
                                "dryRun": args.get("dry_run").and_then(Value::as_bool).unwrap_or(true),
                            }),
                        )
                        .await?
                }
                "create_markdown" => {
                    backend
                        .call(
                            caller,
                            "wiki_create_markdown",
                            json!({
                                "space": req_str("space")?,
                                "parent": str_arg("parent"),
                                "title": req_str("title")?,
                                "markdown": req_str("markdown")?
                            }),
                        )
                        .await?
                }
                "add_comment" => {
                    backend
                        .call(
                            caller,
                            "wiki_add_comment",
                            json!({
                                "page": req_str("page")?,
                                "parent": str_arg("parent"),
                                "text": req_str("text")?
                            }),
                        )
                        .await?
                }
                "set_task" => {
                    backend
                        .call(
                            caller,
                            "wiki_set_task",
                            json!({
                                "page": req_str("page")?,
                                "task": req_str("task_id")?,
                                "done": args.get("done").and_then(Value::as_bool).unwrap_or(true)
                            }),
                        )
                        .await?;
                    json!({ "ok": true })
                }
                other => return Err(Error::Other(format!("不支持的 action：{other}"))),
            };
            (v, None)
        }
        "wiki_kb_bridge" => {
            let action = req_str("action")?;
            let v = match action.as_str() {
                "clip_jira" => {
                    backend
                        .call(
                            caller,
                            "kb_clip_jira",
                            json!({ "key": req_str("jira_key")?, "parentId": str_arg("parent_doc_id") }),
                        )
                        .await?
                }
                "clip_wiki" => {
                    backend
                        .call(
                            caller,
                            "kb_clip_wiki",
                            json!({
                                "page": req_str("wiki_page")?,
                                "parentId": str_arg("parent_doc_id"),
                                "reclipDocId": str_arg("reclip_doc_id")
                            }),
                        )
                        .await?
                }
                "publish_to_wiki" => {
                    backend
                        .call(
                            caller,
                            "kb_publish_to_wiki",
                            json!({
                                "docId": req_str("doc_id")?,
                                "mode": str_arg("publish_mode").unwrap_or_else(|| "create".into()),
                                "parent": str_arg("wiki_parent_page")
                            }),
                        )
                        .await?
                }
                other => return Err(Error::Other(format!("不支持的 action：{other}"))),
            };
            (v, None)
        }

        // ---------- gitlab ----------
        "gitlab_repo_read" => {
            let mode = req_str("mode")?;
            let v = match mode.as_str() {
                "projects" => backend.call(caller, "gl_projects", json!({ "search": str_arg("search") })).await?,
                "project" => {
                    backend
                        .call(
                            caller,
                            "gl_project",
                            json!({ "id": args.get("project_id"), "path": str_arg("project_path") }),
                        )
                        .await?
                }
                "branches" => {
                    let pid = args.get("project_id").and_then(Value::as_u64).ok_or_else(|| Error::Other("缺少 project_id".into()))?;
                    backend.call(caller, "gl_branches", json!({ "project": pid, "search": str_arg("search") })).await?
                }
                "tree" => {
                    let pid = args.get("project_id").and_then(Value::as_u64).ok_or_else(|| Error::Other("缺少 project_id".into()))?;
                    backend
                        .call(
                            caller,
                            "gl_tree",
                            json!({ "project": pid, "gitRef": req_str("git_ref")?, "path": str_arg("path").unwrap_or_default() }),
                        )
                        .await?
                }
                "file" => {
                    let pid = args.get("project_id").and_then(Value::as_u64).ok_or_else(|| Error::Other("缺少 project_id".into()))?;
                    backend
                        .call(
                            caller,
                            "gl_file",
                            json!({ "project": pid, "gitRef": req_str("git_ref")?, "path": req_str("path")? }),
                        )
                        .await?
                }
                "commits" => {
                    let pid = args.get("project_id").and_then(Value::as_u64).ok_or_else(|| Error::Other("缺少 project_id".into()))?;
                    backend
                        .call(
                            caller,
                            "gl_commits",
                            json!({
                                "project": pid,
                                "gitRef": req_str("git_ref")?,
                                "path": str_arg("path"),
                                "page": args.get("page").and_then(Value::as_u64).unwrap_or(1)
                            }),
                        )
                        .await?
                }
                "commit" => {
                    let pid = args.get("project_id").and_then(Value::as_u64).ok_or_else(|| Error::Other("缺少 project_id".into()))?;
                    backend.call(caller, "gl_commit", json!({ "project": pid, "sha": req_str("sha")? })).await?
                }
                "compare" => {
                    let pid = args.get("project_id").and_then(Value::as_u64).ok_or_else(|| Error::Other("缺少 project_id".into()))?;
                    backend
                        .call(
                            caller,
                            "gl_compare",
                            json!({ "project": pid, "from": req_str("from")?, "to": req_str("to")? }),
                        )
                        .await?
                }
                "related_issues" => {
                    backend
                        .call(
                            caller,
                            "code_related_issues",
                            json!({
                                "target": {
                                    "projectPath": req_str("project_path")?,
                                    "branch": str_arg("git_ref"),
                                    "sha": str_arg("sha"),
                                    "iid": args.get("iid"),
                                    "text": str_arg("search").unwrap_or_default()
                                }
                            }),
                        )
                        .await?
                }
                "issue_code_refs" => {
                    backend.call(caller, "issue_code_refs", json!({ "key": req_str("issue_key")? })).await?
                }
                other => return Err(Error::Other(format!("不支持的 mode：{other}"))),
            };
            (v, Some("gitlab:repo".into()))
        }
        "gitlab_mr_context" => {
            let mode = req_str("mode")?;
            let query = json!({
                "state": str_arg("state").unwrap_or_else(|| "opened".into()),
                "search": str_arg("search")
            });
            let v = match mode.as_str() {
                "list" => {
                    let scope = str_arg("scope").unwrap_or_else(|| "reviewer".into());
                    backend.call(caller, "gl_merge_requests", json!({ "scope": scope, "query": query })).await?
                }
                "project_list" => {
                    backend
                        .call(caller, "gl_project_merge_requests", json!({ "project": req_str("project")?, "query": query }))
                        .await?
                }
                "full_context" => {
                    let iid = args.get("iid").and_then(Value::as_u64).ok_or_else(|| Error::Other("缺少 iid".into()))?;
                    backend.call(caller, "gl_mr_context", json!({ "project": req_str("project")?, "iid": iid })).await?
                }
                "changes" => {
                    let iid = args.get("iid").and_then(Value::as_u64).ok_or_else(|| Error::Other("缺少 iid".into()))?;
                    backend.call(caller, "gl_mr_changes", json!({ "project": req_str("project")?, "iid": iid })).await?
                }
                "discussions" => {
                    let iid = args.get("iid").and_then(Value::as_u64).ok_or_else(|| Error::Other("缺少 iid".into()))?;
                    backend.call(caller, "gl_mr_discussions", json!({ "project": req_str("project")?, "iid": iid })).await?
                }
                other => return Err(Error::Other(format!("不支持的 mode：{other}"))),
            };
            (v, Some("gitlab:mr".into()))
        }
        "gitlab_mr_create_or_update" => {
            let action = req_str("action")?;
            let project = req_str("project")?;
            let v = if action == "create" {
                backend
                    .call(
                        caller,
                        "gl_mr_create",
                        json!({
                            "project": project,
                            "mr": {
                                "sourceBranch": req_str("source_branch")?,
                                "targetBranch": req_str("target_branch")?,
                                "title": req_str("title")?,
                                "description": str_arg("description").unwrap_or_default(),
                                "removeSourceBranch": args.get("remove_source_branch").and_then(Value::as_bool).unwrap_or(false),
                                "squash": args.get("squash").and_then(Value::as_bool).unwrap_or(false),
                            }
                        }),
                    )
                    .await?
            } else {
                let iid = args.get("iid").and_then(Value::as_u64).ok_or_else(|| Error::Other("缺少 iid".into()))?;
                backend
                    .call(
                        caller,
                        "gl_mr_update",
                        json!({
                            "project": project,
                            "iid": iid,
                            "update": {
                                "title": str_arg("title"),
                                "description": str_arg("description"),
                                "targetBranch": str_arg("target_branch"),
                                "stateEvent": str_arg("state_event"),
                                "removeSourceBranch": args.get("remove_source_branch").and_then(Value::as_bool),
                                "squash": args.get("squash").and_then(Value::as_bool),
                            }
                        }),
                    )
                    .await?
            };
            (v, None)
        }
        "gitlab_mr_discuss" => {
            let action = req_str("action")?;
            let project = req_str("project")?;
            let iid = args.get("iid").and_then(Value::as_u64).ok_or_else(|| Error::Other("缺少 iid".into()))?;
            let v = match action.as_str() {
                "add_note" => {
                    backend
                        .call(
                            caller,
                            "gl_mr_add_note",
                            json!({
                                "project": project,
                                "iid": iid,
                                "body": req_str("body")?,
                                "position": args.get("position").cloned()
                            }),
                        )
                        .await?
                }
                "reply" => {
                    backend
                        .call(
                            caller,
                            "gl_mr_reply",
                            json!({
                                "project": project,
                                "iid": iid,
                                "discussion": req_str("discussion_id")?,
                                "body": req_str("body")?
                            }),
                        )
                        .await?
                }
                "resolve" => {
                    backend
                        .call(
                            caller,
                            "gl_mr_resolve",
                            json!({
                                "project": project,
                                "iid": iid,
                                "discussion": req_str("discussion_id")?,
                                "resolved": args.get("resolved").and_then(Value::as_bool).unwrap_or(true)
                            }),
                        )
                        .await?
                }
                other => return Err(Error::Other(format!("不支持的 action：{other}"))),
            };
            (v, None)
        }
        "gitlab_mr_approve" => {
            let project = req_str("project")?;
            let iid = args.get("iid").and_then(Value::as_u64).ok_or_else(|| Error::Other("缺少 iid".into()))?;
            let approve = args.get("approve").and_then(Value::as_bool).unwrap_or(true);
            (
                backend
                    .call(caller, "gl_mr_approve", json!({ "project": project, "iid": iid, "approve": approve }))
                    .await?,
                None,
            )
        }

        // ---------- tasks ----------
        "task_query" => {
            let mode = req_str("mode")?;
            let v = match mode.as_str() {
                "list" => backend.call(caller, "task_list", json!({})).await?,
                "get" => backend.call(caller, "task_get", json!({ "id": req_str("task_id")? })).await?,
                "workflows" => backend.call(caller, "workflow_templates", json!({})).await?,
                "policies" => backend.call(caller, "provider_policies", json!({})).await?,
                "profiles" => backend.call(caller, "agent_profiles", json!({})).await?,
                "approvals" => backend.call(caller, "task_approvals", json!({ "taskId": str_arg("task_id") })).await?,
                "artifacts" => backend.call(caller, "artifact_list", json!({ "taskId": str_arg("task_id") })).await?,
                other => return Err(Error::Other(format!("不支持的 mode：{other}"))),
            };
            (v, None)
        }
        "task_delegate" => {
            let action = req_str("action")?;
            let v = match action.as_str() {
                "create" => {
                    let kind = match str_arg("source_kind").as_deref() {
                        Some("todo_delegation") => TaskSourceKind::TodoDelegation,
                        Some("doc_delegation") => TaskSourceKind::DocDelegation,
                        Some("jira") => TaskSourceKind::Jira,
                        Some("gitlab") => TaskSourceKind::Gitlab,
                        _ => TaskSourceKind::Manual,
                    };
                    let criteria: Vec<String> = args
                        .get("acceptance_criteria")
                        .cloned()
                        .and_then(|v| serde_json::from_value(v).ok())
                        .unwrap_or_default();
                    let spec = TaskSpec {
                        schema_version: 1,
                        source: TaskSource {
                            kind,
                            ref_id: str_arg("source_ref_id"),
                            ref_title: None,
                        },
                        objective: req_str("objective")?,
                        project_id: str_arg("project_id"),
                        workflow_id: str_arg("workflow_id").unwrap_or_else(|| "software-delivery-v1".into()),
                        role_profiles: Default::default(),
                        acceptance_criteria: criteria,
                        context_refs: Vec::new(),
                        approval: Default::default(),
                        execution: Default::default(),
                        deliverables: Vec::new(),
                    };
                    backend
                        .call(
                            caller,
                            "task_create",
                            json!({
                                "input": {
                                    "title": str_arg("title"),
                                    "spec": spec,
                                    "submit": args.get("submit").and_then(Value::as_bool).unwrap_or(false)
                                }
                            }),
                        )
                        .await?
                }
                "cancel" => {
                    backend.call(caller, "task_cancel", json!({ "id": req_str("task_id")? })).await?
                }
                other => return Err(Error::Other(format!("不支持的 action：{other}"))),
            };
            (v, None)
        }
        "object_links_query" => (
            backend
                .call(
                    caller,
                    "object_links_for",
                    json!({
                        "objectType": req_str("object_type")?,
                        "objectId": req_str("object_id")?
                    }),
                )
                .await?,
            None,
        ),

        other => return Err(Error::Other(format!("未知的 MCP 工具：{other}"))),
    };

    Ok(format_json_result(&result, untrusted_src.as_deref(), max_chars))
}
