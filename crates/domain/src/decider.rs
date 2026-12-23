//! 纯函数事件溯源状态引擎（PRD D-13 / §6.3 / §14.1 / §14.3）：
//! `Decider::decide(&TaskAggregate, &TaskCommand, now_ms) -> Result<Vec<TaskDomainEvent>, DeciderError>`
//! 与 `Decider::apply(&mut TaskAggregate, &TaskDomainEvent, timestamp)`。
//! 零 I/O、零异步运行时、零数据库依赖，供本地 SQLite WAL 与未来企业 PostgreSQL 共享同一领域规约。

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::{
    Approval, ApprovalStatus, Artifact, ContextSnapshot, DEFAULT_MAX_DEPTH, DEFAULT_MAX_NODES,
    InteractionMode, LineAnnotation, PermissionMode, Plan, ProposedPlan, QueuedFollowup,
    QueuedFollowupStatus, Task, TaskCheckpoint, TaskSpec, TaskStatus, UserQuestion,
    ValidationResult, validate_dag,
};

pub const EVENT_SCHEMA_VERSION: u32 = 1;

/// 统一持久化与流式推送事件信封（PRD §14.1 / §14.3）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskEventEnvelope {
    pub schema_version: u32,
    pub seq: u64,
    pub event_id: String,
    pub task_id: String,
    #[serde(default)]
    pub run_id: Option<String>,
    pub aggregate_kind: String,
    #[serde(rename = "type")]
    pub event_type: String,
    pub payload: Value,
    pub timestamp: i64,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum DeciderError {
    #[error("自主任务不存在")]
    TaskNotFound,
    #[error("自主任务已存在：{0}")]
    TaskAlreadyExists(String),
    #[error("任务目标不能为空")]
    EmptyObjective,
    #[error("任务版本冲突：期望 v{expected}，当前实际 v{actual}")]
    RevisionConflict { expected: u32, actual: u32 },
    #[error("非法状态流转：不允许从 {from} 流转到 {to}")]
    InvalidTransition { from: String, to: String },
    #[error("只有草稿状态允许直接编辑任务规格")]
    NotDraft,
    #[error("计划 DAG 校验失败：{0}")]
    InvalidPlan(String),
    #[error("{0}")]
    InvalidState(String),
    #[error("待处理的审批记录不存在或已失效：{0}")]
    ApprovalNotPending(String),
    #[error("审批版本不匹配：期望 v{expected}，提交 v{submitted}")]
    ApprovalVersionMismatch { expected: u32, submitted: u32 },
    #[error("审批请求已过期，请重新发起审批")]
    ApprovalExpired,
    #[error("排队追问不存在或已派发：{0}")]
    FollowupNotQueued(String),
    #[error("历史检查点不存在：Turn #{0}")]
    CheckpointNotFound(u32),
    #[error("违反独立验收门禁（VAL-01）：{0}")]
    UnverifiedCandidate(String),
}

/// 编排聚合状态（可由 `task_events` 全量重放折叠还原，亦用于单事务乐观锁校验）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskAggregate {
    #[serde(default)]
    pub workflow: Vec<crate::WorkflowChange>,
    pub task: Option<Task>,
    pub context_snapshot: Option<ContextSnapshot>,
    pub proposed_plan: Option<ProposedPlan>,
    pub pending_questions: Vec<UserQuestion>,
    pub checkpoints: Vec<TaskCheckpoint>,
    pub queued_followups: Vec<QueuedFollowup>,
    pub approvals: Vec<Approval>,
    pub latest_validation: Option<ValidationResult>,
    pub artifacts: Vec<Artifact>,
    pub active_run_id: Option<String>,
    pub active_turn_id: Option<String>,
    pub active_turn_seq: u32,
    pub candidate_hash: Option<String>,
    pub resume_target_status: Option<TaskStatus>,
}

impl TaskAggregate {
    pub fn check_revision(&self, expected: Option<u32>) -> Result<&Task, DeciderError> {
        let task = self.task.as_ref().ok_or(DeciderError::TaskNotFound)?;
        if let Some(exp) = expected
            && exp != task.revision
        {
            return Err(DeciderError::RevisionConflict {
                expected: exp,
                actual: task.revision,
            });
        }
        Ok(task)
    }

    /// 判断当前候选产物哈希是否已通过最新的 D-10 独立验收（PRD §12 / VAL-01）。
    pub fn is_candidate_verified(&self) -> bool {
        let Some(ref hash) = self.candidate_hash else {
            return false;
        };
        let Some(ref val) = self.latest_validation else {
            return false;
        };
        val.is_fresh_for(hash) && self.review_passes(hash) && !self.has_open_feedback()
    }
}

/// 输入纯函数 `Decider` 的编排命令集合。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TaskCommand {
    Reschedule {
        expected_revision: u32,
        change: crate::WorkflowChange,
    },
    Workflow {
        change: crate::WorkflowChange,
    },
    CreateTask {
        id: String,
        title: String,
        spec: TaskSpec,
        submit: bool,
    },
    UpdateDraft {
        expected_revision: u32,
        title: String,
        spec: TaskSpec,
        submit: bool,
    },
    TransitionStatus {
        expected_revision: Option<u32>,
        next_status: TaskStatus,
        reason: Option<String>,
    },
    RecordContextSnapshot {
        expected_revision: Option<u32>,
        snapshot: ContextSnapshot,
    },
    ProposePlan {
        expected_revision: Option<u32>,
        proposed: ProposedPlan,
        approval_id: Option<String>,
    },
    CreatePlan {
        expected_revision: Option<u32>,
        plan: Plan,
        approval_id: Option<String>,
    },
    RequestInput {
        expected_revision: Option<u32>,
        questions: Vec<UserQuestion>,
        reason: String,
    },
    ProvideInput {
        expected_revision: Option<u32>,
        answers: HashMap<String, String>,
    },
    RequestApproval {
        expected_revision: Option<u32>,
        approval: Approval,
    },
    DecideApproval {
        expected_revision: Option<u32>,
        approval_id: String,
        subject_version: Option<u32>,
        approved: bool,
        actor: String,
        note: Option<String>,
    },
    StartTurn {
        run_id: String,
        turn_id: String,
        turn_seq: u32,
        prompt: String,
        profile_id: Option<String>,
    },
    SteerTurn {
        turn_id: String,
        message: String,
        line_annotations: Vec<LineAnnotation>,
    },
    QueueFollowup {
        followup_id: String,
        message: String,
        line_annotations: Vec<LineAnnotation>,
    },
    UpdateQueuedFollowup {
        followup_id: String,
        message: String,
        line_annotations: Vec<LineAnnotation>,
    },
    RemoveQueuedFollowup {
        followup_id: String,
    },
    DispatchQueuedFollowup {
        followup_id: String,
    },
    InterruptTurn {
        turn_id: String,
        reason: Option<String>,
    },
    CompleteTurn {
        turn_id: String,
        turn_seq: u32,
        summary: String,
        candidate_hash: Option<String>,
    },
    CaptureCheckpoint {
        checkpoint: TaskCheckpoint,
    },
    RevertCheckpoint {
        expected_revision: Option<u32>,
        turn_seq: u32,
    },
    SwitchModes {
        expected_revision: Option<u32>,
        interaction_mode: InteractionMode,
        permission_mode: PermissionMode,
    },
    SwitchProfile {
        expected_revision: Option<u32>,
        profile_id: String,
        handoff_summary: Option<String>,
    },
    AppendAgentDelta {
        run_id: Option<String>,
        turn_id: Option<String>,
        item_id: String,
        stream_kind: String,
        delta: String,
    },
    CompleteAgentTool {
        run_id: Option<String>,
        turn_id: Option<String>,
        tool_name: String,
        summary: String,
        ok: bool,
    },
    UpdateAgentUsage {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context_used: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context_size: Option<u64>,
        run_id: Option<String>,
        input_tokens: Option<u64>,
        output_tokens: Option<u64>,
        cost_usd_micros: Option<u64>,
        cost_unknown: bool,
    },
    RecordValidationResult {
        expected_revision: Option<u32>,
        result: ValidationResult,
        require_delivery_approval: bool,
        delivery_approval_id: Option<String>,
    },
    StartDelivery {
        expected_revision: Option<u32>,
        candidate_hash: String,
    },
    ConfirmDelivery {
        expected_revision: Option<u32>,
        candidate_hash: String,
        artifacts: Vec<Artifact>,
        complete_task: bool,
    },
    FailTask {
        expected_revision: Option<u32>,
        error: String,
    },
    CancelTask {
        expected_revision: Option<u32>,
    },
    CompleteCancellation {
        expected_revision: Option<u32>,
    },
    RetryTask {
        expected_revision: Option<u32>,
    },
}

