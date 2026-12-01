//! Seevon 工作空间本地优先存储（SQLite + FTS5 + 类型化关联图谱 + 多设备 `Seevon/v1/` 同步）。
//!
//! 严格遵循 PRD D-02 / WS-02：彻底去除独立 Inbox 数据表与同步模型。

mod model;
pub mod sync;
pub mod tasks;
#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::path::Path;
use std::sync::Mutex;

use rusqlite::{Connection, OptionalExtension, Row, params};
use seevon_core::{Error, Result};
use seevon_document::markdown::extract_references;
use seevon_domain::LinkRelation;

pub use model::*;
pub use seevon_document::markdown::plain_text;
pub use tasks::{CreateTaskInput, SaveAgentProfileInput};

const SCHEMA_VERSION: i64 = 1;

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS sync_cursors (
    device TEXT PRIMARY KEY,
    offset INTEGER NOT NULL,
    generation TEXT NOT NULL DEFAULT ''
);

CREATE TABLE IF NOT EXISTS todos (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    notes TEXT NOT NULL DEFAULT '',
    markdown_notes INTEGER NOT NULL DEFAULT 0,
    done INTEGER NOT NULL DEFAULT 0,
    completed_at INTEGER,
    due TEXT,
    priority INTEGER NOT NULL DEFAULT 0,
    sort REAL NOT NULL DEFAULT 0,
    ref_system TEXT,
    ref_key TEXT,
    ref_title TEXT,
    source TEXT,
    source_title TEXT,
    source_due TEXT,
    auto_done INTEGER NOT NULL DEFAULT 0,
    remind_at INTEGER,
    repeat TEXT,
    next_id TEXT,
    checklist TEXT NOT NULL DEFAULT '[]',
    attachments TEXT NOT NULL DEFAULT '[]',
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    updated_by TEXT NOT NULL,
    deleted INTEGER NOT NULL DEFAULT 0,
    dirty INTEGER NOT NULL DEFAULT 1
);
CREATE INDEX IF NOT EXISTS idx_todos_active ON todos(deleted, done, due);

CREATE TABLE IF NOT EXISTS docs (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    title TEXT NOT NULL DEFAULT '',
    content TEXT NOT NULL DEFAULT '',
    parent_id TEXT,
    sort REAL NOT NULL DEFAULT 0,
    tags TEXT NOT NULL DEFAULT '[]',
    day TEXT,
    pinned INTEGER NOT NULL DEFAULT 0,
    source_system TEXT,
    source_key TEXT,
    source_url TEXT,
    published_url TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    updated_by TEXT NOT NULL,
    base_at INTEGER NOT NULL DEFAULT 0,
    deleted INTEGER NOT NULL DEFAULT 0,
    dirty INTEGER NOT NULL DEFAULT 1
);
CREATE INDEX IF NOT EXISTS idx_docs_kind ON docs(kind, deleted);
CREATE INDEX IF NOT EXISTS idx_docs_parent ON docs(parent_id, deleted);

CREATE TABLE IF NOT EXISTS assets (
    id TEXT PRIMARY KEY,
    mime TEXT NOT NULL,
    data BLOB,
    created_at INTEGER NOT NULL,
    dirty INTEGER NOT NULL DEFAULT 1
);

CREATE TABLE IF NOT EXISTS object_links (
    source_type TEXT NOT NULL,
    source_id TEXT NOT NULL,
    target_type TEXT NOT NULL,
    target_id TEXT NOT NULL,
    relation TEXT NOT NULL DEFAULT 'reference',
    created_at INTEGER NOT NULL,
    PRIMARY KEY (source_type, source_id, target_type, target_id, relation)
);
CREATE INDEX IF NOT EXISTS idx_object_links_target ON object_links(target_type, target_id);

