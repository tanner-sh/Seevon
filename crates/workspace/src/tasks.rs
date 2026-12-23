//! 智能工作本地事件溯源与同步投影持久化（PRD D-13 / §6.3 / §14.1）：
//! - 唯一写路径：`Decider::decide -> SQLite task_events(seq) -> Synchronous Projector`（同一 WAL 事务提交）；
//! - 包含 `tasks`、`task_events`、`task_checkpoints`、`queued_followups`、`workflow_runs`、`node_attempts`、
//!   `approvals`、`validation_results`、`artifacts`、`agent_profiles`、`workspace_leases`、`worktree_hook_approvals`；
//! - 所有智能工作运行态与凭据严禁纳入 `Seevon/v1/` 文件夹同步（PRD §10.3）。

use rusqlite::{Connection, OptionalExtension, Row, params};
use seevon_core::{Error, Result};
use seevon_document::markdown::extract_references;
use seevon_domain::{
    AgentProfile, Approval, ApprovalStatus, Artifact, ArtifactKind, CheckoutMode, DeciderError,
    EVENT_SCHEMA_VERSION, InteractionMode, LineAnnotation, LinkRelation, NodeAttempt, ObjectKind,
    ObjectLink, PermissionMode, ProviderType, QueuedFollowup, QueuedFollowupStatus, Task,
    TaskAggregate, TaskCheckpoint, TaskCommand, TaskDomainEvent, TaskEventEnvelope, TaskSourceKind,
    TaskSpec, TaskStatus, ValidationResult, WorkflowRun, WorkspaceLease, apply_task_event,
    decide_task_command,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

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
    #[serde(default)]
    pub reasoning_effort: Option<String>,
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
            reasoning_effort: None,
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

const APPROVAL_COLS: &str = "id, task_id, subject_type, subject_id, subject_version, requested_action, status, actor, decision_note, payload_json, expires_at, created_at, decided_at";
const ARTIFACT_COLS: &str = "id, task_id, kind, title, summary, storage_ref, external_url, candidate_hash, idempotency_key, receipt_json, verified, created_at";

impl Workspace {
    // ==================== 单事务事件溯源写入口 ====================

    /// 在单个 SQLite 事务内执行 `Decider -> task_events(seq) -> Synchronous Projector`，
    /// 返回更新后的 `Task` 读模型与本次持久化提交的有序事件信封列表。
    pub fn execute_task_command(
        &self,
        task_id: &str,
        run_id: Option<&str>,
        cmd: TaskCommand,
    ) -> Result<(Task, Vec<TaskEventEnvelope>)> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction().db()?;
        let result = Self::execute_task_command_in(&tx, task_id, run_id, cmd)?;
        tx.commit().db()?;
        Ok(result)
    }

    fn execute_task_command_in(
        tx: &Connection,
        task_id: &str,
        run_id: Option<&str>,
        cmd: TaskCommand,
    ) -> Result<(Task, Vec<TaskEventEnvelope>)> {
        let mut agg = load_aggregate_conn(tx, task_id)?;
        let now = now_ms();

        let domain_events = decide_task_command(&agg, &cmd, now).map_err(map_decider_error)?;
        let mut envelopes = Vec::with_capacity(domain_events.len());

        for ev in domain_events {
            apply_task_event(&mut agg, &ev, now);
            project_event(tx, task_id, &agg, &ev, now)?;

            let event_id = new_id();
            let event_type = ev.event_type().to_string();
            let payload_json = serde_json::to_string(&ev)?;
            tx.execute(
                "INSERT INTO task_events (event_id, task_id, run_id, aggregate_kind, event_type, payload_json, created_at)
                 VALUES (?1, ?2, ?3, 'task', ?4, ?5, ?6)",
                params![event_id, task_id, run_id, event_type, payload_json, now],
            )
            .db()?;
            let seq = tx.last_insert_rowid() as u64;
            envelopes.push(ev.into_envelope(
                seq,
                event_id,
                task_id.to_string(),
                run_id.map(str::to_string),
                now,
            ));
        }

        let updated_task = agg
            .task
            .ok_or_else(|| Error::Other("事件投影后任务状态为空".into()))?;
        Ok((updated_task, envelopes))
    }

    /// A group becomes visible only when every member and its private references are ready.
    pub fn create_task_batch(
        &self,
        inputs: Vec<CreateTaskInput>,
        references: &std::collections::BTreeMap<String, String>,
    ) -> Result<(Vec<Task>, Vec<TaskEventEnvelope>)> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction().db()?;
        let mut tasks = Vec::with_capacity(inputs.len());
        let mut events = Vec::new();
        for input in inputs {
            let id = new_id();
            let (task, batch) = Self::execute_task_command_in(
                &tx,
                &id,
                None,
                TaskCommand::CreateTask {
                    id: id.clone(),
                    title: input.title.unwrap_or_default(),
                    spec: input.spec,
                    submit: input.submit,
                },
            )?;
            for (name, body) in references {
                tx.execute(
                    "INSERT INTO task_reference_files (task_id, name, body) VALUES (?1, ?2, ?3)",
                    params![id, name, body],
                )
                .db()?;
            }
            tasks.push(task);
            events.extend(batch);
        }
        tx.commit().db()?;
        Ok((tasks, events))
    }

    pub fn task_reference_files(&self, id: &str) -> Result<Vec<(String, String)>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT name, body FROM task_reference_files WHERE task_id = ?1 ORDER BY name")
            .db()?;
        stmt.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))
            .db()?
            .collect::<rusqlite::Result<Vec<_>>>()
            .db()
    }

    pub fn load_task_aggregate(&self, task_id: &str) -> Result<Option<TaskAggregate>> {
        let conn = self.conn.lock().unwrap();
        let agg = load_aggregate_conn(&conn, task_id)?;
        Ok(agg.task.is_some().then_some(agg))
    }

    // ==================== 任务查询与标准生命周期封装 ====================

    pub fn list_tasks(&self) -> Result<Vec<Task>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT id, title, objective, status, revision, spec_json, plan_json, created_at, updated_at FROM tasks ORDER BY updated_at DESC")
            .db()?;
        stmt.query_map([], task_from_row)
            .db()?
            .collect::<rusqlite::Result<Vec<_>>>()
            .db()
    }

    pub fn tasks_needing_attention(&self) -> Result<Vec<Task>> {
        Ok(self
            .list_tasks()?
            .into_iter()
            .filter(|t| t.status.needs_attention())
            .collect())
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
        if query
            .chars()
            .all(|c| c.is_ascii() || (!c.is_uppercase() && !c.is_lowercase()))
        {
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
    pub fn create_task(&self, input: CreateTaskInput) -> Result<Task> {
        let (task, _) = self.create_task_with_events(input)?;
        Ok(task)
    }

    pub fn create_task_with_events(
        &self,
        input: CreateTaskInput,
    ) -> Result<(Task, Vec<TaskEventEnvelope>)> {
        let id = new_id();
        self.execute_task_command(
            &id,
            None,
            TaskCommand::CreateTask {
                id: id.clone(),
                title: input.title.unwrap_or_default(),
                spec: input.spec,
                submit: input.submit,
            },
        )
    }

    /// 修改已有草稿。保持任务 ID 与原有委托来源，可在同一次保存中加入队列。
    pub fn update_task_draft(
        &self,
        id: &str,
        input: CreateTaskInput,
        expected_revision: u32,
    ) -> Result<Task> {
        let (task, _) = self.execute_task_command(
            id,
            None,
            TaskCommand::UpdateDraft {
                expected_revision,
                title: input.title.unwrap_or_default(),
                spec: input.spec,
                submit: input.submit,
            },
        )?;
        Ok(task)
    }

    /// 按领域状态机规则推进任务状态并校验 `expected_revision` 乐观并发锁。
    pub fn transition_task_status(
        &self,
        id: &str,
        next: TaskStatus,
        expected_revision: Option<u32>,
    ) -> Result<Task> {
        let (task, _) = self.execute_task_command(
            id,
            None,
            TaskCommand::TransitionStatus {
                expected_revision,
                next_status: next,
                reason: None,
            },
        )?;
        Ok(task)
    }

    /// 已开始执行的任务先进入取消中，等待执行器完成清理。
    pub fn cancel_task(&self, id: &str, expected_revision: u32) -> Result<Task> {
        let (task, _) = self.execute_task_command(
            id,
            None,
            TaskCommand::CancelTask {
                expected_revision: Some(expected_revision),
            },
        )?;
        Ok(task)
    }

    pub fn delete_task(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let tx = conn.unchecked_transaction().db()?;
        tx.execute(
            "DELETE FROM object_links WHERE (source_type = 'task' AND source_id = ?1) OR (target_type = 'task' AND target_id = ?1)
             OR (source_type = 'artifact' AND source_id IN (SELECT id FROM artifacts WHERE task_id = ?1))
             OR (target_type = 'artifact' AND target_id IN (SELECT id FROM artifacts WHERE task_id = ?1))",
            params![id],
        )
        .db()?;
        tx.execute(
            "DELETE FROM workspace_leases WHERE task_id = ?1",
            params![id],
        )
        .db()?;
        tx.execute("DELETE FROM tasks WHERE id = ?1", params![id])
            .db()?;
        tx.commit().db()?;
        Ok(())
    }

    // ==================== 事件流、检查点、追问队列与验收查询 ====================

    /// 按游标 `after_seq` 升序拉取任务事件信封（支持按单个 `task_id` 过滤或全局订阅）。
    pub fn list_task_events(
        &self,
        task_id: Option<&str>,
        after_seq: u64,
        limit: usize,
    ) -> Result<Vec<TaskEventEnvelope>> {
        let limit = limit.clamp(1, 2000) as i64;
        let conn = self.conn.lock().unwrap();
        if let Some(tid) = task_id {
            let mut stmt = conn
                .prepare(
                    "SELECT seq, event_id, task_id, run_id, aggregate_kind, event_type, payload_json, created_at
                       FROM task_events
                      WHERE task_id = ?1 AND seq > ?2
                      ORDER BY seq ASC
                      LIMIT ?3",
                )
                .db()?;
            stmt.query_map(
                params![tid, after_seq as i64, limit],
                event_envelope_from_row,
            )
            .db()?
            .collect::<rusqlite::Result<Vec<_>>>()
            .db()
        } else {
            let mut stmt = conn
                .prepare(
                    "SELECT seq, event_id, task_id, run_id, aggregate_kind, event_type, payload_json, created_at
                       FROM task_events
                      WHERE seq > ?1
                      ORDER BY seq ASC
                      LIMIT ?2",
                )
                .db()?;
            stmt.query_map(params![after_seq as i64, limit], event_envelope_from_row)
                .db()?
                .collect::<rusqlite::Result<Vec<_>>>()
                .db()
        }
    }

    pub fn latest_task_event_seq(&self) -> Result<u64> {
        let conn = self.conn.lock().unwrap();
        let seq: Option<i64> = conn
            .query_row("SELECT MAX(seq) FROM task_events", [], |r| r.get(0))
            .db()?;
        Ok(seq.unwrap_or(0).max(0) as u64)
    }

    pub fn list_task_checkpoints(&self, task_id: &str) -> Result<Vec<TaskCheckpoint>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT task_id, turn_seq, git_ref, commit_hash, tree_hash, summary, files_changed, created_at
                   FROM task_checkpoints
                  WHERE task_id = ?1
                  ORDER BY turn_seq ASC",
            )
            .db()?;
        stmt.query_map(params![task_id], checkpoint_from_row)
            .db()?
            .collect::<rusqlite::Result<Vec<_>>>()
            .db()
    }

    pub fn list_queued_followups(&self, task_id: &str) -> Result<Vec<QueuedFollowup>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT id, task_id, seq, message, annotations_json, status, created_at, updated_at
                   FROM queued_followups
                  WHERE task_id = ?1
                  ORDER BY seq ASC",
            )
            .db()?;
        stmt.query_map(params![task_id], followup_from_row)
            .db()?
            .collect::<rusqlite::Result<Vec<_>>>()
            .db()
    }

    pub fn latest_validation_result(&self, task_id: &str) -> Result<Option<ValidationResult>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT contract_version, candidate_hash, evidence_hash, checks_json, created_at
               FROM validation_results
              WHERE task_id = ?1
              ORDER BY created_at DESC, rowid DESC
              LIMIT 1",
            params![task_id],
            validation_from_row,
        )
        .optional()
        .db()
    }

    pub fn list_validation_results(
        &self,
        task_id: &str,
        limit: usize,
    ) -> Result<Vec<ValidationResult>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT contract_version, candidate_hash, evidence_hash, checks_json, created_at
                   FROM validation_results
                  WHERE task_id = ?1
                  ORDER BY created_at DESC, rowid DESC
                  LIMIT ?2",
            )
            .db()?;
        stmt.query_map(
            params![task_id, limit.clamp(1, 100) as i64],
            validation_from_row,
        )
        .db()?
        .collect::<rusqlite::Result<Vec<_>>>()
        .db()
    }

    // ==================== 运行实例、子节点尝试、工作区租约与配方哈希审批 ====================

    pub fn save_workflow_run(&self, run: &WorkflowRun) -> Result<()> {
        let mode_str = serde_json::to_string(&run.checkout_mode)?
            .trim_matches('"')
            .to_string();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO workflow_runs (
                id, task_id, attempt, runtime, status, checkout_mode, worktree_path, branch_name,
                base_commit, external_session_id, active_profile_id, active_turn_id, active_turn_seq,
                candidate_hash, lease_id, fencing_token, error, started_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)
             ON CONFLICT(id) DO UPDATE SET
                attempt = excluded.attempt,
                runtime = excluded.runtime,
                status = excluded.status,
                checkout_mode = excluded.checkout_mode,
                worktree_path = excluded.worktree_path,
                branch_name = excluded.branch_name,
                base_commit = excluded.base_commit,
                external_session_id = excluded.external_session_id,
                active_profile_id = excluded.active_profile_id,
                active_turn_id = excluded.active_turn_id,
                active_turn_seq = excluded.active_turn_seq,
                candidate_hash = excluded.candidate_hash,
                lease_id = excluded.lease_id,
                fencing_token = excluded.fencing_token,
                error = excluded.error,
                updated_at = excluded.updated_at",
            params![
                run.id,
                run.task_id,
                run.attempt,
                run.runtime,
                run.status,
                mode_str,
                run.worktree_path,
                run.branch_name,
                run.base_commit,
                run.external_session_id,
                run.active_profile_id,
                run.active_turn_id,
                run.active_turn_seq,
                run.candidate_hash,
                run.lease_id,
                run.fencing_token as i64,
                run.error,
                run.started_at,
                run.updated_at,
            ],
        )
        .db()?;
        Ok(())
    }

    pub fn get_latest_workflow_run(&self, task_id: &str) -> Result<Option<WorkflowRun>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT id, task_id, attempt, runtime, status, checkout_mode, worktree_path, branch_name,
                    base_commit, external_session_id, active_profile_id, active_turn_id, active_turn_seq,
                    candidate_hash, lease_id, fencing_token, error, started_at, updated_at
               FROM workflow_runs
              WHERE task_id = ?1
              ORDER BY attempt DESC, updated_at DESC
              LIMIT 1",
            params![task_id],
            workflow_run_from_row,
        )
        .optional()
        .db()
    }

    pub fn list_unfinished_workflow_runs(&self) -> Result<Vec<WorkflowRun>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT id, task_id, attempt, runtime, status, checkout_mode, worktree_path, branch_name,
                        base_commit, external_session_id, active_profile_id, active_turn_id, active_turn_seq,
                        candidate_hash, lease_id, fencing_token, error, started_at, updated_at
                   FROM workflow_runs
                  WHERE status IN ('queued', 'running', 'paused', 'verifying')",
            )
            .db()?;
        stmt.query_map([], workflow_run_from_row)
            .db()?
            .collect::<rusqlite::Result<Vec<_>>>()
            .db()
    }

    pub fn save_node_attempt(&self, attempt: &NodeAttempt) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        project_attempt(&conn, attempt)
    }

    pub fn list_node_attempts(&self, task_id: &str) -> Result<Vec<NodeAttempt>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT id, run_id, task_id, node_id, role, attempt, status, profile_id, worktree_path,
                        branch_name, external_session_id, output_hash, summary, error, started_at, finished_at
                   FROM node_attempts
                  WHERE task_id = ?1
                  ORDER BY started_at ASC",
            )
            .db()?;
        stmt.query_map(params![task_id], node_attempt_from_row)
            .db()?
            .collect::<rusqlite::Result<Vec<_>>>()
            .db()
    }

    /// 进程退出后文件锁自动释放，数据库中的旧租约仍需等待过期。
    pub fn remaining_task_lease_ms(&self, workspace_key: &str, task_id: &str) -> Result<u64> {
        let conn = self.conn.lock().unwrap();
        let expiry: Option<i64> = conn
            .query_row(
                "SELECT expires_at FROM workspace_leases WHERE workspace_key=?1 AND task_id=?2",
                params![workspace_key, task_id],
                |r| r.get(0),
            )
            .optional()
            .db()?;
        Ok(expiry.unwrap_or_default().saturating_sub(now_ms()).max(0) as u64)
    }

    /// 任何尚未过期的租约都拒绝重复申请。续租只能使用原持有者的 fencing_token。
    pub fn acquire_workspace_lease(
        &self,
        workspace_key: &str,
        task_id: &str,
        run_id: &str,
        checkout_mode: CheckoutMode,
        pid: u32,
        ttl_ms: i64,
    ) -> Result<WorkspaceLease> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .db()?;
        let now = now_ms();
        let existing: Option<WorkspaceLease> = tx
            .query_row(
                "SELECT workspace_key, task_id, run_id, checkout_mode, fencing_token, pid, acquired_at, heartbeat_at, expires_at
                   FROM workspace_leases
                  WHERE workspace_key = ?1",
                params![workspace_key],
                lease_from_row,
            )
            .optional()
            .db()?;

        if let Some(ref cur) = existing
            && cur.expires_at > now
        {
            return Err(Error::Conflict(format!(
                "工作区 `{workspace_key}` 当前正被任务 {} 的运行 {} 独占持有，请选择隔离 Worktree 模式或等待其结束",
                cur.task_id, cur.run_id
            )));
        }

        let prev_fencing: i64 = tx
            .query_row(
                "SELECT COALESCE(value, '0') FROM meta WHERE key = 'max_fencing_token'",
                [],
                |r| {
                    let s: String = r.get(0)?;
                    Ok(s.parse::<i64>().unwrap_or(0))
                },
            )
            .optional()
            .db()?
            .unwrap_or(0);
        let next_fencing = (prev_fencing + 1) as u64;
        tx.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('max_fencing_token', ?1)",
            params![next_fencing.to_string()],
        )
        .db()?;

        let lease = WorkspaceLease {
            workspace_key: workspace_key.to_string(),
            task_id: task_id.to_string(),
            run_id: run_id.to_string(),
            checkout_mode,
            fencing_token: next_fencing,
            pid,
            acquired_at: now,
            heartbeat_at: now,
            expires_at: now + ttl_ms.max(5_000),
        };
        let mode_str = serde_json::to_string(&checkout_mode)?
            .trim_matches('"')
            .to_string();
        tx.execute(
            "INSERT OR REPLACE INTO workspace_leases (
                workspace_key, task_id, run_id, checkout_mode, fencing_token, pid, acquired_at, heartbeat_at, expires_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                lease.workspace_key,
                lease.task_id,
                lease.run_id,
                mode_str,
                lease.fencing_token as i64,
                lease.pid,
                lease.acquired_at,
                lease.heartbeat_at,
                lease.expires_at,
            ],
        )
        .db()?;
        tx.commit().db()?;
        Ok(lease)
    }

    /// 续租并校验 `fencing_token` 是否仍为最新持有者。
    pub fn heartbeat_workspace_lease(
        &self,
        workspace_key: &str,
        fencing_token: u64,
        ttl_ms: i64,
    ) -> Result<bool> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .db()?;
        let now = now_ms();
        let affected = tx
            .execute(
                "UPDATE workspace_leases
                    SET heartbeat_at = ?1, expires_at = ?2
                  WHERE workspace_key = ?3 AND fencing_token = ?4 AND expires_at > ?1",
                params![
                    now,
                    now + ttl_ms.max(5_000),
                    workspace_key,
                    fencing_token as i64
                ],
            )
            .db()?;
        tx.commit().db()?;
        Ok(affected > 0)
    }

    pub fn release_workspace_lease(&self, workspace_key: &str, fencing_token: u64) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM workspace_leases WHERE workspace_key = ?1 AND fencing_token = ?2",
            params![workspace_key, fencing_token as i64],
        )
        .db()?;
        Ok(())
    }

    pub fn approve_worktree_hook(
        &self,
        repo_path: &str,
        config_sha256: &str,
        approved_by: &str,
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO worktree_hook_approvals (repo_path, config_sha256, approved_by, approved_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![repo_path, config_sha256, approved_by, now_ms()],
        )
        .db()?;
        Ok(())
    }

    pub fn is_worktree_hook_approved(&self, repo_path: &str, config_sha256: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let found: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM worktree_hook_approvals WHERE repo_path = ?1 AND config_sha256 = ?2",
                params![repo_path, config_sha256],
                |r| r.get(0),
            )
            .optional()
            .db()?;
        Ok(found.is_some())
    }

    // ==================== 审批、交付物、Profile、关联与审计 ====================

    pub fn list_approvals(&self, task_id: Option<&str>) -> Result<Vec<Approval>> {
        let conn = self.conn.lock().unwrap();
        if let Some(tid) = task_id {
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT {APPROVAL_COLS} FROM approvals WHERE task_id = ?1 ORDER BY created_at DESC"
                ))
                .db()?;
            stmt.query_map(params![tid], approval_from_row)
                .db()?
                .collect::<rusqlite::Result<Vec<_>>>()
                .db()
        } else {
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT {APPROVAL_COLS} FROM approvals ORDER BY created_at DESC"
                ))
                .db()?;
            stmt.query_map([], approval_from_row)
                .db()?
                .collect::<rusqlite::Result<Vec<_>>>()
                .db()
        }
    }

    pub fn list_artifacts(&self, task_id: Option<&str>) -> Result<Vec<Artifact>> {
        let conn = self.conn.lock().unwrap();
        if let Some(tid) = task_id {
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT {ARTIFACT_COLS} FROM artifacts WHERE task_id = ?1 ORDER BY created_at DESC"
                ))
                .db()?;
            stmt.query_map(params![tid], artifact_from_row)
                .db()?
                .collect::<rusqlite::Result<Vec<_>>>()
                .db()
        } else {
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT {ARTIFACT_COLS} FROM artifacts ORDER BY created_at DESC"
                ))
                .db()?;
            stmt.query_map([], artifact_from_row)
                .db()?
                .collect::<rusqlite::Result<Vec<_>>>()
                .db()
        }
    }

    pub fn get_artifact(&self, id: &str) -> Result<Option<Artifact>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            &format!("SELECT {ARTIFACT_COLS} FROM artifacts WHERE id = ?1"),
            params![id],
            artifact_from_row,
        )
        .optional()
        .db()
    }

    pub fn find_artifact_by_idempotency_key(
        &self,
        task_id: &str,
        idempotency_key: &str,
    ) -> Result<Option<Artifact>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            &format!("SELECT {ARTIFACT_COLS} FROM artifacts WHERE task_id = ?1 AND idempotency_key = ?2 LIMIT 1"),
            params![task_id, idempotency_key],
            artifact_from_row,
        )
        .optional()
        .db()
    }

    pub fn list_agent_profiles(&self) -> Result<Vec<AgentProfile>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT id, name, provider_type, role_default, config_json, enabled, updated_at FROM agent_profiles ORDER BY updated_at DESC")
            .db()?;
        stmt.query_map([], profile_from_row)
            .db()?
            .collect::<rusqlite::Result<Vec<_>>>()
            .db()
    }

    pub fn get_agent_profile(&self, id: &str) -> Result<Option<AgentProfile>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT id, name, provider_type, role_default, config_json, enabled, updated_at FROM agent_profiles WHERE id = ?1",
            params![id],
            profile_from_row,
        )
        .optional()
        .db()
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
            model: input.model.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
            reasoning_effort: input
                .reasoning_effort
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            executable_path: input.executable_path.filter(|s| !s.is_empty()),
            default_interaction_mode: input.default_interaction_mode,
            default_permission_mode: input.default_permission_mode,
            custom_args: input.custom_args,
            has_api_key: false,
            enabled: input.enabled,
            updated_at: now,
        };
        let provider_str = serde_json::to_string(&profile.provider_type)?
            .trim_matches('"')
            .to_string();
        let config_json = serde_json::to_string(&serde_json::json!({
            "model": profile.model,
            "reasoningEffort": profile.reasoning_effort,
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
        conn.execute("DELETE FROM agent_profiles WHERE id = ?1", params![id])
            .db()?;
        Ok(())
    }

    pub fn add_object_link(&self, link: &ObjectLink) -> Result<()> {
        Self::insert_link(&self.conn.lock().unwrap(), link)
    }

    /// 文档与来源关系在同一事务内写入，避免保存失败后留下无来源的副本。
    pub fn save_task_doc(&self, task_id: &str, input: crate::DocInput) -> Result<crate::Doc> {
        self.save_doc_with(input, |conn, doc| {
            if task_by_id(conn, task_id)?.is_none() {
                return Err(Error::Other("自主任务不存在".into()));
            }
            Self::insert_link(
                conn,
                &ObjectLink {
                    source_type: ObjectKind::Task.as_str().into(),
                    source_id: task_id.into(),
                    target_type: ObjectKind::Doc.as_str().into(),
                    target_id: doc.id.clone(),
                    relation: LinkRelation::ProducedBy.as_str().into(),
                    created_at: now_ms(),
                },
            )
        })
    }

    fn insert_link(conn: &Connection, link: &ObjectLink) -> Result<()> {
        conn.execute(
            "INSERT OR IGNORE INTO object_links (source_type, source_id, target_type, target_id, relation, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                link.source_type,
                link.source_id,
                link.target_type,
                link.target_id,
                link.relation,
                link.created_at
            ],
        )
        .db()?;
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

// ==================== 内部聚合重放与同步投影实现 ====================

fn map_decider_error(err: DeciderError) -> Error {
    match err {
        DeciderError::RevisionConflict { actual, .. } => {
            Error::Conflict(format!("任务版本已变更为 v{actual}，请刷新后重试"))
        }
        DeciderError::UnverifiedCandidate(msg) => Error::PolicyDenied(msg),
        other => Error::Other(other.to_string()),
    }
}

fn load_aggregate_conn(conn: &Connection, task_id: &str) -> Result<TaskAggregate> {
    let mut agg = TaskAggregate::default();

    let mut stmt = conn
        .prepare(
            "SELECT payload_json, created_at FROM task_events WHERE task_id = ?1 ORDER BY seq ASC",
        )
        .db()?;
    let rows = stmt
        .query_map(params![task_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })
        .db()?
        .collect::<rusqlite::Result<Vec<_>>>()
        .db()?;

    for (payload_json, ts) in &rows {
        if let Ok(ev) = serde_json::from_str::<TaskDomainEvent>(payload_json) {
            apply_task_event(&mut agg, &ev, *ts);
        }
    }

    // 兼容从 v2 平滑升级但尚未写入 `task.created` 事件的存量任务记录
    if agg.task.is_none()
        && let Some(legacy_task) = task_by_id(conn, task_id)?
    {
        agg.task = Some(legacy_task);
        let mut ap_stmt = conn
            .prepare(&format!(
                "SELECT {APPROVAL_COLS} FROM approvals WHERE task_id = ?1 ORDER BY created_at DESC"
            ))
            .db()?;
        agg.approvals = ap_stmt
            .query_map(params![task_id], approval_from_row)
            .db()?
            .collect::<rusqlite::Result<Vec<_>>>()
            .db()?;

        let mut art_stmt = conn
            .prepare(&format!(
                "SELECT {ARTIFACT_COLS} FROM artifacts WHERE task_id = ?1 ORDER BY created_at DESC"
            ))
            .db()?;
        agg.artifacts = art_stmt
            .query_map(params![task_id], artifact_from_row)
            .db()?
            .collect::<rusqlite::Result<Vec<_>>>()
            .db()?;

        agg.latest_validation = conn
            .query_row(
                "SELECT contract_version, candidate_hash, evidence_hash, checks_json, created_at
                   FROM validation_results
                  WHERE task_id = ?1
                  ORDER BY created_at DESC, rowid DESC
                  LIMIT 1",
                params![task_id],
                validation_from_row,
            )
            .optional()
            .db()?;

        // 若该 v2 任务后续已有增量事件，按时间序再次应用以保持最新修订号一致
        for (payload_json, ts) in &rows {
            if let Ok(ev) = serde_json::from_str::<TaskDomainEvent>(payload_json) {
                apply_task_event(&mut agg, &ev, *ts);
            }
        }
    }

    Ok(agg)
}

fn project_attempt(conn: &Connection, attempt: &NodeAttempt) -> Result<()> {
    conn.execute(
            "INSERT OR REPLACE INTO node_attempts (
                id, run_id, task_id, node_id, role, attempt, status, profile_id, worktree_path,
                branch_name, external_session_id, output_hash, summary, error, started_at, finished_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            params![
                attempt.id,
                attempt.run_id,
                attempt.task_id,
                attempt.node_id,
                attempt.role,
                attempt.attempt,
                attempt.status,
                attempt.profile_id,
                attempt.worktree_path,
                attempt.branch_name,
                attempt.external_session_id,
                attempt.output_hash,
                attempt.summary,
                attempt.error,
                attempt.started_at,
                attempt.finished_at,
            ],
        )
        .db()?;
    Ok(())
}

fn project_event(
    conn: &Connection,
    task_id: &str,
    agg: &TaskAggregate,
    event: &TaskDomainEvent,
    now: i64,
) -> Result<()> {
    match event {
        TaskDomainEvent::Workflow { change } => {
            if let seevon_domain::WorkflowChange::Attempt { record } = change {
                project_attempt(conn, record)?;
            }
            if matches!(change, seevon_domain::WorkflowChange::PlanRequest { .. })
                && let Some(t) = &agg.task
            {
                conn.execute(
                    "UPDATE tasks SET spec_json=?1,plan_json=NULL WHERE id=?2",
                    params![serde_json::to_string(&t.spec)?, task_id],
                )
                .db()?;
            }
        }
        TaskDomainEvent::TaskCreated { task } => {
            let spec_json = serde_json::to_string(&task.spec)?;
            let plan_json = task.plan.as_ref().map(serde_json::to_string).transpose()?;
            conn.execute(
                "INSERT INTO tasks (id, title, objective, status, revision, spec_json, plan_json, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    task.id,
                    task.title,
                    task.objective,
                    task.status.as_str(),
                    task.revision,
                    spec_json,
                    plan_json,
                    task.created_at,
                    task.updated_at,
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
                    conn.execute(
                        "INSERT OR IGNORE INTO object_links (source_type, source_id, target_type, target_id, relation, created_at)
                         VALUES (?1, ?2, 'task', ?3, ?4, ?5)",
                        params![st, ref_id, task.id, LinkRelation::DelegatedTo.as_str(), now],
                    )
                    .db()?;
                }
            }
            write_context_links(conn, &task.id, &task.spec.context_refs, now)?;
        }

        TaskDomainEvent::TaskDraftUpdated {
            title,
            spec,
            status,
            revision,
        } => {
            conn.execute(
                "UPDATE tasks SET title = ?1, objective = ?2, spec_json = ?3, status = ?4, revision = ?5, updated_at = ?6 WHERE id = ?7",
                params![
                    title,
                    spec.objective,
                    serde_json::to_string(spec)?,
                    status.as_str(),
                    revision,
                    now,
                    task_id
                ],
            )
            .db()?;
            conn.execute(
                "DELETE FROM object_links WHERE target_type = 'task' AND target_id = ?1 AND relation = ?2",
                params![task_id, LinkRelation::ContextFor.as_str()],
            )
            .db()?;
            write_context_links(conn, task_id, &spec.context_refs, now)?;
        }

        TaskDomainEvent::TaskStateChanged { to, revision, .. } => {
            conn.execute(
                "UPDATE tasks SET status = ?1, revision = ?2, updated_at = ?3 WHERE id = ?4",
                params![to.as_str(), revision, now, task_id],
            )
            .db()?;
        }

        TaskDomainEvent::ContextCaptured { revision, .. }
        | TaskDomainEvent::PlanProposed { revision, .. }
        | TaskDomainEvent::InputRequested { revision, .. }
        | TaskDomainEvent::InputProvided { revision, .. }
        | TaskDomainEvent::CheckpointReverted { revision, .. }
        | TaskDomainEvent::AgentFailed { revision, .. } => {
            conn.execute(
                "UPDATE tasks SET revision = ?1, updated_at = ?2 WHERE id = ?3",
                params![revision, now, task_id],
            )
            .db()?;
        }

        TaskDomainEvent::PlanCreated { plan, revision } => {
            conn.execute(
                "UPDATE tasks SET plan_json = ?1, revision = ?2, updated_at = ?3 WHERE id = ?4",
                params![serde_json::to_string(plan)?, revision, now, task_id],
            )
            .db()?;
        }

        TaskDomainEvent::ModesChanged { revision, .. }
        | TaskDomainEvent::ProfileSwitched { revision, .. } => {
            if let Some(ref task) = agg.task {
                conn.execute(
                    "UPDATE tasks SET spec_json = ?1, revision = ?2, updated_at = ?3 WHERE id = ?4",
                    params![serde_json::to_string(&task.spec)?, revision, now, task_id],
                )
                .db()?;
            }
        }

        TaskDomainEvent::ApprovalRequested { approval, revision } => {
            let status_str = serde_json::to_string(&approval.status)?
                .trim_matches('"')
                .to_string();
            conn.execute(
                "INSERT OR REPLACE INTO approvals (
                    id, task_id, subject_type, subject_id, subject_version, requested_action,
                    status, actor, decision_note, payload_json, expires_at, created_at, decided_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![
                    approval.id,
                    approval.task_id,
                    approval.subject_type,
                    approval.subject_id,
                    approval.subject_version,
                    approval.requested_action,
                    status_str,
                    approval.actor,
                    approval.decision_note,
                    approval.payload_json,
                    approval.expires_at,
                    approval.created_at,
                    approval.decided_at,
                ],
            )
            .db()?;
            conn.execute(
                "UPDATE tasks SET revision = ?1, updated_at = ?2 WHERE id = ?3",
                params![revision, now, task_id],
            )
            .db()?;
        }

        TaskDomainEvent::ApprovalDecided {
            approval_id,
            status,
            actor,
            note,
            decided_at,
            revision,
        } => {
            let status_str = serde_json::to_string(status)?.trim_matches('"').to_string();
            conn.execute(
                "UPDATE approvals SET status = ?1, actor = ?2, decision_note = ?3, decided_at = ?4 WHERE id = ?5",
                params![status_str, actor, note, decided_at, approval_id],
            )
            .db()?;
            conn.execute(
                "UPDATE tasks SET revision = ?1, updated_at = ?2 WHERE id = ?3",
                params![revision, now, task_id],
            )
            .db()?;
        }

        TaskDomainEvent::TurnQueued { followup } => {
            let status_str = serde_json::to_string(&followup.status)?
                .trim_matches('"')
                .to_string();
            conn.execute(
                "INSERT INTO queued_followups (id, task_id, seq, message, annotations_json, status, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    followup.id,
                    followup.task_id,
                    followup.seq,
                    followup.message,
                    serde_json::to_string(&followup.line_annotations)?,
                    status_str,
                    followup.created_at,
                    followup.updated_at,
                ],
            )
            .db()?;
        }

        TaskDomainEvent::TurnQueueUpdated {
            followup_id,
            message,
            line_annotations,
            status,
        } => {
            let status_str = serde_json::to_string(status)?.trim_matches('"').to_string();
            conn.execute(
                "UPDATE queued_followups SET message = ?1, annotations_json = ?2, status = ?3, updated_at = ?4 WHERE id = ?5",
                params![
                    message,
                    serde_json::to_string(line_annotations)?,
                    status_str,
                    now,
                    followup_id
                ],
            )
            .db()?;
        }

        TaskDomainEvent::CheckpointCaptured { checkpoint } => {
            conn.execute(
                "INSERT OR REPLACE INTO task_checkpoints (
                    task_id, turn_seq, git_ref, commit_hash, tree_hash, summary, files_changed, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    checkpoint.task_id,
                    checkpoint.turn_seq,
                    checkpoint.git_ref,
                    checkpoint.commit_hash,
                    checkpoint.tree_hash,
                    checkpoint.summary,
                    checkpoint.files_changed,
                    checkpoint.created_at,
                ],
            )
            .db()?;
        }

        TaskDomainEvent::ValidationCompleted { result, revision } => {
            conn.execute(
                "INSERT INTO validation_results (
                    id, task_id, contract_version, candidate_hash, evidence_hash, passed, checks_json, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    new_id(),
                    task_id,
                    result.contract_version,
                    result.candidate_hash,
                    result.evidence_hash,
                    result.is_passed() as i64,
                    serde_json::to_string(&result.checks)?,
                    if result.validated_at > 0 { result.validated_at } else { now },
                ],
            )
            .db()?;
            conn.execute(
                "UPDATE tasks SET revision = ?1, updated_at = ?2 WHERE id = ?3",
                params![revision, now, task_id],
            )
            .db()?;
        }

        TaskDomainEvent::DeliveryConfirmed {
            artifacts,
            revision,
            ..
        } => {
            for art in artifacts {
                let kind_str = serde_json::to_string(&art.kind)?
                    .trim_matches('"')
                    .to_string();
                conn.execute(
                    "INSERT OR REPLACE INTO artifacts (
                        id, task_id, kind, title, summary, storage_ref, external_url,
                        candidate_hash, idempotency_key, receipt_json, verified, created_at
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                    params![
                        art.id,
                        art.task_id,
                        kind_str,
                        art.title,
                        art.summary,
                        art.storage_ref,
                        art.external_url,
                        art.candidate_hash,
                        art.idempotency_key,
                        art.receipt_json,
                        art.verified as i64,
                        art.created_at,
                    ],
                )
                .db()?;
                conn.execute(
                    "INSERT OR IGNORE INTO object_links (source_type, source_id, target_type, target_id, relation, created_at)
                     VALUES ('artifact', ?1, 'task', ?2, ?3, ?4)",
                    params![art.id, task_id, LinkRelation::ProducedBy.as_str(), now],
                )
                .db()?;
            }
            conn.execute(
                "UPDATE tasks SET revision = ?1, updated_at = ?2 WHERE id = ?3",
                params![revision, now, task_id],
            )
            .db()?;
        }

        TaskDomainEvent::TurnStarted { .. }
        | TaskDomainEvent::TurnSteered { .. }
        | TaskDomainEvent::TurnInterrupted { .. }
        | TaskDomainEvent::TurnCompleted { .. }
        | TaskDomainEvent::AgentMessageDelta { .. }
        | TaskDomainEvent::AgentToolCompleted { .. }
        | TaskDomainEvent::AgentUsageUpdated { .. } => {}
    }
    Ok(())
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

