//! Seevon 核心领域模型（无外部框架、异步运行时或数据库依赖）。
//!
//! 承载任务生命周期状态机、单内核双轨编排规约、纯函数事件溯源 `Decider`、Plan/DAG 校验、Provider 合规策略与类型化对象关联。

pub mod coordination;
pub use coordination::{NodeRequest, TaskGroupMember, TaskGroupView, WorkflowChange};
pub mod decider;
pub mod link;
pub mod plan;
pub mod policy;
pub mod task;
pub mod workflow;

pub use decider::{
    DeciderError, EVENT_SCHEMA_VERSION, TaskAggregate, TaskCommand, TaskDomainEvent,
    TaskEventEnvelope, apply as apply_task_event, decide as decide_task_command, derive_title,
};
pub use link::{LinkRelation, ObjectKind, ObjectLink};
pub use plan::{
    DEFAULT_MAX_DEPTH, DEFAULT_MAX_NODES, DagValidationError, Plan, PlanNode, RoleKind,
    synthesize_fast_thread_plan, validate_dag,
};
pub use policy::{
    AuthKind, ComplianceCheckReport, ComplianceCheckpoint, ComplianceScope, PolicyDecision,
    ProviderCompliancePolicy, ProviderType, default_provider_policies,
};
pub use task::{
    AcceptanceCheckKind, AcceptanceCheckSpec, AcceptanceContract, AgentProfile, Approval,
    ApprovalStatus, Artifact, ArtifactKind, CURRENT_TASK_SPEC_VERSION, CheckoutMode,
    ContextSnapshot, ContextSnapshotItem, DeliverableKind, ExecutionTrack, InteractionMode,
    LineAnnotation, NodeAttempt, PermissionMode, ProposedPlan, QueuedFollowup,
    QueuedFollowupStatus, Task, TaskApprovalPolicy, TaskCheckpoint, TaskExecutionConfig,
    TaskSource, TaskSourceKind, TaskSpec, TaskStatus, UserQuestion, UserQuestionOption,
    ValidationCheckResult, ValidationResult, WorkflowRun, WorkspaceLease,
};
pub use workflow::{WorkflowStepTemplate, WorkflowTemplate, builtin_workflow_templates};