-- 智能工作本地运行表（严禁参与普通文件夹多设备同步）
CREATE TABLE IF NOT EXISTS tasks (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    objective TEXT NOT NULL,
    status TEXT NOT NULL,
    revision INTEGER NOT NULL DEFAULT 1,
    spec_json TEXT NOT NULL,
    plan_json TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_tasks_status ON tasks(status, updated_at DESC);

CREATE TABLE IF NOT EXISTS approvals (
    id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    subject_type TEXT NOT NULL,
    subject_version INTEGER NOT NULL,
    requested_action TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    decision_note TEXT,
    created_at INTEGER NOT NULL,
    decided_at INTEGER
);

CREATE TABLE IF NOT EXISTS artifacts (
    id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    title TEXT NOT NULL,
    summary TEXT NOT NULL DEFAULT '',
    storage_ref TEXT,
    external_url TEXT,
    verified INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS agent_profiles (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    provider_type TEXT NOT NULL,
    role_default TEXT,
    config_json TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS fired_alerts (id TEXT PRIMARY KEY, at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS cli_mcp_audit_logs (
    id TEXT PRIMARY KEY,
    at INTEGER NOT NULL,
    channel TEXT NOT NULL,
    actor TEXT NOT NULL,
    action TEXT NOT NULL,
    resource TEXT NOT NULL DEFAULT '',
    risk_level TEXT NOT NULL,
    allowed INTEGER NOT NULL,
    detail TEXT NOT NULL DEFAULT '',
    error TEXT
);
CREATE INDEX IF NOT EXISTS idx_audit_logs_at ON cli_mcp_audit_logs(at DESC);
CREATE VIRTUAL TABLE IF NOT EXISTS search USING fts5(item_type UNINDEXED, item_id UNINDEXED, title, body, tokenize = 'trigram');
"#;

pub(crate) const TODO_COLUMNS: &str = "id, title, notes, markdown_notes, done, completed_at, due, priority, sort, ref_system, ref_key, ref_title, source, source_title, source_due, auto_done, remind_at, repeat, next_id, checklist, attachments, created_at, updated_at, updated_by, deleted";
pub(crate) const DOC_COLUMNS: &str = "id, kind, title, content, parent_id, sort, tags, day, pinned, source_system, source_key, source_url, published_url, created_at, updated_at, updated_by, base_at, deleted";

pub struct Workspace {
    pub(crate) conn: Mutex<Connection>,
    pub(crate) device: String,
}

pub(crate) trait Db<T> {
    fn db(self) -> Result<T>;
}

impl<T> Db<T> for rusqlite::Result<T> {
    fn db(self) -> Result<T> {
        self.map_err(|e| Error::Other(format!("本地数据库错误：{e}")))
    }
}

pub(crate) fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub(crate) fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

pub const TEMPLATE_KIND: &str = "jira-template";

pub fn daily_id(day: &str) -> String {
    format!("daily-{day}")
}

pub fn jira_todo_id(key: &str) -> String {
    format!("jira-{key}")
}

pub fn wiki_todo_id(page_id: &str, task_id: &str) -> String {
    format!("wiki-{page_id}-{task_id}")
}

struct SourceTodo {
    id: String,
    ref_system: String,
    ref_key: String,
    ref_title: String,
    title: String,
    due: Option<String>,
}

impl Workspace {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let conn = Connection::open(path).db()?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;",
        )
        .db()?;
        conn.execute_batch(SCHEMA).db()?;
        conn.execute(
            "INSERT OR IGNORE INTO meta (key, value) VALUES ('schema_version', ?1)",
            params![SCHEMA_VERSION.to_string()],
        )
        .db()?;
        let device = match conn
            .query_row("SELECT value FROM meta WHERE key = 'device_id'", [], |r| r.get::<_, String>(0))
            .optional()
            .db()?
        {
            Some(id) => id,
            None => {
                let id = new_id();
                conn.execute("INSERT INTO meta (key, value) VALUES ('device_id', ?1)", params![id]).db()?;
                id
            }
        };
        Ok(Self { conn: Mutex::new(conn), device })
    }

    pub fn device_id(&self) -> &str {
        &self.device
    }

    pub fn get_meta(&self, key: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT value FROM meta WHERE key = ?1", params![key], |r| r.get(0))
            .optional()
            .db()
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)", params![key, value])
            .db()?;
        Ok(())
    }

    fn stamp(previous: Option<i64>) -> i64 {
        let now = now_ms();
        previous.map_or(now, |p| now.max(p + 1))
    }

    // ---------- 待办 ----------

    pub fn todos(&self) -> Result<Vec<Todo>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(&format!("SELECT {TODO_COLUMNS} FROM todos WHERE deleted = 0 ORDER BY done, sort, created_at"))
            .db()?;
        stmt.query_map([], todo_from_row).db()?.collect::<rusqlite::Result<Vec<_>>>().db()
    }

    pub fn overdue_todos(&self, today: &str) -> Result<Vec<Todo>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {TODO_COLUMNS} FROM todos WHERE deleted = 0 AND done = 0 AND due IS NOT NULL AND due < ?1 ORDER BY due, priority DESC"
            ))
            .db()?;
        stmt.query_map(params![today], todo_from_row)
            .db()?
            .collect::<rusqlite::Result<Vec<_>>>()
            .db()
    }

    pub fn deleted_todos(&self, since_ms: i64) -> Result<Vec<Todo>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {TODO_COLUMNS} FROM todos WHERE deleted = 1 AND updated_at >= ?1 ORDER BY updated_at DESC"
            ))
            .db()?;
        stmt.query_map(params![since_ms], todo_from_row)
            .db()?
            .collect::<rusqlite::Result<Vec<_>>>()
            .db()
    }

    pub fn todo(&self, id: &str) -> Result<Option<Todo>> {
        let conn = self.conn.lock().unwrap();
        load_todo(&conn, id)
    }

    pub fn save_todo(&self, input: TodoInput) -> Result<Todo> {
        let conn = self.conn.lock().unwrap();
        let existing = match &input.id {
            Some(id) => load_todo(&conn, id)?,
            None => None,
        };
        let updated_at = Self::stamp(existing.as_ref().map(|t| t.updated_at));
        let was_done = existing.as_ref().is_some_and(|t| t.done);
        let todo = match existing {
            Some(old) => Todo {
                completed_at: match (old.done, input.done) {
                    (false, true) => Some(updated_at),
                    (_, false) => None,
                    _ => old.completed_at,
                },
                auto_done: old.auto_done && old.done == input.done,
                title: input.title,
                notes: input.notes,
                markdown_notes: input.markdown_notes.unwrap_or(old.markdown_notes),
                done: input.done,
                due: input.due.filter(|d| !d.is_empty()),
                priority: input.priority,
                ref_system: input.ref_system,
                ref_key: input.ref_key,
                ref_title: input.ref_title,
                remind_at: input.remind_at,
                repeat: input.repeat.filter(|r| !r.is_empty()),
                checklist: input.checklist,
                attachments: input.attachments.unwrap_or(old.attachments),
                updated_at,
                updated_by: self.device.clone(),
                ..old
            },
            None => {
                let sort = conn
                    .query_row("SELECT COALESCE(MIN(sort), 0) - 1 FROM todos WHERE deleted = 0", [], |r| r.get(0))
                    .db()?;
                Todo {
                    id: input.id.unwrap_or_else(new_id),
                    title: input.title,
                    notes: input.notes,
                    markdown_notes: input.markdown_notes.unwrap_or(false),
                    done: input.done,
                    completed_at: input.done.then_some(updated_at),
                    due: input.due.filter(|d| !d.is_empty()),
                    priority: input.priority,
                    sort,
                    ref_system: input.ref_system,
                    ref_key: input.ref_key,
                    ref_title: input.ref_title,
                    source: None,
                    source_title: None,
                    source_due: None,
                    auto_done: false,
                    remind_at: input.remind_at,
                    repeat: input.repeat.filter(|r| !r.is_empty()),
                    next_id: None,
                    checklist: input.checklist,
                    attachments: input.attachments.unwrap_or_default(),
                    created_at: updated_at,
                    updated_at,
                    updated_by: self.device.clone(),
                    deleted: false,
                }
            }
        };
        self.finish(&conn, todo, was_done)
    }

    /// 对已有待办执行字段级局部修改，未传入的业务字段严格保持原值。
    pub fn patch_todo(&self, id: &str, patch: TodoPatch) -> Result<Todo> {
        let conn = self.conn.lock().unwrap();
        let old = load_todo(&conn, id)?
            .filter(|t| !t.deleted)
            .ok_or_else(|| Error::Other(format!("待办不存在：{id}")))?;
        let updated_at = Self::stamp(Some(old.updated_at));
        let was_done = old.done;
        let next_done = patch.done.unwrap_or(old.done);
        let todo = Todo {
            title: patch.title.unwrap_or(old.title),
            markdown_notes: match (&patch.markdown_notes, &patch.notes) {
                (Some(md), _) => *md,
                (None, Some(_)) => true,
                (None, None) => old.markdown_notes,
            },
            notes: patch.notes.unwrap_or(old.notes),
            done: next_done,
            completed_at: match (old.done, next_done) {
                (false, true) => Some(updated_at),
                (_, false) => None,
                _ => old.completed_at,
            },
            auto_done: old.auto_done && old.done == next_done,
            due: match patch.due {
                Some(d) => (!d.trim().is_empty()).then(|| d.trim().to_string()),
                None => old.due,
            },
            priority: patch.priority.unwrap_or(old.priority),
            ref_system: match patch.ref_system {
                Some(s) => (!s.trim().is_empty()).then(|| s.trim().to_string()),
                None => old.ref_system,
            },
            ref_key: match patch.ref_key {
                Some(k) => (!k.trim().is_empty()).then(|| k.trim().to_string()),
                None => old.ref_key,
            },
            ref_title: match patch.ref_title {
                Some(t) => (!t.trim().is_empty()).then(|| t.trim().to_string()),
                None => old.ref_title,
            },
            remind_at: match patch.remind_at {
                Some(r) => r,
                None => old.remind_at,
            },
            repeat: match patch.repeat {
                Some(r) => (!r.trim().is_empty()).then(|| r.trim().to_string()),
                None => old.repeat,
            },
            checklist: patch.checklist.unwrap_or(old.checklist),
            attachments: patch.attachments.unwrap_or(old.attachments),
            updated_at,
            updated_by: self.device.clone(),
            ..old
        };
        self.finish(&conn, todo, was_done)
    }

    /// 写入待办；重复待办从未完成变为完成时生成下一次并记录 `next_id`；
    /// 取消完成时若生成的下一条仍未完成则自动撤回并恢复重复规则（移植自 Swift 版 `d9f1b07`）。
    fn finish(&self, conn: &Connection, mut todo: Todo, was_done: bool) -> Result<Todo> {
        if todo.done && !was_done && !todo.deleted {
            if let Some(repeat) = todo.repeat.clone()
                && let Some(next_due) = next_occurrence(todo.due.as_deref(), &repeat, chrono::Local::now().date_naive())
            {
                let now = Self::stamp(Some(todo.updated_at));
                let shift = todo
                    .due
                    .as_deref()
                    .and_then(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
                    .map_or(0, |d| (next_due - d).num_days());
                let next_id = new_id();
                let following = Todo {
                    id: next_id.clone(),
                    done: false,
                    completed_at: None,
                    auto_done: false,
                    due: Some(next_due.format("%Y-%m-%d").to_string()),
                    remind_at: todo.remind_at.map(|at| at + shift * 86_400_000),
                    checklist: todo.checklist.iter().map(|c| ChecklistItem { done: false, ..c.clone() }).collect(),
                    source: None,
                    source_title: None,
                    source_due: None,
                    next_id: None,
                    created_at: now,
                    updated_at: now,
                    updated_by: self.device.clone(),
                    ..todo.clone()
                };
                write_todo(conn, &following, true)?;
                todo.next_id = Some(next_id);
                todo.repeat = None;
            }
        } else if !todo.done && was_done {
            if let Some(spawned_id) = todo.next_id.take()
                && let Some(spawned) = load_todo(conn, &spawned_id)?
                && !spawned.done
                && !spawned.deleted
            {
                todo.repeat = spawned.repeat.clone();
                let retracted = Todo {
                    deleted: true,
                    updated_at: Self::stamp(Some(spawned.updated_at)),
                    updated_by: self.device.clone(),
                    ..spawned
                };
                write_todo(conn, &retracted, true)?;
            }
        }
        write_todo(conn, &todo, true)?;
        Ok(todo)
    }

    pub fn set_todo_done(&self, id: &str, done: bool) -> Result<Todo> {
        let conn = self.conn.lock().unwrap();
        let old = load_todo(&conn, id)?.ok_or_else(|| Error::Other("待办不存在".into()))?;
        let updated_at = Self::stamp(Some(old.updated_at));
        let was_done = old.done;
        let todo = Todo {
            done,
            completed_at: done.then_some(updated_at),
            auto_done: false,
            updated_at,
            updated_by: self.device.clone(),
            ..old
        };
        self.finish(&conn, todo, was_done)
    }

    pub fn move_todo(&self, id: &str, sort: f64) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let old = load_todo(&conn, id)?.ok_or_else(|| Error::Other("待办不存在".into()))?;
        let todo = Todo {
            sort,
            updated_at: Self::stamp(Some(old.updated_at)),
            updated_by: self.device.clone(),
            ..old
        };
        write_todo(&conn, &todo, true)
    }

    pub fn delete_todo(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        if let Some(old) = load_todo(&conn, id)? {
            let todo = Todo {
                deleted: true,
                updated_at: Self::stamp(Some(old.updated_at)),
                updated_by: self.device.clone(),
                ..old
            };
            write_todo(&conn, &todo, true)?;
        }
        Ok(())
    }

    pub fn restore_todo(&self, id: &str) -> Result<Todo> {
        let conn = self.conn.lock().unwrap();
        let old = load_todo(&conn, id)?.ok_or_else(|| Error::Other("待办不存在".into()))?;
        let todo = Todo {
            deleted: false,
            updated_at: Self::stamp(Some(old.updated_at)),
            updated_by: self.device.clone(),
            ..old
        };
        write_todo(&conn, &todo, true)?;
        Ok(todo)
    }

    pub fn sync_jira_todos(&self, issues: &[AssignedIssue]) -> Result<JiraTodoSync> {
        let items = issues
            .iter()
            .map(|i| SourceTodo {
                id: jira_todo_id(&i.key),
                ref_system: "jira".into(),
                ref_key: i.key.clone(),
                ref_title: i.summary.clone(),
                title: i.summary.clone(),
                due: i.due.clone(),
            })
            .collect::<Vec<_>>();
        self.sync_source_todos("jira", &items)
    }

    pub fn sync_wiki_todos(&self, tasks: &[AssignedWikiTask]) -> Result<JiraTodoSync> {
        let items = tasks
            .iter()
            .map(|t| SourceTodo {
                id: wiki_todo_id(&t.page_id, &t.task_id),
                ref_system: "wiki".into(),
                ref_key: t.page_id.clone(),
                ref_title: t.page_title.clone(),
                title: if t.text.trim().is_empty() { t.page_title.clone() } else { t.text.clone() },
                due: t.due.clone(),
            })
            .collect::<Vec<_>>();
        self.sync_source_todos("wiki", &items)
    }

    fn sync_source_todos(&self, source: &str, items: &[SourceTodo]) -> Result<JiraTodoSync> {
        let conn = self.conn.lock().unwrap();
        let mut report = JiraTodoSync::default();
        let tx = conn.unchecked_transaction().db()?;
        for item in items {
            match load_todo(&tx, &item.id)? {
                None => {
                    let now = now_ms();
                    let sort: f64 = tx
                        .query_row("SELECT COALESCE(MIN(sort), 0) - 1 FROM todos WHERE deleted = 0", [], |r| r.get(0))
                        .db()?;
                    write_todo(
                        &tx,
                        &Todo {
                            id: item.id.clone(),
                            title: item.title.clone(),
                            notes: String::new(),
                            markdown_notes: false,
                            done: false,
                            completed_at: None,
                            due: item.due.clone(),
                            priority: 0,
                            sort,
                            ref_system: Some(item.ref_system.clone()),
                            ref_key: Some(item.ref_key.clone()),
                            ref_title: Some(item.ref_title.clone()),
                            source: Some(source.into()),
                            source_title: Some(item.title.clone()),
                            source_due: Some(item.due.clone().unwrap_or_default()),
                            auto_done: false,
                            remind_at: None,
                            repeat: None,
                            next_id: None,
                            checklist: Vec::new(),
                            attachments: Vec::new(),
                            created_at: now,
                            updated_at: now,
                            updated_by: self.device.clone(),
                            deleted: false,
                        },
                        true,
                    )?;
                    report.added += 1;
                }
                Some(old) if old.deleted => {}
                Some(old) => {
                    let reopen = old.done && old.auto_done;
                    // 仅当用户未手工改过标题 / 截止日期时才跟随上游来源更新（移植自 Swift 版）
                    let prev_src_title = old.source_title.as_deref().or(old.ref_title.as_deref());
                    let follow_title = prev_src_title == Some(old.title.as_str());
                    let title = if follow_title { item.title.clone() } else { old.title.clone() };

                    let prev_src_due = old.source_due.as_deref();
                    let old_due_str = old.due.as_deref().unwrap_or("");
                    let follow_due = prev_src_due.is_some_and(|sd| sd == old_due_str);
                    let due = if follow_due { item.due.clone() } else { old.due.clone() };

                    let new_src_due = Some(item.due.clone().unwrap_or_default());
                    let changed = reopen
                        || title != old.title
                        || due != old.due
                        || old.ref_title.as_deref() != Some(item.ref_title.as_str())
                        || old.source_title.as_deref() != Some(item.title.as_str())
                        || old.source_due != new_src_due;
                    if changed {
                        let todo = Todo {
                            title,
                            due,
                            ref_title: Some(item.ref_title.clone()),
                            source_title: Some(item.title.clone()),
                            source_due: new_src_due,
                            done: if reopen { false } else { old.done },
                            completed_at: if reopen { None } else { old.completed_at },
                            auto_done: if reopen { false } else { old.auto_done },
                            updated_at: Self::stamp(Some(old.updated_at)),
                            updated_by: self.device.clone(),
                            ..old
                        };
                        write_todo(&tx, &todo, true)?;
                        if reopen {
                            report.reopened += 1;
                        }
                    }
                }
            }
        }
        let current: HashSet<&str> = items.iter().map(|i| i.id.as_str()).collect();
        let open: Vec<Todo> = {
            let mut stmt = tx
                .prepare(&format!("SELECT {TODO_COLUMNS} FROM todos WHERE source = ?1 AND done = 0 AND deleted = 0"))
                .db()?;
            stmt.query_map(params![source], todo_from_row)
                .db()?
                .collect::<rusqlite::Result<Vec<_>>>()
                .db()?
        };
        for old in open.into_iter().filter(|t| !current.contains(t.id.as_str())) {
            let updated_at = Self::stamp(Some(old.updated_at));
            let todo = Todo {
                done: true,
                completed_at: Some(updated_at),
                auto_done: true,
                updated_at,
                updated_by: self.device.clone(),
                ..old
            };
            write_todo(&tx, &todo, true)?;
            report.completed += 1;
        }
        tx.commit().db()?;
        Ok(report)
    }

    // ---------- 本地提醒（仅待办，无 Inbox） ----------

    pub fn take_due_alerts(&self, now: i64) -> Result<Vec<DueAlert>> {
        const STALE_MS: i64 = 12 * 3600 * 1000;
        let conn = self.conn.lock().unwrap();
        let mut candidates: Vec<(String, i64, DueAlert)> = Vec::new();
        {
            let mut stmt = conn
                .prepare("SELECT id, title, remind_at FROM todos WHERE remind_at IS NOT NULL AND remind_at <= ?1 AND done = 0 AND deleted = 0")
                .db()?;
            let rows = stmt
                .query_map(params![now], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)))
                .db()?;
            for row in rows {
                let (id, title, at) = row.db()?;
                candidates.push((format!("todo:{id}"), at, DueAlert { item_type: "todo".into(), id, title }));
            }
        }
        let mut alerts = Vec::new();
        for (key, at, alert) in candidates {
            let fired: Option<i64> = conn
                .query_row("SELECT at FROM fired_alerts WHERE id = ?1", params![key], |r| r.get(0))
                .optional()
                .db()?;
            if fired == Some(at) {
                continue;
            }
            conn.execute("INSERT OR REPLACE INTO fired_alerts (id, at) VALUES (?1, ?2)", params![key, at])
                .db()?;
            if now - at <= STALE_MS {
                alerts.push(alert);
            }
        }
        Ok(alerts)
    }

    // ---------- 文档（笔记、日记、知识库） ----------

    pub fn docs(&self, kind: &str) -> Result<Vec<DocSummary>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {DOC_COLUMNS} FROM docs WHERE kind = ?1 AND deleted = 0 ORDER BY pinned DESC, sort, updated_at DESC"
            ))
            .db()?;
        let docs = stmt.query_map(params![kind], doc_from_row).db()?.collect::<rusqlite::Result<Vec<_>>>().db()?;
        Ok(docs.iter().map(summary).collect())
    }

    pub fn deleted_docs(&self, kind: Option<&str>, since_ms: i64) -> Result<Vec<DocSummary>> {
        let conn = self.conn.lock().unwrap();
        let docs = if let Some(k) = kind {
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT {DOC_COLUMNS} FROM docs WHERE kind = ?1 AND deleted = 1 AND updated_at >= ?2 ORDER BY updated_at DESC"
                ))
                .db()?;
            stmt.query_map(params![k, since_ms], doc_from_row)
                .db()?
                .collect::<rusqlite::Result<Vec<_>>>()
                .db()?
        } else {
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT {DOC_COLUMNS} FROM docs WHERE deleted = 1 AND kind != ?1 AND updated_at >= ?2 ORDER BY updated_at DESC"
                ))
                .db()?;
            stmt.query_map(params![TEMPLATE_KIND, since_ms], doc_from_row)
                .db()?
                .collect::<rusqlite::Result<Vec<_>>>()
                .db()?
        };
        Ok(docs.iter().map(summary).collect())
    }

    pub fn full_docs(&self, kind: &str) -> Result<Vec<Doc>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(&format!("SELECT {DOC_COLUMNS} FROM docs WHERE kind = ?1 AND deleted = 0 ORDER BY sort, created_at"))
            .db()?;
        stmt.query_map(params![kind], doc_from_row).db()?.collect::<rusqlite::Result<Vec<_>>>().db()
    }

    pub fn doc(&self, id: &str) -> Result<Option<Doc>> {
        let conn = self.conn.lock().unwrap();
        load_doc(&conn, id)
    }

    pub fn daily(&self, day: &str) -> Result<Doc> {
        let conn = self.conn.lock().unwrap();
        let id = daily_id(day);
        Ok(match load_doc(&conn, &id)? {
            Some(doc) if !doc.deleted => doc,
            _ => Doc {
                id,
                kind: "daily".into(),
                title: day.to_string(),
                content: String::new(),
                parent_id: None,
                sort: 0.0,
                tags: Vec::new(),
                day: Some(day.to_string()),
                pinned: false,
                source_system: None,
                source_key: None,
                source_url: None,
                published_url: None,
                created_at: 0,
                updated_at: 0,
                updated_by: String::new(),
                base_at: 0,
                deleted: false,
            },
        })
    }

    pub fn daily_days(&self) -> Result<Vec<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT day FROM docs WHERE kind = 'daily' AND deleted = 0 AND content != '' ORDER BY day DESC")
            .db()?;
        stmt.query_map([], |r| r.get(0)).db()?.collect::<rusqlite::Result<Vec<_>>>().db()
    }

    pub fn save_doc(&self, input: DocInput) -> Result<Doc> {
        let conn = self.conn.lock().unwrap();
        let existing = match &input.id {
            Some(id) => load_doc(&conn, id)?,
            None => None,
        };
        let target_id = existing
            .as_ref()
            .map(|d| d.id.clone())
            .or_else(|| input.id.clone())
            .unwrap_or_else(new_id);
        ensure_acyclic_parent(&conn, &target_id, input.parent_id.as_deref())?;
        let updated_at = Self::stamp(existing.as_ref().map(|d| d.updated_at));
        let doc = match existing {
            Some(old) => {
                if old.deleted && old.kind != "daily" {
                    return Err(Error::Conflict("文档已在回收站中，请先恢复后再保存".into()));
                }
                Doc {
                    title: input.title,
                    content: input.content,
                    parent_id: input.parent_id,
                    tags: clean_tags(input.tags),
                    pinned: input.pinned,
                    source_system: input.source_system.or(old.source_system.clone()),
                    source_key: input.source_key.or(old.source_key.clone()),
                    source_url: input.source_url.or(old.source_url.clone()),
                    published_url: input.published_url.or(old.published_url.clone()),
                    deleted: false,
                    updated_at,
                    updated_by: self.device.clone(),
                    base_at: old.updated_at,
                    ..old
                }
            }
            None => {
                let kind = if input.kind.is_empty() { "note".to_string() } else { input.kind };
                let day = target_id.strip_prefix("daily-").map(str::to_string);
                let sort: f64 = conn
                    .query_row(
                        "SELECT COALESCE(MAX(sort), 0) + 1 FROM docs WHERE kind = ?1 AND parent_id IS ?2 AND deleted = 0",
                        params![kind, input.parent_id],
                        |r| r.get(0),
                    )
                    .db()?;
                Doc {
                    id: target_id,
                    kind,
                    title: input.title,
                    content: input.content,
                    parent_id: input.parent_id,
                    sort,
                    tags: clean_tags(input.tags),
                    day,
                    pinned: input.pinned,
                    source_system: input.source_system,
                    source_key: input.source_key,
                    source_url: input.source_url,
                    published_url: input.published_url,
                    created_at: updated_at,
                    updated_at,
                    updated_by: self.device.clone(),
                    base_at: 0,
                    deleted: false,
                }
            }
        };
        write_doc(&conn, &doc, true)?;
        Ok(doc)
    }

    /// 对已有文档执行字段级局部修改，未传入的业务字段严格保持原值，并拒绝修改已删除文档或制造父子环。
    pub fn patch_doc(&self, id: &str, patch: DocPatch) -> Result<Doc> {
        let conn = self.conn.lock().unwrap();
        let old = load_doc(&conn, id)?.ok_or_else(|| Error::Other(format!("文档不存在：{id}")))?;
        if old.deleted {
            return Err(Error::Conflict("文档已在回收站中，请先恢复后再编辑".into()));
        }
        let next_parent = match patch.parent_id {
            Some(p) => (!p.trim().is_empty()).then(|| p.trim().to_string()),
            None => old.parent_id.clone(),
        };
        ensure_acyclic_parent(&conn, id, next_parent.as_deref())?;
        let updated_at = Self::stamp(Some(old.updated_at));
        let doc = Doc {
            title: patch.title.unwrap_or(old.title),
            content: patch.content.unwrap_or(old.content),
            parent_id: next_parent,
            tags: patch.tags.map(clean_tags).unwrap_or(old.tags),
            pinned: patch.pinned.unwrap_or(old.pinned),
            updated_at,
            updated_by: self.device.clone(),
            base_at: old.updated_at,
            ..old
        };
        write_doc(&conn, &doc, true)?;
        Ok(doc)
    }

    pub fn set_published(&self, id: &str, url: &str) -> Result<Doc> {
        self.update_doc(id, |d| d.published_url = Some(url.to_string()))
    }

    pub fn set_source_url(&self, id: &str, url: &str) -> Result<Doc> {
        self.update_doc(id, |d| d.source_url = Some(url.to_string()))
    }

    fn update_doc(&self, id: &str, change: impl FnOnce(&mut Doc)) -> Result<Doc> {
        let conn = self.conn.lock().unwrap();
        let old = load_doc(&conn, id)?.ok_or_else(|| Error::Other("文档不存在".into()))?;
        let mut doc = Doc {
            updated_at: Self::stamp(Some(old.updated_at)),
            updated_by: self.device.clone(),
            base_at: old.updated_at,
            ..old
        };
        change(&mut doc);
        write_doc(&conn, &doc, true)?;
        Ok(doc)
    }

    pub fn move_doc(&self, id: &str, parent_id: Option<&str>, sort: f64) -> Result<Doc> {
        let conn = self.conn.lock().unwrap();
        ensure_acyclic_parent(&conn, id, parent_id)?;
        let old = load_doc(&conn, id)?.ok_or_else(|| Error::Other("文档不存在".into()))?;
        let doc = Doc {
            parent_id: parent_id.map(str::to_string),
            sort,
            updated_at: Self::stamp(Some(old.updated_at)),
            updated_by: self.device.clone(),
            base_at: old.updated_at,
            ..old
        };
        write_doc(&conn, &doc, true)?;
        Ok(doc)
    }

    pub fn delete_doc(&self, id: &str) -> Result<usize> {
        let conn = self.conn.lock().unwrap();
        let mut queue = vec![id.to_string()];
        let mut visited = HashSet::new();
        let mut count = 0;
        while let Some(current) = queue.pop() {
            if !visited.insert(current.clone()) {
                continue;
            }
            let mut stmt = conn.prepare("SELECT id FROM docs WHERE parent_id = ?1 AND deleted = 0").db()?;
            let children = stmt.query_map(params![current], |r| r.get::<_, String>(0)).db()?.collect::<rusqlite::Result<Vec<_>>>().db()?;
            queue.extend(children);
            if let Some(old) = load_doc(&conn, &current)?.filter(|d| !d.deleted) {
                let doc = Doc {
                    deleted: true,
                    updated_at: Self::stamp(Some(old.updated_at)),
                    updated_by: self.device.clone(),
                    base_at: old.updated_at,
                    ..old
                };
                write_doc(&conn, &doc, true)?;
                count += 1;
            }
        }
        Ok(count)
    }

    /// 恢复软删除的文档及其子节点；若原父节点已删除或形成环则挂回根层级（移植自 Swift 版）。
    pub fn restore_doc(&self, id: &str) -> Result<usize> {
        let conn = self.conn.lock().unwrap();
        let Some(root) = load_doc(&conn, id)? else {
            return Err(Error::Other("文档不存在".into()));
        };
        let parent_alive = match &root.parent_id {
            Some(pid) => {
                load_doc(&conn, pid)?.is_some_and(|p| !p.deleted)
                    && ensure_acyclic_parent(&conn, id, Some(pid)).is_ok()
            }
            None => true,
        };
        let mut queue = vec![(id.to_string(), !parent_alive)];
        let mut visited = HashSet::new();
        let mut count = 0;
        while let Some((current, detach_parent)) = queue.pop() {
            if !visited.insert(current.clone()) {
                continue;
            }
            let mut stmt = conn.prepare("SELECT id FROM docs WHERE parent_id = ?1 AND deleted = 1").db()?;
            let children = stmt.query_map(params![current], |r| r.get::<_, String>(0)).db()?.collect::<rusqlite::Result<Vec<_>>>().db()?;
            for child in children {
                queue.push((child, false));
            }
            if let Some(old) = load_doc(&conn, &current)?.filter(|d| d.deleted) {
                let doc = Doc {
                    parent_id: if detach_parent { None } else { old.parent_id },
                    deleted: false,
                    updated_at: Self::stamp(Some(old.updated_at)),
                    updated_by: self.device.clone(),
                    base_at: old.updated_at,
                    ..old
                };
                write_doc(&conn, &doc, true)?;
                count += 1;
            }
        }
        Ok(count)
    }

    pub fn tags(&self) -> Result<Vec<(String, usize)>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT tags FROM docs WHERE deleted = 0 AND tags != '[]'").db()?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0)).db()?.collect::<rusqlite::Result<Vec<_>>>().db()?;
        let mut counts: std::collections::BTreeMap<String, usize> = Default::default();
        for row in rows {
            for tag in serde_json::from_str::<Vec<String>>(&row).unwrap_or_default() {
                *counts.entry(tag).or_default() += 1;
            }
        }
        let mut list: Vec<_> = counts.into_iter().collect();
        list.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        Ok(list)
    }

    // ---------- 双向关联与搜索 ----------

    pub fn backlinks(&self, system: &str, key: &str) -> Result<Vec<Backlink>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "WITH related AS (
                     SELECT source_type AS peer_type, source_id AS peer_id, relation, created_at
                       FROM object_links
                      WHERE target_type = ?1 AND target_id = ?2
                     UNION ALL
                     SELECT target_type, target_id, relation, created_at
                       FROM object_links
                      WHERE source_type = ?1 AND source_id = ?2 AND target_type = 'task' AND relation = 'delegated_to'
                 )
                 SELECT l.peer_type, l.peer_id,
                        CASE
                            WHEN l.peer_type = 'doc' THEN COALESCE(d.kind, 'note')
                            WHEN l.peer_type = 'task' THEN 'task'
                            ELSE 'todo'
                        END,
                        COALESCE(d.title, t.title, tk.title, ''),
                        l.relation,
                        COALESCE(t.done, 0),
                        COALESCE(d.updated_at, t.updated_at, tk.updated_at, l.created_at)
                   FROM related l
                   LEFT JOIN docs d ON l.peer_type = 'doc' AND d.id = l.peer_id AND d.deleted = 0
                   LEFT JOIN todos t ON l.peer_type = 'todo' AND t.id = l.peer_id AND t.deleted = 0
                   LEFT JOIN tasks tk ON l.peer_type = 'task' AND tk.id = l.peer_id
                  WHERE d.id IS NOT NULL OR t.id IS NOT NULL OR tk.id IS NOT NULL
                  ORDER BY 7 DESC",
            )
            .db()?;
        stmt.query_map(params![system, key], |r| {
            Ok(Backlink {
                item_type: r.get(0)?,
                id: r.get(1)?,
                kind: r.get(2)?,
                title: r.get(3)?,
                relation: r.get(4)?,
                done: r.get::<_, i64>(5)? != 0,
                updated_at: r.get(6)?,
            })
        })
        .db()?
        .collect::<rusqlite::Result<Vec<_>>>()
        .db()
    }

    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchHit>> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.conn.lock().unwrap();
        let (sql, pattern) = if query.chars().count() >= 3 {
            (
                "SELECT item_type, item_id, title, body FROM search WHERE search MATCH ?1 ORDER BY rank LIMIT ?2",
                format!("\"{}\"", query.replace('"', "\"\"")),
            )
        } else {
            (
                "SELECT item_type, item_id, title, body FROM search WHERE title LIKE ?1 ESCAPE '\\' OR body LIKE ?1 ESCAPE '\\' LIMIT ?2",
                format!("%{}%", query.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")),
            )
        };
        let mut stmt = conn.prepare(sql).db()?;
        let rows = stmt
            .query_map(params![pattern, limit as i64], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?))
            })
            .db()?
            .collect::<rusqlite::Result<Vec<_>>>()
            .db()?;
        let mut hits = Vec::new();
        for (item_type, id, title, body) in rows {
            let (kind, done) = if item_type == "todo" {
                ("todo".to_string(), load_todo(&conn, &id)?.is_some_and(|t| t.done))
            } else {
                (load_doc(&conn, &id)?.map(|d| d.kind).unwrap_or_default(), false)
            };
            hits.push(SearchHit { item_type, id, kind, title, snippet: snippet(&body, query), done });
        }
        Ok(hits)
    }

    // ---------- 资源（图片与待办附件） ----------

    pub fn save_asset(&self, mime: &str, data: &[u8]) -> Result<AssetMeta> {
        let conn = self.conn.lock().unwrap();
        let meta = AssetMeta { id: new_id(), mime: mime.to_string(), created_at: now_ms() };
        conn.execute(
            "INSERT INTO assets (id, mime, data, created_at, dirty) VALUES (?1, ?2, ?3, ?4, 1)",
            params![meta.id, meta.mime, data, meta.created_at],
        )
        .db()?;
        Ok(meta)
    }

    pub fn asset(&self, id: &str) -> Result<Option<(String, Vec<u8>)>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT mime, data FROM assets WHERE id = ?1 AND data IS NOT NULL", params![id], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()
        .db()
    }
}