/// 纯领域事件定义（可无损序列化为 `TaskEventEnvelope.payload`）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TaskDomainEvent {
    Workflow {
        change: crate::WorkflowChange,
    },
    TaskCreated {
        task: Task,
    },
    TaskDraftUpdated {
        title: String,
        spec: TaskSpec,
        status: TaskStatus,
        revision: u32,
    },
    TaskStateChanged {
        from: TaskStatus,
        to: TaskStatus,
        revision: u32,
        reason: Option<String>,
        resume_target: Option<TaskStatus>,
    },
    ContextCaptured {
        snapshot: ContextSnapshot,
        revision: u32,
    },
    PlanProposed {
        proposed: ProposedPlan,
        revision: u32,
    },
    PlanCreated {
        plan: Plan,
        revision: u32,
    },
    ApprovalRequested {
        approval: Approval,
        revision: u32,
    },
    ApprovalDecided {
        approval_id: String,
        status: ApprovalStatus,
        actor: String,
        note: Option<String>,
        decided_at: i64,
        revision: u32,
    },
    InputRequested {
        questions: Vec<UserQuestion>,
        reason: String,
        revision: u32,
    },
    InputProvided {
        answers: HashMap<String, String>,
        revision: u32,
    },
    TurnStarted {
        run_id: String,
        turn_id: String,
        turn_seq: u32,
        prompt: String,
        profile_id: Option<String>,
    },
    TurnSteered {
        turn_id: String,
        message: String,
        line_annotations: Vec<LineAnnotation>,
    },
    TurnQueued {
        followup: QueuedFollowup,
    },
    TurnQueueUpdated {
        followup_id: String,
        message: String,
        line_annotations: Vec<LineAnnotation>,
        status: QueuedFollowupStatus,
    },
    TurnInterrupted {
        turn_id: String,
        reason: Option<String>,
    },
    TurnCompleted {
        turn_id: String,
        turn_seq: u32,
        summary: String,
        candidate_hash: Option<String>,
    },
    CheckpointCaptured {
        checkpoint: TaskCheckpoint,
    },
    CheckpointReverted {
        turn_seq: u32,
        git_ref: String,
        tree_hash: String,
        revision: u32,
    },
    ModesChanged {
        interaction_mode: InteractionMode,
        permission_mode: PermissionMode,
        revision: u32,
    },
    ProfileSwitched {
        profile_id: String,
        handoff_summary: Option<String>,
        revision: u32,
    },
    AgentMessageDelta {
        run_id: Option<String>,
        turn_id: Option<String>,
        item_id: String,
        stream_kind: String,
        delta: String,
    },
    AgentToolCompleted {
        run_id: Option<String>,
        turn_id: Option<String>,
        tool_name: String,
        summary: String,
        ok: bool,
    },
    AgentUsageUpdated {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context_used: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context_size: Option<u64>,
        run_id: Option<String>,
        input_tokens: Option<u64>,
        output_tokens: Option<u64>,
        cost_usd_micros: Option<u64>,
        cost_unknown: bool,
    },
    AgentFailed {
        error: String,
        revision: u32,
    },
    ValidationCompleted {
        result: ValidationResult,
        revision: u32,
    },
    DeliveryConfirmed {
        candidate_hash: String,
        artifacts: Vec<Artifact>,
        revision: u32,
    },
}

impl TaskDomainEvent {
    /// 标准事件协议名（对齐 PRD §14.3）。
    pub fn event_type(&self) -> &'static str {
        match self {
            Self::Workflow { .. } => "workflow.changed",
            Self::TaskCreated { .. } => "task.created",
            Self::TaskDraftUpdated { .. } => "task.draft.updated",
            Self::TaskStateChanged { .. } => "task.state.changed",
            Self::ContextCaptured { .. } => "context.captured",
            Self::PlanProposed { .. } => "plan.proposed",
            Self::PlanCreated { .. } => "plan.created",
            Self::ApprovalRequested { .. } => "approval.requested",
            Self::ApprovalDecided { .. } => "approval.decided",
            Self::InputRequested { .. } => "agent.input.requested",
            Self::InputProvided { .. } => "agent.input.provided",
            Self::TurnStarted { .. } => "turn.started",
            Self::TurnSteered { .. } => "turn.steered",
            Self::TurnQueued { .. } => "turn.queued",
            Self::TurnQueueUpdated { .. } => "turn.queue.updated",
            Self::TurnInterrupted { .. } => "turn.interrupted",
            Self::TurnCompleted { .. } => "turn.completed",
            Self::CheckpointCaptured { .. } => "checkpoint.captured",
            Self::CheckpointReverted { .. } => "checkpoint.reverted",
            Self::ModesChanged { .. } => "mode.changed",
            Self::ProfileSwitched { .. } => "profile.switched",
            Self::AgentMessageDelta { .. } => "agent.message.delta",
            Self::AgentToolCompleted { .. } => "agent.tool.completed",
            Self::AgentUsageUpdated { .. } => "agent.usage.updated",
            Self::AgentFailed { .. } => "agent.failed",
            Self::ValidationCompleted { .. } => "validation.completed",
            Self::DeliveryConfirmed { .. } => "delivery.confirmed",
        }
    }

    pub fn into_envelope(
        self,
        seq: u64,
        event_id: String,
        task_id: String,
        run_id: Option<String>,
        timestamp: i64,
    ) -> TaskEventEnvelope {
        let event_type = self.event_type().to_string();
        let payload = serde_json::to_value(&self).unwrap_or(Value::Null);
        TaskEventEnvelope {
            schema_version: EVENT_SCHEMA_VERSION,
            seq,
            event_id,
            task_id,
            run_id,
            aggregate_kind: "task".into(),
            event_type,
            payload,
            timestamp,
        }
    }
}