fn write_context_links(
    conn: &Connection,
    task_id: &str,
    context_refs: &[String],
    at: i64,
) -> Result<()> {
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
pub fn parse_context_ref(raw: &str) -> Option<(String, String)> {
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

fn task_from_row(row: &Row<'_>) -> rusqlite::Result<Task> {
    let status_str: String = row.get(3)?;
    let status = TaskStatus::parse(&status_str).unwrap_or(TaskStatus::Draft);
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
    let status_str: String = row.get(6)?;
    let status: ApprovalStatus =
        serde_json::from_str(&format!("\"{status_str}\"")).unwrap_or(ApprovalStatus::Pending);
    Ok(Approval {
        id: row.get(0)?,
        task_id: row.get(1)?,
        subject_type: row.get(2)?,
        subject_id: row.get(3)?,
        subject_version: row.get::<_, i64>(4)? as u32,
        requested_action: row.get(5)?,
        status,
        actor: row.get(7)?,
        decision_note: row.get(8)?,
        payload_json: row.get(9)?,
        expires_at: row.get(10)?,
        created_at: row.get(11)?,
        decided_at: row.get(12)?,
    })
}

fn artifact_from_row(row: &Row<'_>) -> rusqlite::Result<Artifact> {
    let kind_str: String = row.get(2)?;
    let kind: ArtifactKind =
        serde_json::from_str(&format!("\"{kind_str}\"")).unwrap_or(ArtifactKind::Summary);
    Ok(Artifact {
        id: row.get(0)?,
        task_id: row.get(1)?,
        kind,
        title: row.get(3)?,
        summary: row.get(4)?,
        storage_ref: row.get(5)?,
        external_url: row.get(6)?,
        candidate_hash: row.get(7)?,
        idempotency_key: row.get(8)?,
        receipt_json: row.get(9)?,
        verified: row.get::<_, i64>(10)? != 0,
        created_at: row.get(11)?,
    })
}

fn profile_from_row(row: &Row<'_>) -> rusqlite::Result<AgentProfile> {
    let provider_str: String = row.get(2)?;
    let provider_type: ProviderType =
        serde_json::from_str(&format!("\"{provider_str}\"")).unwrap_or(ProviderType::Custom);
    let cfg_str: String = row.get(4)?;
    let cfg: Value = serde_json::from_str(&cfg_str).unwrap_or_default();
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
        model: cfg
            .get("model")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        reasoning_effort: cfg
            .get("reasoningEffort")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        executable_path: cfg
            .get("executablePath")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        default_interaction_mode,
        default_permission_mode,
        custom_args,
        has_api_key: false,
        enabled: row.get::<_, i64>(5)? != 0,
        updated_at: row.get(6)?,
    })
}