pub fn next_occurrence(due: Option<&str>, repeat: &str, today: chrono::NaiveDate) -> Option<chrono::NaiveDate> {
    use chrono::{Datelike, Duration, Months, Weekday};
    let step = |d: chrono::NaiveDate| -> Option<chrono::NaiveDate> {
        match repeat {
            "daily" => Some(d + Duration::days(1)),
            "weekdays" => {
                let mut n = d + Duration::days(1);
                while matches!(n.weekday(), Weekday::Sat | Weekday::Sun) {
                    n += Duration::days(1);
                }
                Some(n)
            }
            "weekly" => Some(d + Duration::days(7)),
            "monthly" => d.checked_add_months(Months::new(1)),
            _ => None,
        }
    };
    let mut date = due.and_then(|s| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()).unwrap_or(today);
    loop {
        date = step(date)?;
        if date > today {
            return Some(date);
        }
    }
}

pub(crate) fn todo_from_row(row: &Row<'_>) -> rusqlite::Result<Todo> {
    let checklist_json: String = row.get(19)?;
    let attachments_json: String = row.get(20)?;
    Ok(Todo {
        id: row.get(0)?,
        title: row.get(1)?,
        notes: row.get(2)?,
        markdown_notes: row.get::<_, i64>(3)? != 0,
        done: row.get::<_, i64>(4)? != 0,
        completed_at: row.get(5)?,
        due: row.get(6)?,
        priority: row.get(7)?,
        sort: row.get(8)?,
        ref_system: row.get(9)?,
        ref_key: row.get(10)?,
        ref_title: row.get(11)?,
        source: row.get(12)?,
        source_title: row.get(13)?,
        source_due: row.get(14)?,
        auto_done: row.get::<_, i64>(15)? != 0,
        remind_at: row.get(16)?,
        repeat: row.get(17)?,
        next_id: row.get(18)?,
        checklist: serde_json::from_str(&checklist_json).unwrap_or_default(),
        attachments: serde_json::from_str(&attachments_json).unwrap_or_default(),
        created_at: row.get(21)?,
        updated_at: row.get(22)?,
        updated_by: row.get(23)?,
        deleted: row.get::<_, i64>(24)? != 0,
    })
}

