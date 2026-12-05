//! 智能工作本地持久化（M1 领域骨架）：`tasks`、`approvals`、`artifacts`、`agent_profiles`。
//!
//! 这些表仅保存在本机数据库，不参与普通同步文件夹的多设备同步（PRD §10.3）。

use rusqlite::{Connection, OptionalExtension, Row, params};
use seevon_core::{Error, Result};
use seevon_document::markdown::extract_references;
use seevon_domain::{
    AgentProfile, Approval, ApprovalStatus, Artifact, ArtifactKind, InteractionMode, LinkRelation,
    ObjectKind, ObjectLink, PermissionMode, ProviderType, Task, TaskSourceKind, TaskSpec,
    TaskStatus,
};
use serde::{Deserialize, Serialize};

use crate::{AuditLogEntry, AuditLogInput, Db, Workspace, new_id, now_ms};

/// 自主任务持久化记录别名（与 `seevon_domain::Task` 同构，供全局搜索等调用方统一引用）。
pub type TaskRecord = Task;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateTaskInput {
    pub title: Option<String>,
    pub spec: TaskSpec,
    /// `true` 时直接进入 `QUEUED`；否则创建为 `DRAFT`。
    #[serde(default)]
    pub submit: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveAgentProfileInput {
    pub id: Option<String>,
    pub name: String,
    pub provider_type: ProviderType,
    pub role_default: Option<String>,
    pub model: Option<String>,
    pub executable_path: Option<String>,
    #[serde(default)]
    pub default_interaction_mode: InteractionMode,
    #[serde(default)]
    pub default_permission_mode: PermissionMode,
    #[serde(default)]
    pub custom_args: Vec<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub clear_api_key: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl Default for SaveAgentProfileInput {
    fn default() -> Self {
        Self {
            id: None,
            name: String::new(),
            provider_type: ProviderType::CodexCli,
            role_default: None,
            model: None,
            executable_path: None,
            default_interaction_mode: InteractionMode::Build,
            default_permission_mode: PermissionMode::AutoEdit,
            custom_args: Vec::new(),
            api_key: None,
            clear_api_key: false,
            enabled: true,
        }
    }
}

fn default_true() -> bool {
    true
}

impl Workspace {
    pub fn list_tasks(&self) -> Result<Vec<Task>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT id, title, objective, status, revision, spec_json, plan_json, created_at, updated_at FROM tasks ORDER BY updated_at DESC")
            .db()?;
        stmt.query_map([], task_from_row).db()?.collect::<rusqlite::Result<Vec<_>>>().db()
    }

    pub fn tasks_needing_attention(&self) -> Result<Vec<Task>> {
        Ok(self.list_tasks()?.into_iter().filter(|t| t.status.needs_attention()).collect())
    }

    pub fn get_task(&self, id: &str) -> Result<Option<Task>> {
        let conn = self.conn.lock().unwrap();
        task_by_id(&conn, id)
    }

    /// 按标题和 `objective` 不区分大小写匹配未删除任务（按 `updated_at DESC` 排序并截断 `limit`）。
    pub fn search_tasks(&self, query: &str, limit: usize) -> Result<Vec<TaskRecord>> {
        let query = query.trim();
        if query.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let conn = self.conn.lock().unwrap();
        let q_lower = query.to_lowercase();
        if query.chars().all(|c| c.is_ascii() || (!c.is_uppercase() && !c.is_lowercase())) {
            let escaped = q_lower
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_");
            let pattern = format!("%{escaped}%");
            let mut stmt = conn
                .prepare(
                    "SELECT id, title, objective, status, revision, spec_json, plan_json, created_at, updated_at
                       FROM tasks
                      WHERE lower(title) LIKE ?1 ESCAPE '\\' OR lower(objective) LIKE ?1 ESCAPE '\\'
                      ORDER BY updated_at DESC
                      LIMIT ?2",
                )
                .db()?;
            stmt.query_map(params![pattern, limit as i64], task_from_row)
                .db()?
                .collect::<rusqlite::Result<Vec<_>>>()
                .db()
        } else {
            let mut stmt = conn
                .prepare(
                    "SELECT id, title, objective, status, revision, spec_json, plan_json, created_at, updated_at
                       FROM tasks
                      ORDER BY updated_at DESC",
                )
                .db()?;
            let mut out = Vec::new();
            for row in stmt.query_map([], task_from_row).db()? {
                let task = row.db()?;
                if task.title.to_lowercase().contains(&q_lower)
                    || task.objective.to_lowercase().contains(&q_lower)
                {
                    out.push(task);
                    if out.len() >= limit {
                        break;
                    }
                }
            }
            Ok(out)
        }
    }

    /// 创建自主任务并自动建立来源对象（`delegated_to`）与上下文引用（`context_for`）关联。
    pub fn create_task(&self, mut input: CreateTaskInput) -> Result<Task> {
        let title = normalize_task_text(input.title, &mut input.spec)?;
        let status = if input.submit { TaskStatus::Queued } else { TaskStatus::Draft };
        let now = now_ms();
        let task = Task {
            id: new_id(),
            title,
            objective: input.spec.objective.clone(),
            status,
            revision: 1,
            spec: input.spec,
            plan: None,
            created_at: now,
            updated_at: now,
        };
        let spec_json = serde_json::to_string(&task.spec)?;

        let conn = self.conn.lock().unwrap();
        let tx = conn.unchecked_transaction().db()?;
        tx.execute(
            "INSERT INTO tasks (id, title, objective, status, revision, spec_json, plan_json, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7, ?8)",
            params![
                task.id,
                task.title,
                task.objective,
                task.status.as_str(),
                task.revision,
                spec_json,
                task.created_at,
                task.updated_at
            ],
        )
        .db()?;

        if let Some(ref_id) = task.spec.source.ref_id.as_deref().filter(|s| !s.is_empty()) {
            let source_type = match task.spec.source.kind {
                TaskSourceKind::TodoDelegation => Some("todo"),
                TaskSourceKind::DocDelegation => Some("doc"),
                TaskSourceKind::Jira => Some("jira"),
                TaskSourceKind::Gitlab => Some("gitlab"),
                TaskSourceKind::Manual | TaskSourceKind::ApiWebhook => None,
            };
            if let Some(st) = source_type {
                tx.execute(
                    "INSERT OR IGNORE INTO object_links (source_type, source_id, target_type, target_id, relation, created_at)
                     VALUES (?1, ?2, 'task', ?3, ?4, ?5)",
                    params![st, ref_id, task.id, LinkRelation::DelegatedTo.as_str(), now],
                )
                .db()?;
            }
        }

        write_context_links(&tx, &task.id, &task.spec.context_refs, now)?;
        tx.commit().db()?;
        Ok(task)
    }

    /// 修改已有草稿。保持任务 ID 与原有委托来源，可在同一次保存中加入队列。
    pub fn update_task_draft(&self, id: &str, mut input: CreateTaskInput, expected_revision: u32) -> Result<Task> {
        let title = normalize_task_text(input.title, &mut input.spec)?;
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction().db()?;
        let mut task = task_for_update(&tx, id, Some(expected_revision))?;
        if task.status != TaskStatus::Draft {
            return Err(Error::Other("只有草稿可以编辑".into()));
        }
        input.spec.source = task.spec.source;
        task.title = title;
        task.objective = input.spec.objective.clone();
        task.spec = input.spec;
        if input.submit {
            task.status = TaskStatus::Queued;
        }
        task.revision += 1;
        task.updated_at = now_ms();
        let affected = tx
            .execute(
                "UPDATE tasks SET title = ?1, objective = ?2, spec_json = ?3, status = ?4, revision = ?5, updated_at = ?6 WHERE id = ?7 AND revision = ?8",
                params![
                    task.title,
                    task.objective,
                    serde_json::to_string(&task.spec)?,
                    task.status.as_str(),
                    task.revision,
                    task.updated_at,
                    task.id,
                    expected_revision
                ],
            )
            .db()?;
        if affected == 0 {
            return Err(Error::Conflict(format!(
                "任务 {} 的版本已变化（可能被另一进程修改），请刷新后重试",
                task.id
            )));
        }
        tx.execute(
            "DELETE FROM object_links WHERE target_type = 'task' AND target_id = ?1 AND relation = ?2",
            params![task.id, LinkRelation::ContextFor.as_str()],
        )
        .db()?;
        write_context_links(&tx, &task.id, &task.spec.context_refs, task.updated_at)?;
        tx.commit().db()?;
        Ok(task)
    }

    /// 按领域状态机规则推进任务状态并校验 `expected_revision` 乐观并发锁。
    pub fn transition_task_status(&self, id: &str, next: TaskStatus, expected_revision: Option<u32>) -> Result<Task> {
        self.change_task_status(id, expected_revision, |_| Ok(next))
    }

    /// 已开始执行的任务先进入取消中，等待执行器完成清理。
    pub fn cancel_task(&self, id: &str, expected_revision: u32) -> Result<Task> {
        self.change_task_status(id, Some(expected_revision), |status| {
            if status == TaskStatus::Cancelling {
                return Err(Error::Other("任务正在取消".into()));
            }
            [TaskStatus::Cancelled, TaskStatus::Cancelling]
                .into_iter()
                .find(|next| status.can_transition_to(*next))
                .ok_or_else(|| Error::Other(format!("{} 状态的任务无法取消", status.as_str())))
        })
    }

    fn change_task_status(
        &self,
        id: &str,
        expected_revision: Option<u32>,
        target: impl FnOnce(TaskStatus) -> Result<TaskStatus>,
    ) -> Result<Task> {
        let conn = self.conn.lock().unwrap();
        let mut task = task_for_update(&conn, id, expected_revision)?;
        let next = target(task.status)?;
        if !task.status.can_transition_to(next) {
            return Err(Error::Other(format!(
                "不允许从 {} 直接流转到 {}",
                task.status.as_str(),
                next.as_str()
            )));
        }
        let prev_revision = task.revision;
        task.status = next;
        task.revision += 1;
        task.updated_at = now_ms();
        let affected = conn
            .execute(
                "UPDATE tasks SET status = ?1, revision = ?2, updated_at = ?3 WHERE id = ?4 AND revision = ?5",
                params![task.status.as_str(), task.revision, task.updated_at, task.id, prev_revision],
            )
            .db()?;
        if affected == 0 {
            return Err(Error::Conflict(format!(
                "任务 {} 的版本已变化（可能被另一进程并发修改），请刷新后重试",
                task.id
            )));
        }
        Ok(task)
    }

    pub fn delete_task(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let tx = conn.unchecked_transaction().db()?;
        tx.execute("DELETE FROM object_links WHERE (source_type = 'task' AND source_id = ?1) OR (target_type = 'task' AND target_id = ?1)", params![id]).db()?;
        tx.execute("DELETE FROM tasks WHERE id = ?1", params![id]).db()?;
        tx.commit().db()?;
        Ok(())
    }

    pub fn list_approvals(&self, task_id: Option<&str>) -> Result<Vec<Approval>> {
        let conn = self.conn.lock().unwrap();
        if let Some(tid) = task_id {
            let mut stmt = conn
                .prepare("SELECT id, task_id, subject_type, subject_version, requested_action, status, decision_note, created_at, decided_at FROM approvals WHERE task_id = ?1 ORDER BY created_at DESC")
                .db()?;
            stmt.query_map(params![tid], approval_from_row).db()?.collect::<rusqlite::Result<Vec<_>>>().db()
        } else {
            let mut stmt = conn
                .prepare("SELECT id, task_id, subject_type, subject_version, requested_action, status, decision_note, created_at, decided_at FROM approvals ORDER BY created_at DESC")
                .db()?;
            stmt.query_map([], approval_from_row).db()?.collect::<rusqlite::Result<Vec<_>>>().db()
        }
    }

    pub fn list_artifacts(&self, task_id: Option<&str>) -> Result<Vec<Artifact>> {
        let conn = self.conn.lock().unwrap();
        if let Some(tid) = task_id {
            let mut stmt = conn
                .prepare("SELECT id, task_id, kind, title, summary, storage_ref, external_url, verified, created_at FROM artifacts WHERE task_id = ?1 ORDER BY created_at DESC")
                .db()?;
            stmt.query_map(params![tid], artifact_from_row).db()?.collect::<rusqlite::Result<Vec<_>>>().db()
        } else {
            let mut stmt = conn
                .prepare("SELECT id, task_id, kind, title, summary, storage_ref, external_url, verified, created_at FROM artifacts ORDER BY created_at DESC")
                .db()?;
            stmt.query_map([], artifact_from_row).db()?.collect::<rusqlite::Result<Vec<_>>>().db()
        }
    }

    pub fn list_agent_profiles(&self) -> Result<Vec<AgentProfile>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT id, name, provider_type, role_default, config_json, enabled, updated_at FROM agent_profiles ORDER BY updated_at DESC")
            .db()?;
        stmt.query_map([], profile_from_row).db()?.collect::<rusqlite::Result<Vec<_>>>().db()
    }

    pub fn save_agent_profile(&self, input: SaveAgentProfileInput) -> Result<AgentProfile> {
        let name = input.name.trim().to_string();
        if name.is_empty() {
            return Err(Error::Other("Agent Profile 名称不能为空".into()));
        }
        let now = now_ms();
        let profile = AgentProfile {
            id: input.id.filter(|s| !s.is_empty()).unwrap_or_else(new_id),
            name,
            provider_type: input.provider_type,
            role_default: input.role_default.filter(|s| !s.is_empty()),
            model: input.model.filter(|s| !s.is_empty()),
            executable_path: input.executable_path.filter(|s| !s.is_empty()),
            default_interaction_mode: input.default_interaction_mode,
            default_permission_mode: input.default_permission_mode,
            custom_args: input.custom_args,
            has_api_key: false,
            enabled: input.enabled,
            updated_at: now,
        };
        let provider_str = serde_json::to_string(&profile.provider_type)?.trim_matches('"').to_string();
        let config_json = serde_json::to_string(&serde_json::json!({
            "model": profile.model,
            "executablePath": profile.executable_path,
            "defaultInteractionMode": profile.default_interaction_mode,
            "defaultPermissionMode": profile.default_permission_mode,
            "customArgs": profile.custom_args,
        }))?;

        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO agent_profiles (id, name, provider_type, role_default, config_json, enabled, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                profile.id,
                profile.name,
                provider_str,
                profile.role_default,
                config_json,
                profile.enabled as i64,
                profile.updated_at
            ],
        )
        .db()?;
        Ok(profile)
    }

    pub fn delete_agent_profile(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM agent_profiles WHERE id = ?1", params![id]).db()?;
        Ok(())
    }

    /// 查询与任意业务对象关联的双向链接记录。
    pub fn object_links_for(&self, object_type: &str, object_id: &str) -> Result<Vec<ObjectLink>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT source_type, source_id, target_type, target_id, relation, created_at
                   FROM object_links
                  WHERE (source_type = ?1 AND source_id = ?2) OR (target_type = ?1 AND target_id = ?2)
                  ORDER BY created_at DESC",
            )
            .db()?;
        stmt.query_map(params![object_type, object_id], |r| {
            Ok(ObjectLink {
                source_type: r.get(0)?,
                source_id: r.get(1)?,
                target_type: r.get(2)?,
                target_id: r.get(3)?,
                relation: r.get(4)?,
                created_at: r.get(5)?,
            })
        })
        .db()?
        .collect::<rusqlite::Result<Vec<_>>>()
        .db()
    }

    pub fn record_audit_log(&self, input: AuditLogInput) -> Result<AuditLogEntry> {
        let entry = AuditLogEntry {
            id: new_id(),
            at: now_ms(),
            channel: input.channel,
            actor: input.actor,
            action: input.action,
            resource: input.resource,
            risk_level: input.risk_level,
            allowed: input.allowed,
            detail: input.detail,
            error: input.error,
        };
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO cli_mcp_audit_logs (id, at, channel, actor, action, resource, risk_level, allowed, detail, error)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                entry.id,
                entry.at,
                entry.channel,
                entry.actor,
                entry.action,
                entry.resource,
                entry.risk_level,
                entry.allowed as i64,
                entry.detail,
                entry.error,
            ],
        )
        .db()?;
        // 仅保留最近 2000 条本地审计记录，防止无限增长
        let _ = conn.execute(
            "DELETE FROM cli_mcp_audit_logs WHERE id NOT IN (SELECT id FROM cli_mcp_audit_logs ORDER BY at DESC, rowid DESC LIMIT 2000)",
            [],
        );
        Ok(entry)
    }

    pub fn list_audit_logs(&self, limit: usize) -> Result<Vec<AuditLogEntry>> {
        let limit = limit.clamp(1, 500) as i64;
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT id, at, channel, actor, action, resource, risk_level, allowed, detail, error
                   FROM cli_mcp_audit_logs
                  ORDER BY at DESC, rowid DESC
                  LIMIT ?1",
            )
            .db()?;
        stmt.query_map(params![limit], |r| {
            Ok(AuditLogEntry {
                id: r.get(0)?,
                at: r.get(1)?,
                channel: r.get(2)?,
                actor: r.get(3)?,
                action: r.get(4)?,
                resource: r.get(5)?,
                risk_level: r.get(6)?,
                allowed: r.get::<_, i64>(7)? != 0,
                detail: r.get(8)?,
                error: r.get(9)?,
            })
        })
        .db()?
        .collect::<rusqlite::Result<Vec<_>>>()
        .db()
    }
}