fn event_envelope_from_row(row: &Row<'_>) -> rusqlite::Result<TaskEventEnvelope> {
    let payload_str: String = row.get(6)?;
    let payload: Value = serde_json::from_str(&payload_str).unwrap_or(Value::Null);
    Ok(TaskEventEnvelope {
        schema_version: EVENT_SCHEMA_VERSION,
        seq: row.get::<_, i64>(0)? as u64,
        event_id: row.get(1)?,
        task_id: row.get(2)?,
        run_id: row.get(3)?,
        aggregate_kind: row.get(4)?,
        event_type: row.get(5)?,
        payload,
        timestamp: row.get(7)?,
    })
}

fn checkpoint_from_row(row: &Row<'_>) -> rusqlite::Result<TaskCheckpoint> {
    Ok(TaskCheckpoint {
        task_id: row.get(0)?,
        turn_seq: row.get::<_, i64>(1)? as u32,
        git_ref: row.get(2)?,
        commit_hash: row.get(3)?,
        tree_hash: row.get(4)?,
        summary: row.get(5)?,
        files_changed: row.get::<_, i64>(6)? as u32,
        created_at: row.get(7)?,
    })
}

fn followup_from_row(row: &Row<'_>) -> rusqlite::Result<QueuedFollowup> {
    let ann_str: String = row.get(4)?;
    let line_annotations: Vec<LineAnnotation> = serde_json::from_str(&ann_str).unwrap_or_default();
    let status_str: String = row.get(5)?;
    let status: QueuedFollowupStatus =
        serde_json::from_str(&format!("\"{status_str}\"")).unwrap_or_default();
    Ok(QueuedFollowup {
        id: row.get(0)?,
        task_id: row.get(1)?,
        seq: row.get::<_, i64>(2)? as u32,
        message: row.get(3)?,
        line_annotations,
        status,
        created_at: row.get(6)?,
        updated_at: row.get(7)?,
    })
}