pub(crate) fn doc_from_row(row: &Row<'_>) -> rusqlite::Result<Doc> {
    let tags_json: String = row.get(6)?;
    Ok(Doc {
        id: row.get(0)?,
        kind: row.get(1)?,
        title: row.get(2)?,
        content: row.get(3)?,
        parent_id: row.get(4)?,
        sort: row.get(5)?,
        tags: serde_json::from_str(&tags_json).unwrap_or_default(),
        day: row.get(7)?,
        pinned: row.get::<_, i64>(8)? != 0,
        source_system: row.get(9)?,
        source_key: row.get(10)?,
        source_url: row.get(11)?,
        published_url: row.get(12)?,
        created_at: row.get(13)?,
        updated_at: row.get(14)?,
        updated_by: row.get(15)?,
        base_at: row.get(16)?,
        deleted: row.get::<_, i64>(17)? != 0,
    })
}

pub(crate) fn load_todo(conn: &Connection, id: &str) -> Result<Option<Todo>> {
    conn.query_row(&format!("SELECT {TODO_COLUMNS} FROM todos WHERE id = ?1"), params![id], todo_from_row)
        .optional()
        .db()
}

pub(crate) fn load_doc(conn: &Connection, id: &str) -> Result<Option<Doc>> {
    conn.query_row(&format!("SELECT {DOC_COLUMNS} FROM docs WHERE id = ?1"), params![id], doc_from_row)
        .optional()
        .db()
}