fn task_by_id(conn: &Connection, id: &str) -> Result<Option<Task>> {
    conn.query_row(
        "SELECT id, title, objective, status, revision, spec_json, plan_json, created_at, updated_at FROM tasks WHERE id = ?1",
        params![id],
        task_from_row,
    )
    .optional()
    .db()
}

fn write_context_links(conn: &Connection, task_id: &str, context_refs: &[String], at: i64) -> Result<()> {
    for raw in context_refs {
        let Some((source_type, source_id)) = parse_context_ref(raw) else {
            continue;
        };
        conn.execute(
            "INSERT OR IGNORE INTO object_links (source_type, source_id, target_type, target_id, relation, created_at)
             VALUES (?1, ?2, 'task', ?3, ?4, ?5)",
            params![source_type, source_id, task_id, LinkRelation::ContextFor.as_str(), at],
        )
        .db()?;
    }
    Ok(())
}

/// 解析 `TaskSpec.context_refs` 条目为规范化的 `(source_type, source_id)`：
/// 支持 `ws://<kind>/<id>`、`<kind>:<id>`、`<kind>/<id>`、JSON `{"kind":...,"id":...}` 以及 Markdown 引用抽取（Jira 键 / Wiki URL / GitLab MR）。
fn parse_context_ref(raw: &str) -> Option<(String, String)> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(rest) = s.strip_prefix("ws://") {
        let (kind_raw, id_raw) = rest.split_once('/')?;
        let id = id_raw.trim();
        let kind = ObjectKind::parse(kind_raw)?;
        if id.is_empty() || (kind == ObjectKind::Doc && id.starts_with("daily-")) {
            return None;
        }
        return Some((kind.as_str().to_string(), id.to_string()));
    }
    if s.starts_with('{')
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(s)
    {
        let kind_str = val
            .get("kind")
            .or_else(|| val.get("type"))
            .and_then(|v| v.as_str())?;
        let id_str = val.get("id").and_then(|v| v.as_str())?.trim();
        let kind = ObjectKind::parse(kind_str)?;
        if id_str.is_empty() || (kind == ObjectKind::Doc && id_str.starts_with("daily-")) {
            return None;
        }
        return Some((kind.as_str().to_string(), id_str.to_string()));
    }
    if !s.starts_with("http://") && !s.starts_with("https://") {
        if let Some((kind_raw, id_raw)) = s.split_once(':')
            && let Some(kind) = ObjectKind::parse(kind_raw)
        {
            let id = id_raw.trim();
            if !id.is_empty() && !(kind == ObjectKind::Doc && id.starts_with("daily-")) {
                return Some((kind.as_str().to_string(), id.to_string()));
            }
        }
        if let Some((kind_raw, id_raw)) = s.split_once('/')
            && !id_raw.contains('!')
            && let Some(kind) = ObjectKind::parse(kind_raw)
        {
            let id = id_raw.trim();
            if !id.is_empty() && !(kind == ObjectKind::Doc && id.starts_with("daily-")) {
                return Some((kind.as_str().to_string(), id.to_string()));
            }
        }
    }
    extract_references(s).into_iter().next()
}

