use serde::{Deserialize, Serialize};

/// 附在待办、笔记与知识库文档等工作项上的任意文件或图片；二进制内容存放在 `assets` 表中并随同步文件夹流转。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileAttachment {
    pub id: String,
    pub name: String,
    pub mime: String,
    pub size: usize,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChecklistItem {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub done: bool,
}

/// 待办（已吸收 Swift 版增强：富文本 Markdown 备注、文件附件、重复撤回 `next_id`、来源基线 `source_title`/`source_due`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Todo {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub markdown_notes: bool,
    #[serde(default)]
    pub done: bool,
    pub completed_at: Option<i64>,
    pub due: Option<String>,
    #[serde(default)]
    pub priority: i64,
    #[serde(default)]
    pub sort: f64,
    pub ref_system: Option<String>,
    pub ref_key: Option<String>,
    pub ref_title: Option<String>,
    pub source: Option<String>,
    #[serde(default)]
    pub source_title: Option<String>,
    #[serde(default)]
    pub source_due: Option<String>,
    #[serde(default)]
    pub auto_done: bool,
    #[serde(default)]
    pub remind_at: Option<i64>,
    #[serde(default)]
    pub repeat: Option<String>,
    #[serde(default)]
    pub next_id: Option<String>,
    #[serde(default)]
    pub checklist: Vec<ChecklistItem>,
    #[serde(default)]
    pub attachments: Vec<FileAttachment>,
    pub created_at: i64,
    pub updated_at: i64,
    pub updated_by: String,
    #[serde(default)]
    pub deleted: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TodoInput {
    pub id: Option<String>,
    pub title: String,
    pub notes: String,
    pub markdown_notes: Option<bool>,
    pub done: bool,
    pub due: Option<String>,
    pub priority: i64,
    pub ref_system: Option<String>,
    pub ref_key: Option<String>,
    pub ref_title: Option<String>,
    pub remind_at: Option<i64>,
    pub repeat: Option<String>,
    pub checklist: Vec<ChecklistItem>,
    pub attachments: Option<Vec<FileAttachment>>,
}

/// 针对已有待办的字段级局部更新：`None` 表示保持原值不变；字符串类字段传 `Some("")` 表示显式清空。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TodoPatch {
    pub title: Option<String>,
    pub notes: Option<String>,
    pub markdown_notes: Option<bool>,
    pub done: Option<bool>,
    pub due: Option<String>,
    pub priority: Option<i64>,
    pub ref_system: Option<String>,
    pub ref_key: Option<String>,
    pub ref_title: Option<String>,
    pub remind_at: Option<Option<i64>>,
    pub repeat: Option<String>,
    pub checklist: Option<Vec<ChecklistItem>>,
    pub attachments: Option<Vec<FileAttachment>>,
}

/// 到时间需要发出的本地提醒（仅来自待办，已彻底移除 Inbox 提醒来源）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DueAlert {
    pub item_type: String,
    pub id: String,
    pub title: String,
}

/// 文档：笔记（`note`）、知识库页面（`page`）、模板（`jira-template`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Doc {
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub content: String,
    pub parent_id: Option<String>,
    #[serde(default)]
    pub sort: f64,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub pinned: bool,
    pub source_system: Option<String>,
    pub source_key: Option<String>,
    pub source_url: Option<String>,
    #[serde(default)]
    pub published_url: Option<String>,
    #[serde(default)]
    pub attachments: Vec<FileAttachment>,
    pub created_at: i64,
    pub updated_at: i64,
    pub updated_by: String,
    #[serde(default)]
    pub base_at: i64,
    #[serde(default)]
    pub deleted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocSummary {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub excerpt: String,
    pub parent_id: Option<String>,
    pub sort: f64,
    pub tags: Vec<String>,
    pub pinned: bool,
    pub source_system: Option<String>,
    pub source_key: Option<String>,
    pub published_url: Option<String>,
    #[serde(default)]
    pub attachment_count: usize,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DocInput {
    pub id: Option<String>,
    pub kind: String,
    pub title: String,
    pub content: String,
    pub parent_id: Option<String>,
    pub tags: Vec<String>,
    pub pinned: bool,
    pub source_system: Option<String>,
    pub source_key: Option<String>,
    pub source_url: Option<String>,
    pub published_url: Option<String>,
    #[serde(default)]
    pub attachments: Option<Vec<FileAttachment>>,
}

/// 针对已有文档的字段级局部更新：`None` 表示保持原值不变；`parent_id` 传 `Some("")` 表示移回顶层。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DocPatch {
    pub title: Option<String>,
    pub content: Option<String>,
    pub parent_id: Option<String>,
    pub tags: Option<Vec<String>>,
    pub pinned: Option<bool>,
    #[serde(default)]
    pub attachments: Option<Vec<FileAttachment>>,
}

/// 反向链接（包含待办、文档以及自主任务）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Backlink {
    pub item_type: String,
    pub id: String,
    pub kind: String,
    pub title: String,
    pub relation: String,
    pub done: bool,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit {
    pub item_type: String,
    pub id: String,
    pub kind: String,
    pub title: String,
    pub snippet: String,
    pub done: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetMeta {
    pub id: String,
    pub mime: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncReport {
    pub exported: usize,
    pub imported: usize,
    pub conflicts: usize,
    pub devices: usize,
    pub finished_at: i64,
}

/// 工作空间数据库在线备份或恢复后的元信息与统计摘要（PRD §16）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceBackupInfo {
    pub path: String,
    pub size_bytes: u64,
    pub created_at: i64,
    pub schema_version: u32,
    pub todo_count: usize,
    pub doc_count: usize,
    pub task_count: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JiraTodoSync {
    pub added: usize,
    pub completed: usize,
    pub reopened: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssignedIssue {
    pub key: String,
    pub summary: String,
    pub due: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssignedWikiTask {
    pub page_id: String,
    pub page_title: String,
    pub task_id: String,
    pub text: String,
    pub due: Option<String>,
}

/// 外部入口（CLI / MCP / 本地 IPC）的操作审计记录，仅存储在本机库，不参与多设备同步。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditLogEntry {
    pub id: String,
    pub at: i64,
    pub channel: String,
    pub actor: String,
    pub action: String,
    pub resource: String,
    pub risk_level: String,
    pub allowed: bool,
    pub detail: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditLogInput {
    pub channel: String,
    pub actor: String,
    pub action: String,
    pub resource: String,
    pub risk_level: String,
    pub allowed: bool,
    pub detail: String,
    pub error: Option<String>,
}