pub(crate) fn write_todo(conn: &Connection, todo: &Todo, dirty: bool) -> Result<()> {
    let checklist = serde_json::to_string(&todo.checklist)?;
    let attachments = serde_json::to_string(&todo.attachments)?;
    conn.execute(
        "INSERT OR REPLACE INTO todos (
            id, title, notes, markdown_notes, done, completed_at, due, priority, sort,
            ref_system, ref_key, ref_title, source, source_title, source_due, auto_done,
            remind_at, repeat, next_id, checklist, attachments,
            created_at, updated_at, updated_by, deleted, dirty
         ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26)",
        params![
            todo.id,
            todo.title,
            todo.notes,
            todo.markdown_notes as i64,
            todo.done as i64,
            todo.completed_at,
            todo.due,
            todo.priority,
            todo.sort,
            todo.ref_system,
            todo.ref_key,
            todo.ref_title,
            todo.source,
            todo.source_title,
            todo.source_due,
            todo.auto_done as i64,
            todo.remind_at,
            todo.repeat,
            todo.next_id,
            checklist,
            attachments,
            todo.created_at,
            todo.updated_at,
            todo.updated_by,
            todo.deleted as i64,
            dirty as i64
        ],
    )
    .db()?;

    let mut links = if todo.deleted { Vec::new() } else { extract_references(&format!("{}\n{}", todo.title, todo.notes)) };
    if !todo.deleted
        && let (Some(sys), Some(key)) = (&todo.ref_system, &todo.ref_key)
        && !links.iter().any(|(s, k)| s == sys && k == key)
    {
        links.push((sys.clone(), key.clone()));
    }
    let notes_plain = if todo.markdown_notes { plain_text(&todo.notes) } else { todo.notes.clone() };
    let mut body_parts = Vec::new();
    if !notes_plain.trim().is_empty() {
        body_parts.push(notes_plain);
    }
    for att in &todo.attachments {
        if !att.name.trim().is_empty() {
            body_parts.push(att.name.clone());
        }
    }
    reindex(conn, "todo", &todo.id, &todo.title, &body_parts.join("\n"), &links, todo.deleted)
}