fn task_for_update(conn: &Connection, id: &str, expected_revision: Option<u32>) -> Result<Task> {
    let task = task_by_id(conn, id)?.ok_or_else(|| Error::Other("自主任务不存在".into()))?;
    if let Some(rev) = expected_revision
        && rev != task.revision
    {
        return Err(Error::Conflict(format!("任务版本已变更为 v{}，请刷新后重试", task.revision)));
    }
    Ok(task)
}

fn normalize_task_text(title: Option<String>, spec: &mut TaskSpec) -> Result<String> {
    spec.objective = spec.objective.trim().to_string();
    if spec.objective.is_empty() {
        return Err(Error::Other("任务目标不能为空".into()));
    }
    Ok(title
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| derive_title(&spec.objective)))
}

fn derive_title(objective: &str) -> String {
    let first = objective.lines().next().unwrap_or(objective).trim();
    match first.char_indices().nth(48) {
        Some((idx, _)) => format!("{}…", &first[..idx]),
        None => first.to_string(),
    }
}

fn task_from_row(row: &Row<'_>) -> rusqlite::Result<Task> {
    let status_str: String = row.get(3)?;
    let status: TaskStatus = serde_json::from_str(&format!("\"{status_str}\"")).unwrap_or(TaskStatus::Draft);
    let spec_json: String = row.get(5)?;
    let spec: TaskSpec = serde_json::from_str(&spec_json).unwrap_or_else(|_| TaskSpec {
        objective: row.get(2).unwrap_or_default(),
        ..Default::default()
    });
    let plan_json: Option<String> = row.get(6)?;
    let plan = plan_json.and_then(|s| serde_json::from_str(&s).ok());
    Ok(Task {
        id: row.get(0)?,
        title: row.get(1)?,
        objective: row.get(2)?,
        status,
        revision: row.get::<_, i64>(4)? as u32,
        spec,
        plan,
        created_at: row.get(7)?,
        updated_at: row.get(8)?,
    })
}