fn validation_from_row(row: &Row<'_>) -> rusqlite::Result<ValidationResult> {
    let checks_str: String = row.get(3)?;
    let checks = serde_json::from_str(&checks_str).unwrap_or_default();
    Ok(ValidationResult {
        contract_version: row.get::<_, i64>(0)? as u32,
        candidate_hash: row.get(1)?,
        evidence_hash: row.get(2)?,
        checks,
        validated_at: row.get(4)?,
    })
}

fn workflow_run_from_row(row: &Row<'_>) -> rusqlite::Result<WorkflowRun> {
    let mode_str: String = row.get(5)?;
    let checkout_mode: CheckoutMode =
        serde_json::from_str(&format!("\"{mode_str}\"")).unwrap_or_default();
    Ok(WorkflowRun {
        id: row.get(0)?,
        task_id: row.get(1)?,
        attempt: row.get::<_, i64>(2)? as u32,
        runtime: row.get(3)?,
        status: row.get(4)?,
        checkout_mode,
        worktree_path: row.get(6)?,
        branch_name: row.get(7)?,
        base_commit: row.get(8)?,
        external_session_id: row.get(9)?,
        active_profile_id: row.get(10)?,
        active_turn_id: row.get(11)?,
        active_turn_seq: row.get::<_, i64>(12)? as u32,
        candidate_hash: row.get(13)?,
        lease_id: row.get(14)?,
        fencing_token: row.get::<_, i64>(15)? as u64,
        error: row.get(16)?,
        started_at: row.get(17)?,
        updated_at: row.get(18)?,
    })
}