pub(crate) fn write_doc(conn: &Connection, doc: &Doc, dirty: bool) -> Result<()> {
    let tags = serde_json::to_string(&doc.tags)?;
    conn.execute(
        "INSERT OR REPLACE INTO docs (
            id, kind, title, content, parent_id, sort, tags, day, pinned,
            source_system, source_key, source_url, published_url,
            created_at, updated_at, updated_by, base_at, deleted, dirty
         ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19)",
        params![
            doc.id,
            doc.kind,
            doc.title,
            doc.content,
            doc.parent_id,
            doc.sort,
            tags,
            doc.day,
            doc.pinned as i64,
            doc.source_system,
            doc.source_key,
            doc.source_url,
            doc.published_url,
            doc.created_at,
            doc.updated_at,
            doc.updated_by,
            doc.base_at,
            doc.deleted as i64,
            dirty as i64
        ],
    )
    .db()?;

    let skip_index = doc.deleted || doc.kind == TEMPLATE_KIND;
    let mut links = if skip_index { Vec::new() } else { extract_references(&format!("{}\n{}", doc.title, doc.content)) };
    if !skip_index
        && let (Some(sys), Some(key)) = (&doc.source_system, &doc.source_key)
        && !links.iter().any(|(s, k)| s == sys && k == key)
    {
        links.push((sys.clone(), key.clone()));
    }
    let body = format!("{}\n{}", doc.tags.join(" "), plain_text(&doc.content));
    reindex(conn, "doc", &doc.id, &doc.title, &body, &links, skip_index)
}