/// 纯函数编排决策器（无副作用）。
pub fn decide(
    state: &TaskAggregate,
    cmd: &TaskCommand,
    now_ms: i64,
) -> Result<Vec<TaskDomainEvent>, DeciderError> {
    match cmd {
        TaskCommand::Reschedule {
            expected_revision,
            change,
        } => {
            use crate::WorkflowChange as C;
            let task = state.check_revision(Some(*expected_revision))?;
            if matches!(
                task.status,
                TaskStatus::Draft
                    | TaskStatus::Delivered
                    | TaskStatus::Delivering
                    | TaskStatus::Cancelling
            ) || !matches!(
                change,
                C::PlanRequest { .. }
                    | C::Feedback { .. }
                    | C::Retry { .. }
                    | C::CandidateSelected { .. }
            ) {
                return Err(DeciderError::InvalidPlan("当前状态不可重新调度".into()));
            }
            if !matches!(change, C::PlanRequest { .. })
                && task.plan.as_ref().is_none_or(|p| !p.frozen)
            {
                return Err(DeciderError::InvalidPlan("需先确认计划".into()));
            }
            let mut rev = task.revision;
            let mut events = vec![];
            for a in state
                .approvals
                .iter()
                .filter(|a| a.status == ApprovalStatus::Pending)
            {
                rev += 1;
                events.push(TaskDomainEvent::ApprovalDecided {
                    approval_id: a.id.clone(),
                    status: ApprovalStatus::Expired,
                    actor: "seevon".into(),
                    note: Some("已改为新一轮执行".into()),
                    decided_at: now_ms,
                    revision: rev,
                });
            }
            events.push(TaskDomainEvent::Workflow {
                change: change.clone(),
            });
            events.push(TaskDomainEvent::TaskStateChanged {
                from: task.status,
                to: TaskStatus::Queued,
                revision: rev + 1,
                reason: Some("按新决定继续执行".into()),
                resume_target: None,
            });
            Ok(events)
        }

        TaskCommand::Workflow { change } => {
            use crate::WorkflowChange as C;
            let task = state.check_revision(None)?;
            let mut events = vec![TaskDomainEvent::Workflow {
                change: change.clone(),
            }];
            match change {
                C::Attempt { record } => {
                    let prior = state.workflow.iter().rev().find_map(|e| match e {
                        C::Attempt { record: a } if a.node_id == record.node_id => Some(a),
                        _ => None,
                    });
                    if record.task_id != task.id
                        || (record.finished_at.is_none()
                            && (task.status.is_terminal()
                                || matches!(
                                    task.status,
                                    TaskStatus::Paused | TaskStatus::Cancelling
                                )))
                        || prior.is_some_and(|a| {
                            if a.id == record.id {
                                a.finished_at.is_some()
                            } else {
                                a.attempt >= record.attempt
                            }
                        })
                    {
                        return Err(DeciderError::InvalidPlan("节点执行已过期".into()));
                    }
                    if record.finished_at.is_some()
                        && matches!(
                            task.status,
                            TaskStatus::NeedsInput | TaskStatus::AwaitingApproval
                        )
                        && state.requests().any(|r| {
                            r.attempt_id == record.id
                                && r.status != "delivered"
                                && r.status != "expired"
                        })
                        && !state.requests().any(|r| {
                            r.attempt_id != record.id
                                && r.status != "delivered"
                                && r.status != "expired"
                        })
                    {
                        events.push(TaskDomainEvent::TaskStateChanged {
                            from: task.status,
                            to: state.resume_target_status.unwrap_or(TaskStatus::Running),
                            revision: task.revision + 1,
                            reason: Some("原执行已结束，关闭对应问题".into()),
                            resume_target: None,
                        });
                    }
                }
                C::Request { request } => {
                    if !state.workflow.iter().any(|e|matches!(e,C::Attempt{record} if record.id==request.attempt_id && record.node_id == request.node_id && record.finished_at.is_none())) {
                        return Err(DeciderError::ApprovalNotPending(request.id.clone()));
                    }
                    let old = state.requests().find(|r| r.id == request.id);
                    if old == Some(request.as_ref()) {
                        return Ok(vec![]);
                    }
                    if old.is_some_and(|r| {
                        r.attempt_id != request.attempt_id
                            || r.provider_id != request.provider_id
                            || r.status == "delivered"
                            || r.status == "expired"
                            || (r.status != "pending"
                                && (r.answers != request.answers || r.approved != request.approved))
                    }) {
                        return Err(DeciderError::ApprovalNotPending(request.id.clone()));
                    }
                    let other = state.requests().any(|r| {
                        r.id != request.id
                            && matches!(r.status.as_str(), "pending" | "recorded" | "unknown")
                    });
                    let to = if request.status == "pending" {
                        if request.permission.is_some() {
                            TaskStatus::AwaitingApproval
                        } else {
                            TaskStatus::NeedsInput
                        }
                    } else if !other
                        && request.status == "delivered"
                        && matches!(
                            task.status,
                            TaskStatus::NeedsInput | TaskStatus::AwaitingApproval
                        )
                    {
                        state.resume_target_status.unwrap_or(TaskStatus::Running)
                    } else {
                        task.status
                    };
                    if task.status != to && task.status.can_transition_to(to) {
                        events.push(TaskDomainEvent::TaskStateChanged {
                            from: task.status,
                            to,
                            revision: task.revision + 1,
                            reason: Some(format!(
                                "节点 {} 的请求{}",
                                request.node_id, request.status
                            )),
                            resume_target: (request.status == "pending").then_some(task.status),
                        });
                    }
                }
                C::Review {
                    version,
                    attempt_id,
                    candidate,
                    ..
                } if state.candidate_hash.as_ref() != Some(candidate)
                    || task
                        .plan
                        .as_ref()
                        .is_none_or(|p| !p.frozen || p.version != *version)
                    || !state
                        .workflow
                        .iter()
                        .rev()
                        .find_map(|e| match e {
                            C::Attempt { record } if record.role == "reviewer" => Some(
                                record.id == *attempt_id
                                    && record.status == "succeeded"
                                    && record.output_hash.as_ref() == Some(candidate),
                            ),
                            _ => None,
                        })
                        .unwrap_or(false) =>
                {
                    return Err(DeciderError::InvalidPlan("审查结果不属于当前执行".into()));
                }
                _ => {}
            }
            Ok(events)
        }
        TaskCommand::CreateTask {
            id,
            title,
            spec,
            submit,
        } => {
            if state.task.is_some() {
                return Err(DeciderError::TaskAlreadyExists(id.clone()));
            }
            let objective = spec.objective.trim().to_string();
            if objective.is_empty() {
                return Err(DeciderError::EmptyObjective);
            }
            let mut normalized_spec = spec.clone();
            normalized_spec.objective = objective.clone();
            normalized_spec.enforce_permission_limits();
            if normalized_spec.workflow_id == "dynamic-v1" {
                normalized_spec.track = crate::ExecutionTrack::GovernedWorkflow;
                normalized_spec.approval.plan_required = true;
                normalized_spec.approval.delivery_required = true;
            }
            let resolved_title = if title.trim().is_empty() {
                derive_title(&objective)
            } else {
                title.trim().to_string()
            };
            let status = if *submit {
                TaskStatus::Queued
            } else {
                TaskStatus::Draft
            };
            let task = Task {
                id: id.clone(),
                title: resolved_title,
                objective,
                status,
                revision: 1,
                spec: normalized_spec,
                plan: None,
                created_at: now_ms,
                updated_at: now_ms,
            };
            Ok(vec![TaskDomainEvent::TaskCreated { task }])
        }

        TaskCommand::UpdateDraft {
            expected_revision,
            title,
            spec,
            submit,
        } => {
            let task = state.check_revision(Some(*expected_revision))?;
            if task.status != TaskStatus::Draft {
                return Err(DeciderError::NotDraft);
            }
            let objective = spec.objective.trim().to_string();
            if objective.is_empty() {
                return Err(DeciderError::EmptyObjective);
            }
            let mut merged_spec = spec.clone();
            merged_spec.objective = objective.clone();
            merged_spec.enforce_permission_limits();
            merged_spec.source = task.spec.source.clone();
            if merged_spec.workflow_id == "dynamic-v1" {
                merged_spec.track = crate::ExecutionTrack::GovernedWorkflow;
                merged_spec.approval.plan_required = true;
                merged_spec.approval.delivery_required = true;
            }
            let resolved_title = if title.trim().is_empty() {
                derive_title(&objective)
            } else {
                title.trim().to_string()
            };
            let next_status = if *submit {
                TaskStatus::Queued
            } else {
                TaskStatus::Draft
            };
            Ok(vec![TaskDomainEvent::TaskDraftUpdated {
                title: resolved_title,
                spec: merged_spec,
                status: next_status,
                revision: task.revision + 1,
            }])
        }

        TaskCommand::TransitionStatus {
            expected_revision,
            next_status,
            reason,
        } => {
            let task = state.check_revision(*expected_revision)?;
            if *next_status == TaskStatus::Delivered && !state.is_candidate_verified() {
                return Err(DeciderError::UnverifiedCandidate(
                    "进入 DELIVERED 终态前必须通过关联最新候选哈希的 D-10 独立验收".into(),
                ));
            }
            ensure_transition(task.status, *next_status)?;
            let resume_target = if *next_status == TaskStatus::Paused {
                if matches!(
                    task.status,
                    TaskStatus::NeedsInput | TaskStatus::AwaitingApproval
                ) {
                    if state
                        .approvals
                        .iter()
                        .any(|a| a.status == ApprovalStatus::Pending)
                    {
                        return Err(DeciderError::InvalidPlan("请先处理待审批项目".into()));
                    }
                    state.resume_target_status
                } else {
                    Some(task.status)
                }
            } else {
                None
            };
            Ok(vec![TaskDomainEvent::TaskStateChanged {
                from: task.status,
                to: *next_status,
                revision: task.revision + 1,
                reason: reason.clone(),
                resume_target,
            }])
        }

        TaskCommand::RecordContextSnapshot {
            expected_revision,
            snapshot,
        } => {
            let task = state.check_revision(*expected_revision)?;
            Ok(vec![TaskDomainEvent::ContextCaptured {
                snapshot: snapshot.clone(),
                revision: task.revision + 1,
            }])
        }

        TaskCommand::ProposePlan {
            expected_revision,
            proposed,
            approval_id,
        } => {
            let task = state.check_revision(*expected_revision)?;
            let mut rev = task.revision + 1;
            let mut events = vec![TaskDomainEvent::PlanProposed {
                proposed: proposed.clone(),
                revision: rev,
            }];
            if let Some(aid) = approval_id {
                rev += 1;
                events.push(TaskDomainEvent::ApprovalRequested {
                    approval: Approval {
                        id: aid.clone(),
                        task_id: task.id.clone(),
                        subject_type: "plan".into(),
                        subject_id: Some(format!("proposed-v{}", proposed.version)),
                        subject_version: proposed.version.max(1),
                        requested_action: format!(
                            "批准方案提案 v{} 并进入执行",
                            proposed.version.max(1)
                        ),
                        status: ApprovalStatus::Pending,
                        actor: None,
                        decision_note: None,
                        payload_json: serde_json::to_string(proposed).ok(),
                        expires_at: None,
                        created_at: now_ms,
                        decided_at: None,
                    },
                    revision: rev,
                });
                if task.status != TaskStatus::AwaitingApproval
                    && task.status.can_transition_to(TaskStatus::AwaitingApproval)
                {
                    rev += 1;
                    events.push(TaskDomainEvent::TaskStateChanged {
                        from: task.status,
                        to: TaskStatus::AwaitingApproval,
                        revision: rev,
                        reason: Some("等待确认方案提案".into()),
                        resume_target: Some(TaskStatus::Running),
                    });
                }
            }
            Ok(events)
        }

        TaskCommand::CreatePlan {
            expected_revision,
            plan,
            approval_id,
        } => {
            let task = state.check_revision(*expected_revision)?;
            validate_dag(&plan.nodes, DEFAULT_MAX_NODES, DEFAULT_MAX_DEPTH)
                .map_err(|e| DeciderError::InvalidPlan(e.to_string()))?;
            let mut rev = task.revision + 1;
            let mut saved_plan = plan.clone();
            if approval_id.is_none() {
                saved_plan.frozen = true;
            }
            let mut events = vec![TaskDomainEvent::PlanCreated {
                plan: saved_plan.clone(),
                revision: rev,
            }];
            if let Some(aid) = approval_id {
                rev += 1;
                events.push(TaskDomainEvent::ApprovalRequested {
                    approval: Approval {
                        id: aid.clone(),
                        task_id: task.id.clone(),
                        subject_type: "plan".into(),
                        subject_id: Some(format!("plan-v{}", saved_plan.version)),
                        subject_version: saved_plan.version,
                        requested_action: format!(
                            "批准计划 v{}（共 {} 个节点）",
                            saved_plan.version,
                            saved_plan.nodes.len()
                        ),
                        status: ApprovalStatus::Pending,
                        actor: None,
                        decision_note: None,
                        payload_json: None,
                        expires_at: None,
                        created_at: now_ms,
                        decided_at: None,
                    },
                    revision: rev,
                });
                if task.status != TaskStatus::AwaitingApproval {
                    ensure_transition(task.status, TaskStatus::AwaitingApproval)?;
                    rev += 1;
                    events.push(TaskDomainEvent::TaskStateChanged {
                        from: task.status,
                        to: TaskStatus::AwaitingApproval,
                        revision: rev,
                        reason: Some("等待人工审批技术方案".into()),
                        resume_target: Some(TaskStatus::Running),
                    });
                }
            }
            Ok(events)
        }

        TaskCommand::RequestInput {
            expected_revision,
            questions,
            reason,
        } => {
            let task = state.check_revision(*expected_revision)?;
            ensure_transition(task.status, TaskStatus::NeedsInput)?;
            let rev1 = task.revision + 1;
            let rev2 = rev1 + 1;
            Ok(vec![
                TaskDomainEvent::InputRequested {
                    questions: questions.clone(),
                    reason: reason.clone(),
                    revision: rev1,
                },
                TaskDomainEvent::TaskStateChanged {
                    from: task.status,
                    to: TaskStatus::NeedsInput,
                    revision: rev2,
                    reason: Some(reason.clone()),
                    resume_target: Some(task.status),
                },
            ])
        }

        TaskCommand::ProvideInput {
            expected_revision,
            answers,
        } => {
            let task = state.check_revision(*expected_revision)?;
            let target = state
                .resume_target_status
                .filter(|t| task.status.can_transition_to(*t))
                .unwrap_or(TaskStatus::Running);
            ensure_transition(task.status, target)?;
            let rev1 = task.revision + 1;
            let rev2 = rev1 + 1;
            Ok(vec![
                TaskDomainEvent::InputProvided {
                    answers: answers.clone(),
                    revision: rev1,
                },
                TaskDomainEvent::TaskStateChanged {
                    from: task.status,
                    to: target,
                    revision: rev2,
                    reason: Some("用户已提供澄清信息".into()),
                    resume_target: None,
                },
            ])
        }

        TaskCommand::RequestApproval {
            expected_revision,
            approval,
        } => {
            let task = state.check_revision(*expected_revision)?;
            let mut rev = task.revision + 1;
            let mut events = vec![TaskDomainEvent::ApprovalRequested {
                approval: approval.clone(),
                revision: rev,
            }];
            if task.status != TaskStatus::AwaitingApproval {
                ensure_transition(task.status, TaskStatus::AwaitingApproval)?;
                rev += 1;
                events.push(TaskDomainEvent::TaskStateChanged {
                    from: task.status,
                    to: TaskStatus::AwaitingApproval,
                    revision: rev,
                    reason: Some(approval.requested_action.clone()),
                    resume_target: Some(task.status),
                });
            }
            Ok(events)
        }

        TaskCommand::DecideApproval {
            expected_revision,
            approval_id,
            subject_version,
            approved,
            actor,
            note,
        } => {
            let existing = state
                .approvals
                .iter()
                .find(|a| a.id == *approval_id)
                .ok_or_else(|| DeciderError::ApprovalNotPending(approval_id.clone()))?;
            if let Some(sub_ver) = subject_version
                && *sub_ver != existing.subject_version
            {
                return Err(DeciderError::ApprovalVersionMismatch {
                    expected: existing.subject_version,
                    submitted: *sub_ver,
                });
            }
            if existing.subject_type == "delivery" && existing.subject_id != state.candidate_hash {
                return Err(DeciderError::ApprovalNotPending(approval_id.clone()));
            }
            // 重复点击、IPC 重放和桌面重连可能再次提交同一决定。相同决定安全返回当前聚合，
            // 不重复追加事件，也不覆盖首次确认人的身份。相反决定仍然拒绝，避免审批被改写。
            if existing.status != ApprovalStatus::Pending {
                let same_decision = matches!(
                    (existing.status, *approved),
                    (ApprovalStatus::Approved, true) | (ApprovalStatus::Rejected, false)
                );
                return if same_decision {
                    Ok(Vec::new())
                } else {
                    Err(DeciderError::ApprovalNotPending(approval_id.clone()))
                };
            }
            let task = state.check_revision(*expected_revision)?;
            if let Some(exp) = existing.expires_at
                && now_ms > exp
            {
                return Err(DeciderError::ApprovalExpired);
            }

            let mut rev = task.revision + 1;
            let decision_status = if *approved {
                ApprovalStatus::Approved
            } else {
                ApprovalStatus::Rejected
            };
            let mut events = vec![TaskDomainEvent::ApprovalDecided {
                approval_id: approval_id.clone(),
                status: decision_status,
                actor: actor.clone(),
                note: note.clone(),
                decided_at: now_ms,
                revision: rev,
            }];

            if existing.subject_type == "plan"
                && task.spec.track == crate::ExecutionTrack::GovernedWorkflow
                && task
                    .plan
                    .as_ref()
                    .is_none_or(|p| p.version != existing.subject_version || p.frozen)
            {
                return Err(DeciderError::ApprovalNotPending(approval_id.clone()));
            }
            // 当方案审批通过时冻结当前计划并自动切回 Build/Running
            if *approved && existing.subject_type == "plan" {
                if let Some(mut plan) = task.plan.clone()
                    && !plan.frozen
                {
                    plan.frozen = true;
                    rev += 1;
                    events.push(TaskDomainEvent::PlanCreated {
                        plan,
                        revision: rev,
                    });
                }
                if task.spec.interaction_mode == InteractionMode::Plan {
                    rev += 1;
                    events.push(TaskDomainEvent::ModesChanged {
                        interaction_mode: InteractionMode::Build,
                        permission_mode: task.spec.permission_mode,
                        revision: rev,
                    });
                }
            }

            let still_other_pending = state
                .approvals
                .iter()
                .any(|a| a.id != *approval_id && a.status == ApprovalStatus::Pending);

            if task.status == TaskStatus::AwaitingApproval && !still_other_pending {
                let next = if *approved {
                    match existing.subject_type.as_str() {
                        "delivery" => {
                            if !state.is_candidate_verified() {
                                return Err(DeciderError::UnverifiedCandidate(
                                    "交付审批通过时必须具备匹配当前候选哈希的通过验收证据".into(),
                                ));
                            }
                            TaskStatus::Delivering
                        }
                        _ => TaskStatus::Running,
                    }
                } else {
                    match existing.subject_type.as_str() {
                        "plan" => TaskStatus::Planning,
                        "delivery" => TaskStatus::Verifying,
                        _ => TaskStatus::Paused,
                    }
                };
                if task.status.can_transition_to(next) {
                    rev += 1;
                    events.push(TaskDomainEvent::TaskStateChanged {
                        from: task.status,
                        to: next,
                        revision: rev,
                        reason: note.clone(),
                        resume_target: None,
                    });
                }
            }
            Ok(events)
        }

        TaskCommand::StartTurn {
            run_id,
            turn_id,
            turn_seq,
            prompt,
            profile_id,
        } => {
            let _task = state.check_revision(None)?;
            Ok(vec![TaskDomainEvent::TurnStarted {
                run_id: run_id.clone(),
                turn_id: turn_id.clone(),
                turn_seq: *turn_seq,
                prompt: prompt.clone(),
                profile_id: profile_id.clone(),
            }])
        }

        TaskCommand::SteerTurn {
            turn_id,
            message,
            line_annotations,
        } => {
            let _task = state.check_revision(None)?;
            Ok(vec![TaskDomainEvent::TurnSteered {
                turn_id: turn_id.clone(),
                message: message.clone(),
                line_annotations: line_annotations.clone(),
            }])
        }

        TaskCommand::QueueFollowup {
            followup_id,
            message,
            line_annotations,
        } => {
            let task = state.check_revision(None)?;
            if task.status.is_terminal()
                || matches!(task.status, TaskStatus::Delivering | TaskStatus::Cancelling)
            {
                return Err(DeciderError::InvalidState(
                    "当前任务处于交付中或已结束，请先完成或恢复交付，或在新任务中继续追问".into(),
                ));
            }
            let next_seq = state
                .queued_followups
                .iter()
                .map(|f| f.seq)
                .max()
                .unwrap_or(0)
                + 1;
            Ok(vec![TaskDomainEvent::TurnQueued {
                followup: QueuedFollowup {
                    id: followup_id.clone(),
                    task_id: task.id.clone(),
                    seq: next_seq,
                    message: message.clone(),
                    line_annotations: line_annotations.clone(),
                    status: QueuedFollowupStatus::Queued,
                    created_at: now_ms,
                    updated_at: now_ms,
                },
            }])
        }

        TaskCommand::UpdateQueuedFollowup {
            followup_id,
            message,
            line_annotations,
        } => {
            let _task = state.check_revision(None)?;
            if !state
                .queued_followups
                .iter()
                .any(|f| f.id == *followup_id && f.status == QueuedFollowupStatus::Queued)
            {
                return Err(DeciderError::FollowupNotQueued(followup_id.clone()));
            }
            Ok(vec![TaskDomainEvent::TurnQueueUpdated {
                followup_id: followup_id.clone(),
                message: message.clone(),
                line_annotations: line_annotations.clone(),
                status: QueuedFollowupStatus::Queued,
            }])
        }

        TaskCommand::RemoveQueuedFollowup { followup_id } => {
            let _task = state.check_revision(None)?;
            let existing = state
                .queued_followups
                .iter()
                .find(|f| f.id == *followup_id && f.status == QueuedFollowupStatus::Queued)
                .ok_or_else(|| DeciderError::FollowupNotQueued(followup_id.clone()))?;
            Ok(vec![TaskDomainEvent::TurnQueueUpdated {
                followup_id: followup_id.clone(),
                message: existing.message.clone(),
                line_annotations: existing.line_annotations.clone(),
                status: QueuedFollowupStatus::Cancelled,
            }])
        }

        TaskCommand::DispatchQueuedFollowup { followup_id } => {
            let _task = state.check_revision(None)?;
            let existing = state
                .queued_followups
                .iter()
                .find(|f| f.id == *followup_id && f.status == QueuedFollowupStatus::Queued)
                .ok_or_else(|| DeciderError::FollowupNotQueued(followup_id.clone()))?;
            Ok(vec![TaskDomainEvent::TurnQueueUpdated {
                followup_id: followup_id.clone(),
                message: existing.message.clone(),
                line_annotations: existing.line_annotations.clone(),
                status: QueuedFollowupStatus::Dispatched,
            }])
        }

        TaskCommand::InterruptTurn { turn_id, reason } => {
            let _task = state.check_revision(None)?;
            Ok(vec![TaskDomainEvent::TurnInterrupted {
                turn_id: turn_id.clone(),
                reason: reason.clone(),
            }])
        }

        TaskCommand::CompleteTurn {
            turn_id,
            turn_seq,
            summary,
            candidate_hash,
        } => {
            let _task = state.check_revision(None)?;
            Ok(vec![TaskDomainEvent::TurnCompleted {
                turn_id: turn_id.clone(),
                turn_seq: *turn_seq,
                summary: summary.clone(),
                candidate_hash: candidate_hash.clone(),
            }])
        }

        TaskCommand::CaptureCheckpoint { checkpoint } => {
            let _task = state.check_revision(None)?;
            Ok(vec![TaskDomainEvent::CheckpointCaptured {
                checkpoint: checkpoint.clone(),
            }])
        }

        TaskCommand::RevertCheckpoint {
            expected_revision,
            turn_seq,
        } => {
            let task = state.check_revision(*expected_revision)?;
            let cp = state
                .checkpoints
                .iter()
                .find(|c| c.turn_seq == *turn_seq)
                .ok_or(DeciderError::CheckpointNotFound(*turn_seq))?;
            Ok(vec![TaskDomainEvent::CheckpointReverted {
                turn_seq: cp.turn_seq,
                git_ref: cp.git_ref.clone(),
                tree_hash: cp.tree_hash.clone(),
                revision: task.revision + 1,
            }])
        }

        TaskCommand::SwitchModes {
            expected_revision,
            interaction_mode,
            permission_mode,
        } => {
            let task = state.check_revision(*expected_revision)?;
            if task.spec.effective_checkout_mode() == crate::CheckoutMode::InPlaceLocal
                && *permission_mode != PermissionMode::Supervised
            {
                return Err(DeciderError::InvalidPlan("原目录修改需要逐步审批".into()));
            }
            if task.spec.track == crate::ExecutionTrack::GovernedWorkflow || task.spec.is_research()
            {
                return Err(DeciderError::InvalidPlan(
                    "当前任务的角色与权限已固定，不能在会话中切换".into(),
                ));
            }
            Ok(vec![TaskDomainEvent::ModesChanged {
                interaction_mode: *interaction_mode,
                permission_mode: *permission_mode,
                revision: task.revision + 1,
            }])
        }

        TaskCommand::SwitchProfile {
            expected_revision,
            profile_id,
            handoff_summary,
        } => {
            let task = state.check_revision(*expected_revision)?;
            if task.spec.track == crate::ExecutionTrack::GovernedWorkflow {
                return Err(DeciderError::InvalidPlan(
                    "受治理执行的角色与权限已绑定方案，不能在会话中切换".into(),
                ));
            }
            Ok(vec![TaskDomainEvent::ProfileSwitched {
                profile_id: profile_id.clone(),
                handoff_summary: handoff_summary.clone(),
                revision: task.revision + 1,
            }])
        }

        TaskCommand::AppendAgentDelta {
            run_id,
            turn_id,
            item_id,
            stream_kind,
            delta,
        } => {
            let _task = state.check_revision(None)?;
            Ok(vec![TaskDomainEvent::AgentMessageDelta {
                run_id: run_id.clone(),
                turn_id: turn_id.clone(),
                item_id: item_id.clone(),
                stream_kind: stream_kind.clone(),
                delta: delta.clone(),
            }])
        }

        TaskCommand::CompleteAgentTool {
            run_id,
            turn_id,
            tool_name,
            summary,
            ok,
        } => {
            let _task = state.check_revision(None)?;
            Ok(vec![TaskDomainEvent::AgentToolCompleted {
                run_id: run_id.clone(),
                turn_id: turn_id.clone(),
                tool_name: tool_name.clone(),
                summary: summary.clone(),
                ok: *ok,
            }])
        }

        TaskCommand::UpdateAgentUsage {
            model,
            context_used,
            context_size,
            run_id,
            input_tokens,
            output_tokens,
            cost_usd_micros,
            cost_unknown,
        } => {
            let _task = state.check_revision(None)?;
            Ok(vec![TaskDomainEvent::AgentUsageUpdated {
                model: model.clone(),
                context_used: *context_used,
                context_size: *context_size,
                run_id: run_id.clone(),
                input_tokens: *input_tokens,
                output_tokens: *output_tokens,
                cost_usd_micros: *cost_usd_micros,
                cost_unknown: *cost_unknown,
            }])
        }

        TaskCommand::RecordValidationResult {
            expected_revision,
            result,
            require_delivery_approval,
            delivery_approval_id,
        } => {
            let task = state.check_revision(*expected_revision)?;
            let mut rev = task.revision + 1;
            let mut events = vec![TaskDomainEvent::ValidationCompleted {
                result: result.clone(),
                revision: rev,
            }];
            let needs_approval = result.is_passed()
                && state.review_passes(&result.candidate_hash)
                && !state.has_open_feedback()
                && *require_delivery_approval;
            // 同一候选重复验收保留一张有效审批；候选变更、验收失败及历史重复单均明确过期。
            let mut retained = false;
            for approval in state
                .approvals
                .iter()
                .filter(|a| a.subject_type == "delivery" && a.status == ApprovalStatus::Pending)
            {
                if needs_approval
                    && !retained
                    && approval.subject_id.as_ref() == Some(&result.candidate_hash)
                    && approval.subject_version == result.contract_version.max(1)
                    && approval.expires_at.is_none_or(|expires| expires >= now_ms)
                {
                    retained = true;
                    continue;
                }
                rev += 1;
                events.push(TaskDomainEvent::ApprovalDecided {
                    approval_id: approval.id.clone(),
                    status: ApprovalStatus::Expired,
                    actor: "seevon".into(),
                    note: Some("已由最新验收结果取代".into()),
                    decided_at: now_ms,
                    revision: rev,
                });
            }
            if needs_approval
                && !retained
                && let Some(aid) = delivery_approval_id
            {
                rev += 1;
                events.push(TaskDomainEvent::ApprovalRequested {
                    approval: Approval {
                        id: aid.clone(),
                        task_id: task.id.clone(),
                        subject_type: "delivery".into(),
                        subject_id: Some(result.candidate_hash.clone()),
                        subject_version: result.contract_version.max(1),
                        requested_action: format!(
                            "独立验收已通过（候选哈希 {}），请确认一键交付产物",
                            short_hash(&result.candidate_hash)
                        ),
                        status: ApprovalStatus::Pending,
                        actor: None,
                        decision_note: None,
                        payload_json: None,
                        expires_at: None,
                        created_at: now_ms,
                        decided_at: None,
                    },
                    revision: rev,
                });
            }
            if needs_approval
                && (retained || delivery_approval_id.is_some())
                && task.status != TaskStatus::AwaitingApproval
                && task.status.can_transition_to(TaskStatus::AwaitingApproval)
            {
                rev += 1;
                events.push(TaskDomainEvent::TaskStateChanged {
                    from: task.status,
                    to: TaskStatus::AwaitingApproval,
                    revision: rev,
                    reason: Some("独立验收已通过，等待用户确认交付".into()),
                    resume_target: Some(TaskStatus::Delivering),
                });
            }
            Ok(events)
        }

        TaskCommand::StartDelivery {
            expected_revision,
            candidate_hash,
        } => {
            let task = state.check_revision(*expected_revision)?;
            verify_candidate_gate(state, candidate_hash)?;
            if task.status == TaskStatus::Delivering {
                return Ok(Vec::new());
            }
            ensure_transition(task.status, TaskStatus::Delivering)?;
            Ok(vec![TaskDomainEvent::TaskStateChanged {
                from: task.status,
                to: TaskStatus::Delivering,
                revision: task.revision + 1,
                reason: Some("开始执行幂等交付".into()),
                resume_target: None,
            }])
        }

        TaskCommand::ConfirmDelivery {
            expected_revision,
            candidate_hash,
            artifacts,
            complete_task,
        } => {
            let task = state.check_revision(*expected_revision)?;
            verify_candidate_gate(state, candidate_hash)?;
            let mut rev = task.revision;
            let mut events = Vec::new();
            let mut current_status = task.status;

            if current_status != TaskStatus::Delivering && current_status != TaskStatus::Delivered {
                ensure_transition(current_status, TaskStatus::Delivering)?;
                rev += 1;
                events.push(TaskDomainEvent::TaskStateChanged {
                    from: current_status,
                    to: TaskStatus::Delivering,
                    revision: rev,
                    reason: Some("执行受控交付写入".into()),
                    resume_target: None,
                });
                current_status = TaskStatus::Delivering;
            }

            rev += 1;
            events.push(TaskDomainEvent::DeliveryConfirmed {
                candidate_hash: candidate_hash.clone(),
                artifacts: artifacts.clone(),
                revision: rev,
            });

            if *complete_task && current_status != TaskStatus::Delivered {
                ensure_transition(current_status, TaskStatus::Delivered)?;
                rev += 1;
                events.push(TaskDomainEvent::TaskStateChanged {
                    from: current_status,
                    to: TaskStatus::Delivered,
                    revision: rev,
                    reason: Some("全部指定交付物回执已确认".into()),
                    resume_target: None,
                });
            }
            Ok(events)
        }

        TaskCommand::FailTask {
            expected_revision,
            error,
        } => {
            let task = state.check_revision(*expected_revision)?;
            let mut rev = task.revision + 1;
            let mut events = vec![TaskDomainEvent::AgentFailed {
                error: error.clone(),
                revision: rev,
            }];
            if task.status != TaskStatus::Failed {
                ensure_transition(task.status, TaskStatus::Failed)?;
                rev += 1;
                events.push(TaskDomainEvent::TaskStateChanged {
                    from: task.status,
                    to: TaskStatus::Failed,
                    revision: rev,
                    reason: Some(error.clone()),
                    resume_target: None,
                });
            }
            Ok(events)
        }

        TaskCommand::CancelTask { expected_revision } => {
            let task = state.check_revision(*expected_revision)?;
            if task.status == TaskStatus::Cancelling {
                return Err(DeciderError::InvalidTransition {
                    from: TaskStatus::Cancelling.as_str().into(),
                    to: TaskStatus::Cancelling.as_str().into(),
                });
            }
            let target = [TaskStatus::Cancelled, TaskStatus::Cancelling]
                .into_iter()
                .find(|next| task.status.can_transition_to(*next))
                .ok_or_else(|| DeciderError::InvalidTransition {
                    from: task.status.as_str().into(),
                    to: TaskStatus::Cancelled.as_str().into(),
                })?;
            Ok(vec![TaskDomainEvent::TaskStateChanged {
                from: task.status,
                to: target,
                revision: task.revision + 1,
                reason: Some("用户请求取消任务".into()),
                resume_target: None,
            }])
        }

        TaskCommand::CompleteCancellation { expected_revision } => {
            let task = state.check_revision(*expected_revision)?;
            if task.status == TaskStatus::Cancelled {
                return Ok(Vec::new());
            }
            ensure_transition(task.status, TaskStatus::Cancelled)?;
            Ok(vec![TaskDomainEvent::TaskStateChanged {
                from: task.status,
                to: TaskStatus::Cancelled,
                revision: task.revision + 1,
                reason: Some("已完成进程组清扫与工作区租约释放".into()),
                resume_target: None,
            }])
        }

        TaskCommand::RetryTask { expected_revision } => {
            let task = state.check_revision(*expected_revision)?;
            ensure_transition(task.status, TaskStatus::Queued)?;
            Ok(vec![TaskDomainEvent::TaskStateChanged {
                from: task.status,
                to: TaskStatus::Queued,
                revision: task.revision + 1,
                reason: Some("创建新 Attempt 重新入队执行".into()),
                resume_target: None,
            }])
        }
    }
}