fn node_attempt_from_row(row: &Row<'_>) -> rusqlite::Result<NodeAttempt> {
    Ok(NodeAttempt {
        id: row.get(0)?,
        run_id: row.get(1)?,
        task_id: row.get(2)?,
        node_id: row.get(3)?,
        role: row.get(4)?,
        attempt: row.get::<_, i64>(5)? as u32,
        status: row.get(6)?,
        profile_id: row.get(7)?,
        worktree_path: row.get(8)?,
        branch_name: row.get(9)?,
        external_session_id: row.get(10)?,
        output_hash: row.get(11)?,
        summary: row.get(12)?,
        error: row.get(13)?,
        started_at: row.get(14)?,
        finished_at: row.get(15)?,
    })
}

fn lease_from_row(row: &Row<'_>) -> rusqlite::Result<WorkspaceLease> {
    let mode_str: String = row.get(3)?;
    let checkout_mode: CheckoutMode =
        serde_json::from_str(&format!("\"{mode_str}\"")).unwrap_or_default();
    Ok(WorkspaceLease {
        workspace_key: row.get(0)?,
        task_id: row.get(1)?,
        run_id: row.get(2)?,
        checkout_mode,
        fencing_token: row.get::<_, i64>(4)? as u64,
        pid: row.get::<_, i64>(5)? as u32,
        acquired_at: row.get(6)?,
        heartbeat_at: row.get(7)?,
        expires_at: row.get(8)?,
    })
}