fn reindex(conn: &Connection, item_type: &str, item_id: &str, title: &str, body: &str, links: &[(String, String)], deleted: bool) -> Result<()> {
    conn.execute(
        "DELETE FROM object_links WHERE source_type = ?1 AND source_id = ?2 AND relation = ?3",
        params![item_type, item_id, LinkRelation::Reference.as_str()],
    )
    .db()?;
    conn.execute("DELETE FROM search WHERE item_type = ?1 AND item_id = ?2", params![item_type, item_id])
        .db()?;
    if deleted {
        return Ok(());
    }
    let now = now_ms();
    for (target_type, target_id) in links {
        conn.execute(
            "INSERT OR IGNORE INTO object_links (source_type, source_id, target_type, target_id, relation, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![item_type, item_id, target_type, target_id, LinkRelation::Reference.as_str(), now],
        )
        .db()?;
    }
    conn.execute(
        "INSERT INTO search (item_type, item_id, title, body) VALUES (?1, ?2, ?3, ?4)",
        params![item_type, item_id, title, body],
    )
    .db()?;
    Ok(())
}

fn summary(doc: &Doc) -> DocSummary {
    let text = plain_text(&doc.content);
    let excerpt = match text.char_indices().nth(120) {
        Some((idx, _)) => format!("{}…", &text[..idx]),
        None => text,
    };
    DocSummary {
        id: doc.id.clone(),
        kind: doc.kind.clone(),
        title: doc.title.clone(),
        excerpt,
        parent_id: doc.parent_id.clone(),
        sort: doc.sort,
        tags: doc.tags.clone(),
        day: doc.day.clone(),
        pinned: doc.pinned,
        source_system: doc.source_system.clone(),
        source_key: doc.source_key.clone(),
        published_url: doc.published_url.clone(),
        updated_at: doc.updated_at,
    }
}