/// 纯函数状态折叠（Projector 内存态规约：重放事件序列必定收敛至一致的 `TaskAggregate`）。
pub fn apply(state: &mut TaskAggregate, event: &TaskDomainEvent, timestamp: i64) {
    match event {
        TaskDomainEvent::Workflow { change } => {
            use crate::WorkflowChange as C;
            match change {
                C::Request { request } => state
                    .workflow
                    .retain(|e| !matches!(e,C::Request{request:old} if old.id==request.id)),
                C::Attempt { record } => {
                    state
                        .workflow
                        .retain(|e| !matches!(e,C::Attempt{record:old} if old.id==record.id));
                    if record.finished_at.is_some() {
                        for e in &mut state.workflow {
                            if let C::Request { request: r } = e
                                && r.attempt_id == record.id
                                && r.status != "delivered"
                            {
                                r.status = "expired".into();
                            }
                        }
                    }
                }
                C::PlanRequest {
                    dynamic,
                    allowed_paths,
                    criteria,
                    ..
                } => {
                    state.latest_validation = None;
                    state.proposed_plan = None;
                    if let Some(task) = &mut state.task {
                        task.plan = None;
                        task.spec.track = crate::ExecutionTrack::GovernedWorkflow;
                        if let Some(paths) = allowed_paths {
                            task.spec.execution.allowed_paths = paths.clone();
                        }
                        if let Some(acceptance) = criteria {
                            task.spec.acceptance_criteria = acceptance.clone();
                        }
                        task.spec.workflow_id = if *dynamic {
                            "dynamic-v1"
                        } else {
                            "parallel-fullstack-v1"
                        }
                        .into();
                        task.spec.approval.plan_required = true;
                        task.spec.approval.delivery_required = true;
                    }
                }
                C::Feedback { .. } | C::Retry { .. } | C::CandidateSelected { .. } => {
                    state.latest_validation = None
                }
                _ => {}
            }
            state.workflow.push(change.clone());
        }
        TaskDomainEvent::TaskCreated { task } => {
            state.task = Some(task.clone());
        }
        TaskDomainEvent::TaskDraftUpdated {
            title,
            spec,
            status,
            revision,
        } => {
            if let Some(ref mut task) = state.task {
                task.title = title.clone();
                task.objective = spec.objective.clone();
                task.spec = spec.clone();
                task.status = *status;
                task.revision = *revision;
                task.updated_at = timestamp;
            }
        }
        TaskDomainEvent::TaskStateChanged {
            to,
            revision,
            resume_target,
            ..
        } => {
            if let Some(ref mut task) = state.task {
                task.status = *to;
                task.revision = *revision;
                task.updated_at = timestamp;
            }
            if *to == TaskStatus::Queued && state.requires_review() {
                state.latest_validation = None;
            }
            if *to == TaskStatus::Queued || to.is_terminal() {
                for e in &mut state.workflow {
                    if let crate::WorkflowChange::Request { request } = e
                        && request.status != "delivered"
                    {
                        request.status = "expired".into();
                    }
                }
                state.pending_questions.clear();
            }
            if resume_target.is_some() {
                state.resume_target_status = *resume_target;
            } else if *to != TaskStatus::NeedsInput
                && *to != TaskStatus::AwaitingApproval
                && *to != TaskStatus::Paused
            {
                state.resume_target_status = None;
            }
        }
        TaskDomainEvent::ContextCaptured { snapshot, revision } => {
            state.context_snapshot = Some(snapshot.clone());
            if state.candidate_hash.is_none() {
                state.candidate_hash = snapshot.base_commit.clone();
            }
            if let Some(ref mut task) = state.task {
                task.revision = *revision;
                task.updated_at = timestamp;
            }
        }
        TaskDomainEvent::PlanProposed { proposed, revision } => {
            state.proposed_plan = Some(proposed.clone());
            if let Some(ref mut task) = state.task {
                task.revision = *revision;
                task.updated_at = timestamp;
            }
        }
        TaskDomainEvent::PlanCreated { plan, revision } => {
            if let Some(ref mut task) = state.task {
                task.plan = Some(plan.clone());
                task.revision = *revision;
                task.updated_at = timestamp;
            }
        }
        TaskDomainEvent::ApprovalRequested { approval, revision } => {
            state.approvals.retain(|a| a.id != approval.id);
            state.approvals.insert(0, approval.clone());
            if let Some(ref mut task) = state.task {
                task.revision = *revision;
                task.updated_at = timestamp;
            }
        }
        TaskDomainEvent::ApprovalDecided {
            approval_id,
            status,
            actor,
            note,
            decided_at,
            revision,
        } => {
            if let Some(existing) = state.approvals.iter_mut().find(|a| a.id == *approval_id) {
                existing.status = *status;
                existing.actor = Some(actor.clone());
                existing.decision_note = note.clone();
                existing.decided_at = Some(*decided_at);
            }
            if let Some(ref mut task) = state.task {
                task.revision = *revision;
                task.updated_at = timestamp;
            }
        }
        TaskDomainEvent::InputRequested {
            questions,
            revision,
            ..
        } => {
            state.pending_questions = questions.clone();
            if let Some(ref mut task) = state.task {
                task.revision = *revision;
                task.updated_at = timestamp;
            }
        }
        TaskDomainEvent::InputProvided { revision, .. } => {
            state.pending_questions.clear();
            if let Some(ref mut task) = state.task {
                task.revision = *revision;
                task.updated_at = timestamp;
            }
        }
        TaskDomainEvent::TurnStarted {
            run_id,
            turn_id,
            turn_seq,
            ..
        } => {
            state.active_run_id = Some(run_id.clone());
            state.active_turn_id = Some(turn_id.clone());
            state.active_turn_seq = *turn_seq;
        }
        TaskDomainEvent::TurnSteered { .. } => {}
        TaskDomainEvent::TurnQueued { followup } => {
            state.queued_followups.push(followup.clone());
        }
        TaskDomainEvent::TurnQueueUpdated {
            followup_id,
            message,
            line_annotations,
            status,
        } => {
            if let Some(f) = state
                .queued_followups
                .iter_mut()
                .find(|x| x.id == *followup_id)
            {
                f.message = message.clone();
                f.line_annotations = line_annotations.clone();
                f.status = *status;
                f.updated_at = timestamp;
            }
        }
        TaskDomainEvent::TurnInterrupted { turn_id, .. } => {
            if state.active_turn_id.as_deref() == Some(turn_id.as_str()) {
                state.active_turn_id = None;
            }
        }
        TaskDomainEvent::TurnCompleted {
            turn_id,
            candidate_hash,
            ..
        } => {
            if state.active_turn_id.as_deref() == Some(turn_id.as_str()) {
                state.active_turn_id = None;
            }
            if let Some(hash) = candidate_hash {
                state.candidate_hash = Some(hash.clone());
            }
        }
        TaskDomainEvent::CheckpointCaptured { checkpoint } => {
            state.candidate_hash = Some(checkpoint.tree_hash.clone());
            state
                .checkpoints
                .retain(|c| c.turn_seq != checkpoint.turn_seq);
            state.checkpoints.push(checkpoint.clone());
            state.checkpoints.sort_by_key(|c| c.turn_seq);
        }
        TaskDomainEvent::CheckpointReverted {
            tree_hash,
            revision,
            ..
        } => {
            state.candidate_hash = Some(tree_hash.clone());
            if state.requires_review() {
                state.latest_validation = None;
                state.workflow.push(crate::WorkflowChange::Invalidated {
                    reason: "检查点已回退，需重新审查".into(),
                });
            }
            if let Some(ref mut task) = state.task {
                task.revision = *revision;
                task.updated_at = timestamp;
            }
        }
        TaskDomainEvent::ModesChanged {
            interaction_mode,
            permission_mode,
            revision,
        } => {
            if let Some(ref mut task) = state.task {
                task.spec.interaction_mode = *interaction_mode;
                task.spec.permission_mode = *permission_mode;
                task.revision = *revision;
                task.updated_at = timestamp;
            }
        }
        TaskDomainEvent::ProfileSwitched {
            profile_id,
            revision,
            ..
        } => {
            if let Some(ref mut task) = state.task {
                task.spec.default_profile_id = Some(profile_id.clone());
                task.revision = *revision;
                task.updated_at = timestamp;
            }
        }
        TaskDomainEvent::AgentMessageDelta { .. }
        | TaskDomainEvent::AgentToolCompleted { .. }
        | TaskDomainEvent::AgentUsageUpdated { .. } => {}
        TaskDomainEvent::AgentFailed { revision, .. } => {
            state.active_turn_id = None;
            if let Some(ref mut task) = state.task {
                task.revision = *revision;
                task.updated_at = timestamp;
            }
        }
        TaskDomainEvent::ValidationCompleted { result, revision } => {
            state.candidate_hash = Some(result.candidate_hash.clone());
            state.latest_validation = Some(result.clone());
            if let Some(ref mut task) = state.task {
                task.revision = *revision;
                task.updated_at = timestamp;
            }
        }
        TaskDomainEvent::DeliveryConfirmed {
            artifacts,
            revision,
            ..
        } => {
            for a in artifacts {
                state.artifacts.retain(|existing| existing.id != a.id);
                state.artifacts.insert(0, a.clone());
            }
            if let Some(ref mut task) = state.task {
                task.revision = *revision;
                task.updated_at = timestamp;
            }
        }
    }
}