fn approval_from_row(row: &Row<'_>) -> rusqlite::Result<Approval> {
    let status_str: String = row.get(5)?;
    let status: ApprovalStatus = serde_json::from_str(&format!("\"{status_str}\"")).unwrap_or(ApprovalStatus::Pending);
    Ok(Approval {
        id: row.get(0)?,
        task_id: row.get(1)?,
        subject_type: row.get(2)?,
        subject_id: None,
        subject_version: row.get::<_, i64>(3)? as u32,
        requested_action: row.get(4)?,
        status,
        actor: None,
        decision_note: row.get(6)?,
        payload_json: None,
        expires_at: None,
        created_at: row.get(7)?,
        decided_at: row.get(8)?,
    })
}

fn artifact_from_row(row: &Row<'_>) -> rusqlite::Result<Artifact> {
    let kind_str: String = row.get(2)?;
    let kind: ArtifactKind = serde_json::from_str(&format!("\"{kind_str}\"")).unwrap_or(ArtifactKind::Summary);
    Ok(Artifact {
        id: row.get(0)?,
        task_id: row.get(1)?,
        kind,
        title: row.get(3)?,
        summary: row.get(4)?,
        storage_ref: row.get(5)?,
        external_url: row.get(6)?,
        candidate_hash: None,
        idempotency_key: None,
        receipt_json: None,
        verified: row.get::<_, i64>(7)? != 0,
        created_at: row.get(8)?,
    })
}

fn profile_from_row(row: &Row<'_>) -> rusqlite::Result<AgentProfile> {
    let provider_str: String = row.get(2)?;
    let provider_type: ProviderType = serde_json::from_str(&format!("\"{provider_str}\"")).unwrap_or(ProviderType::Custom);
    let cfg_str: String = row.get(4)?;
    let cfg: serde_json::Value = serde_json::from_str(&cfg_str).unwrap_or_default();
    let default_interaction_mode = cfg
        .get("defaultInteractionMode")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    let default_permission_mode = cfg
        .get("defaultPermissionMode")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    let custom_args: Vec<String> = cfg
        .get("customArgs")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    Ok(AgentProfile {
        id: row.get(0)?,
        name: row.get(1)?,
        provider_type,
        role_default: row.get(3)?,
        model: cfg.get("model").and_then(|v| v.as_str()).map(str::to_string),
        executable_path: cfg.get("executablePath").and_then(|v| v.as_str()).map(str::to_string),
        default_interaction_mode,
        default_permission_mode,
        custom_args,
        has_api_key: false,
        enabled: row.get::<_, i64>(5)? != 0,
        updated_at: row.get(6)?,
    })
}