fn clean_tags(tags: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for tag in tags {
        let t = tag.trim().to_string();
        if !t.is_empty() && !out.contains(&t) {
            out.push(t);
        }
    }
    out
}

fn ensure_acyclic_parent(conn: &Connection, doc_id: &str, parent_id: Option<&str>) -> Result<()> {
    let mut visited = HashSet::new();
    visited.insert(doc_id.to_string());
    let mut cursor = parent_id.filter(|p| !p.trim().is_empty()).map(str::to_string);
    while let Some(current) = cursor {
        if current == doc_id {
            return Err(Error::Conflict("不能移动到自身或其下级页面".into()));
        }
        if !visited.insert(current.clone()) {
            return Err(Error::Conflict("目标上级页面的祖先链存在循环引用".into()));
        }
        cursor = load_doc(conn, &current)?.and_then(|d| d.parent_id);
    }
    Ok(())
}

fn snippet(body: &str, query: &str) -> String {
    let lc = body.to_lowercase();
    let q = query.to_lowercase();
    let Some(byte_pos) = lc.find(&q) else {
        return body.chars().take(100).collect();
    };
    let char_pos = body[..byte_pos].chars().count();
    let start = char_pos.saturating_sub(25);
    let chars: Vec<char> = body.chars().collect();
    let end = (char_pos + query.chars().count() + 55).min(chars.len());
    let mut out: String = chars[start..end].iter().collect();
    if start > 0 {
        out.insert(0, '…');
    }
    if end < chars.len() {
        out.push('…');
    }
    out.replace('\n', " ")
}