fn ensure_transition(from: TaskStatus, to: TaskStatus) -> Result<(), DeciderError> {
    if !from.can_transition_to(to) {
        return Err(DeciderError::InvalidTransition {
            from: from.as_str().into(),
            to: to.as_str().into(),
        });
    }
    Ok(())
}

fn verify_candidate_gate(state: &TaskAggregate, requested_hash: &str) -> Result<(), DeciderError> {
    if requested_hash.trim().is_empty() {
        return Err(DeciderError::UnverifiedCandidate(
            "交付候选哈希不能为空".into(),
        ));
    }
    if let Some(ref active_hash) = state.candidate_hash
        && active_hash != requested_hash
    {
        return Err(DeciderError::UnverifiedCandidate(format!(
            "工作区最新候选哈希（{}）已偏离提交交付的哈希（{}），必须重新执行独立验收",
            short_hash(active_hash),
            short_hash(requested_hash)
        )));
    }
    let Some(ref val) = state.latest_validation else {
        return Err(DeciderError::UnverifiedCandidate(
            "尚未完成 D-10 非 Agent 独立验收，禁止交付".into(),
        ));
    };
    if !val.is_fresh_for(requested_hash) || !state.is_candidate_verified() {
        return Err(DeciderError::UnverifiedCandidate(
            "D-10 独立验收未通过或验收后发生了新代码变更，禁止跳过重验直接交付".into(),
        ));
    }
    Ok(())
}

fn short_hash(hash: &str) -> &str {
    &hash[..hash.len().min(8)]
}

pub fn derive_title(objective: &str) -> String {
    let first = objective.lines().next().unwrap_or(objective).trim();
    match first.char_indices().nth(48) {
        Some((idx, _)) => format!("{}…", &first[..idx]),
        None => first.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ArtifactKind, ValidationCheckResult, synthesize_fast_thread_plan};

    fn run_cmd(
        state: &mut TaskAggregate,
        cmd: TaskCommand,
        ts: i64,
    ) -> Result<Vec<TaskDomainEvent>, DeciderError> {
        let events = decide(state, &cmd, ts)?;
        for ev in &events {
            apply(state, ev, ts);
        }
        Ok(events)
    }

    #[test]
    fn automatic_tasks_cannot_skip_external_or_in_place_approvals() {
        for checkout in [
            crate::CheckoutMode::InPlaceLocal,
            crate::CheckoutMode::IsolatedWorktree,
        ] {
            let mut spec = TaskSpec {
                objective: "local test".into(),
                checkout_mode: checkout,
                permission_mode: PermissionMode::Auto,
                ..Default::default()
            };
            spec.execution.workspace_path = Some("project".into());
            spec.approval.delivery_required = false;
            if checkout == crate::CheckoutMode::IsolatedWorktree {
                spec.deliverables = vec![crate::DeliverableKind::MergeRequest];
            }
            let mut state = TaskAggregate::default();
            run_cmd(
                &mut state,
                TaskCommand::CreateTask {
                    id: "task".into(),
                    title: String::new(),
                    spec,
                    submit: true,
                },
                1,
            )
            .unwrap();
            let task = state.task.as_ref().unwrap();
            assert!(task.spec.approval.delivery_required);
            if checkout == crate::CheckoutMode::InPlaceLocal {
                assert_eq!(task.spec.permission_mode, PermissionMode::Supervised);
                assert!(
                    run_cmd(
                        &mut state,
                        TaskCommand::SwitchModes {
                            expected_revision: None,
                            interaction_mode: InteractionMode::Build,
                            permission_mode: PermissionMode::Auto
                        },
                        2
                    )
                    .is_err()
                );
            }
        }
    }

    #[test]
    fn fast_thread_lifecycle_enforces_d10_freshness_and_checkpoint_invalidation() {
        let mut agg = TaskAggregate::default();
        let spec = TaskSpec {
            objective: "给登录接口增加滑动窗口限流并补充单测".into(),
            ..Default::default()
        };
        run_cmd(
            &mut agg,
            TaskCommand::CreateTask {
                id: "task-1".into(),
                title: String::new(),
                spec: spec.clone(),
                submit: true,
            },
            100,
        )
        .unwrap();
        assert_eq!(agg.task.as_ref().unwrap().status, TaskStatus::Queued);

        // QUEUED -> CONTEXTUALIZING -> PLANNING -> RUNNING (无前置方案审批阻塞)
        run_cmd(
            &mut agg,
            TaskCommand::TransitionStatus {
                expected_revision: None,
                next_status: TaskStatus::Contextualizing,
                reason: None,
            },
            110,
        )
        .unwrap();
        run_cmd(
            &mut agg,
            TaskCommand::TransitionStatus {
                expected_revision: None,
                next_status: TaskStatus::Planning,
                reason: None,
            },
            120,
        )
        .unwrap();
        let plan = synthesize_fast_thread_plan(&spec, 1);
        run_cmd(
            &mut agg,
            TaskCommand::CreatePlan {
                expected_revision: None,
                plan,
                approval_id: None,
            },
            125,
        )
        .unwrap();
        run_cmd(
            &mut agg,
            TaskCommand::TransitionStatus {
                expected_revision: None,
                next_status: TaskStatus::Running,
                reason: None,
            },
            130,
        )
        .unwrap();

        // 启动第 1 轮 + 实时 Steer + 排队追问 + 检查点捕获
        run_cmd(
            &mut agg,
            TaskCommand::StartTurn {
                run_id: "run-1".into(),
                turn_id: "turn-1".into(),
                turn_seq: 1,
                prompt: spec.objective.clone(),
                profile_id: Some("codex-default".into()),
            },
            140,
        )
        .unwrap();
        run_cmd(
            &mut agg,
            TaskCommand::SteerTurn {
                turn_id: "turn-1".into(),
                message: "限流阈值改为按租户可配置".into(),
                line_annotations: vec![],
            },
            145,
        )
        .unwrap();
        run_cmd(
            &mut agg,
            TaskCommand::QueueFollowup {
                followup_id: "q-1".into(),
                message: "补充边界并发测试".into(),
                line_annotations: vec![],
            },
            148,
        )
        .unwrap();
        assert_eq!(agg.queued_followups.len(), 1);

        run_cmd(
            &mut agg,
            TaskCommand::CaptureCheckpoint {
                checkpoint: TaskCheckpoint {
                    task_id: "task-1".into(),
                    turn_seq: 1,
                    git_ref: "refs/seevon/checkpoints/task-1/turn/1".into(),
                    commit_hash: "c1111111".into(),
                    tree_hash: "tree-turn-1".into(),
                    summary: "Turn 1 完成".into(),
                    files_changed: 3,
                    created_at: 160,
                },
            },
            160,
        )
        .unwrap();

        // VAL-01：未经 VERIFYING / 独立验收，严禁开始交付或进入 DELIVERED
        assert!(matches!(
            run_cmd(
                &mut agg,
                TaskCommand::StartDelivery {
                    expected_revision: None,
                    candidate_hash: "tree-turn-1".into(),
                },
                165,
            ),
            Err(DeciderError::UnverifiedCandidate(_))
        ));

        run_cmd(
            &mut agg,
            TaskCommand::TransitionStatus {
                expected_revision: None,
                next_status: TaskStatus::Verifying,
                reason: None,
            },
            170,
        )
        .unwrap();

        // 记录通过的 D-10 独立验收（绑定 tree-turn-1）
        run_cmd(
            &mut agg,
            TaskCommand::RecordValidationResult {
                expected_revision: None,
                result: ValidationResult {
                    contract_version: 1,
                    candidate_hash: "tree-turn-1".into(),
                    evidence_hash: "sha256:ok".into(),
                    validated_at: 180,
                    checks: vec![ValidationCheckResult {
                        check_id: "cargo-test".into(),
                        passed: true,
                        required: true,
                        summary: "12 passed".into(),
                        exit_code: Some(0),
                        duration_ms: 420,
                        ..Default::default()
                    }],
                },
                require_delivery_approval: false,
                delivery_approval_id: None,
            },
            180,
        )
        .unwrap();
        assert!(agg.is_candidate_verified());

        // 若随后又产生新检查点（tree-turn-2），旧验收结果立即失效，阻止未重验交付！
        run_cmd(
            &mut agg,
            TaskCommand::CaptureCheckpoint {
                checkpoint: TaskCheckpoint {
                    task_id: "task-1".into(),
                    turn_seq: 2,
                    git_ref: "refs/seevon/checkpoints/task-1/turn/2".into(),
                    commit_hash: "c2222222".into(),
                    tree_hash: "tree-turn-2".into(),
                    summary: "Turn 2 临时修改".into(),
                    files_changed: 1,
                    created_at: 190,
                },
            },
            190,
        )
        .unwrap();
        assert!(!agg.is_candidate_verified());
        assert!(matches!(
            run_cmd(
                &mut agg,
                TaskCommand::ConfirmDelivery {
                    expected_revision: None,
                    candidate_hash: "tree-turn-2".into(),
                    artifacts: vec![],
                    complete_task: true,
                },
                195,
            ),
            Err(DeciderError::UnverifiedCandidate(_))
        ));

        // 一键回退至 Turn 1 检查点（tree-turn-1），候选哈希恢复匹配已验证快照，可安全确认交付！
        run_cmd(
            &mut agg,
            TaskCommand::RevertCheckpoint {
                expected_revision: None,
                turn_seq: 1,
            },
            200,
        )
        .unwrap();
        assert!(agg.is_candidate_verified());

        run_cmd(
            &mut agg,
            TaskCommand::ConfirmDelivery {
                expected_revision: None,
                candidate_hash: "tree-turn-1".into(),
                artifacts: vec![Artifact {
                    id: "art-1".into(),
                    task_id: "task-1".into(),
                    kind: ArtifactKind::Patch,
                    title: "登录限流补丁".into(),
                    summary: "3 files changed".into(),
                    storage_ref: Some("artifacts/task-1/patch.diff".into()),
                    external_url: None,
                    candidate_hash: Some("tree-turn-1".into()),
                    idempotency_key: Some("idem-1".into()),
                    receipt_json: None,
                    verified: true,
                    created_at: 210,
                }],
                complete_task: true,
            },
            210,
        )
        .unwrap();
        assert_eq!(agg.task.as_ref().unwrap().status, TaskStatus::Delivered);
        assert_eq!(agg.artifacts.len(), 1);
    }

    #[test]
    fn duplicate_approval_decision_is_idempotent() {
        let mut state = TaskAggregate::default();
        let spec = TaskSpec {
            objective: "审批幂等测试".into(),
            approval: crate::TaskApprovalPolicy {
                plan_required: false,
                delivery_required: false,
            },
            ..Default::default()
        };
        run_cmd(
            &mut state,
            TaskCommand::CreateTask {
                id: "task-idempotent".into(),
                title: "审批幂等".into(),
                spec,
                submit: true,
            },
            100,
        )
        .unwrap();
        run_cmd(
            &mut state,
            TaskCommand::TransitionStatus {
                expected_revision: None,
                next_status: TaskStatus::Contextualizing,
                reason: None,
            },
            105,
        )
        .unwrap();
        run_cmd(
            &mut state,
            TaskCommand::TransitionStatus {
                expected_revision: None,
                next_status: TaskStatus::Planning,
                reason: None,
            },
            106,
        )
        .unwrap();
        run_cmd(
            &mut state,
            TaskCommand::RequestApproval {
                expected_revision: None,
                approval: Approval {
                    id: "approval-idempotent".into(),
                    task_id: "task-idempotent".into(),
                    subject_type: "tool_permission".into(),
                    subject_id: None,
                    subject_version: 1,
                    requested_action: "执行一次受控操作".into(),
                    status: ApprovalStatus::Pending,
                    actor: None,
                    decision_note: None,
                    payload_json: None,
                    expires_at: None,
                    created_at: 110,
                    decided_at: None,
                },
            },
            110,
        )
        .unwrap();
        run_cmd(
            &mut state,
            TaskCommand::DecideApproval {
                expected_revision: None,
                approval_id: "approval-idempotent".into(),
                subject_version: Some(1),
                approved: true,
                actor: "first-user".into(),
                note: Some("确认".into()),
            },
            120,
        )
        .unwrap();
        let revision = state.task.as_ref().unwrap().revision;
        let events = run_cmd(
            &mut state,
            TaskCommand::DecideApproval {
                expected_revision: Some(revision - 1),
                approval_id: "approval-idempotent".into(),
                subject_version: Some(1),
                approved: true,
                actor: "second-user".into(),
                note: Some("重复确认".into()),
            },
            130,
        )
        .unwrap();
        assert!(events.is_empty());
        assert_eq!(state.task.as_ref().unwrap().revision, revision);
        assert_eq!(state.approvals[0].actor.as_deref(), Some("first-user"));
        assert!(
            run_cmd(
                &mut state,
                TaskCommand::DecideApproval {
                    expected_revision: None,
                    approval_id: "approval-idempotent".into(),
                    subject_version: Some(1),
                    approved: false,
                    actor: "second-user".into(),
                    note: None,
                },
                140,
            )
            .is_err()
        );
    }

    #[test]
    fn enforces_approval_version_and_expiry_binding() {
        let mut agg = TaskAggregate::default();
        run_cmd(
            &mut agg,
            TaskCommand::CreateTask {
                id: "task-gov".into(),
                title: "治理轨审批绑定测试".into(),
                spec: TaskSpec {
                    objective: "重构权限中心".into(),
                    ..Default::default()
                },
                submit: true,
            },
            100,
        )
        .unwrap();
        run_cmd(
            &mut agg,
            TaskCommand::TransitionStatus {
                expected_revision: None,
                next_status: TaskStatus::Contextualizing,
                reason: None,
            },
            110,
        )
        .unwrap();
        run_cmd(
            &mut agg,
            TaskCommand::TransitionStatus {
                expected_revision: None,
                next_status: TaskStatus::Planning,
                reason: None,
            },
            120,
        )
        .unwrap();
        run_cmd(
            &mut agg,
            TaskCommand::RequestApproval {
                expected_revision: None,
                approval: Approval {
                    id: "ap-1".into(),
                    task_id: "task-gov".into(),
                    subject_type: "plan".into(),
                    subject_id: Some("plan-v2".into()),
                    subject_version: 2,
                    requested_action: "批准方案 v2".into(),
                    status: ApprovalStatus::Pending,
                    actor: None,
                    decision_note: None,
                    payload_json: None,
                    expires_at: Some(500),
                    created_at: 130,
                    decided_at: None,
                },
            },
            130,
        )
        .unwrap();

        // 版本不匹配必须拒绝
        assert_eq!(
            decide(
                &agg,
                &TaskCommand::DecideApproval {
                    expected_revision: None,
                    approval_id: "ap-1".into(),
                    subject_version: Some(1),
                    approved: true,
                    actor: "lead".into(),
                    note: None,
                },
                200,
            ),
            Err(DeciderError::ApprovalVersionMismatch {
                expected: 2,
                submitted: 1,
            })
        );

        // 过期审批必须拒绝
        assert_eq!(
            decide(
                &agg,
                &TaskCommand::DecideApproval {
                    expected_revision: None,
                    approval_id: "ap-1".into(),
                    subject_version: Some(2),
                    approved: true,
                    actor: "lead".into(),
                    note: None,
                },
                600,
            ),
            Err(DeciderError::ApprovalExpired)
        );
    }

    #[test]
    fn queue_followup_during_delivering_uses_clear_state_error_not_plan_error() {
        let mut agg = TaskAggregate::default();
        let spec = TaskSpec {
            objective: "修复导出".into(),
            ..Default::default()
        };
        let evs = decide(
            &agg,
            &TaskCommand::CreateTask {
                id: "t-deliv".into(),
                title: "导出修复".into(),
                spec,
                submit: true,
            },
            100,
        )
        .unwrap();
        for ev in &evs {
            crate::apply_task_event(&mut agg, ev, 100);
        }
        agg.task.as_mut().unwrap().status = TaskStatus::Delivering;
        let err = decide(
            &agg,
            &TaskCommand::QueueFollowup {
                followup_id: "f1".into(),
                message: "追问".into(),
                line_annotations: vec![],
            },
            200,
        )
        .unwrap_err();
        assert!(matches!(err, DeciderError::InvalidState(_)));
        assert!(!err.to_string().contains("计划 DAG"));
    }
}
