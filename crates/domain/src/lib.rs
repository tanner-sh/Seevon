//! Seevon 核心领域模型（无外部框架或数据库依赖）。
//!
//! 承载任务生命周期状态机、Plan/DAG 校验、Provider 合规策略与类型化对象关联。

pub mod link;
pub mod plan;
pub mod policy;
pub mod task;
pub mod workflow;

pub use link::{LinkRelation, ObjectKind, ObjectLink};
pub use plan::{DagValidationError, Plan, PlanNode, RoleKind, validate_dag};
pub use policy::{AuthKind, ComplianceScope, PolicyDecision, ProviderCompliancePolicy, ProviderType, default_provider_policies};
pub use task::{
    AgentProfile, Approval, ApprovalStatus, Artifact, ArtifactKind, DeliverableKind, Task,
    TaskApprovalPolicy, TaskExecutionConfig, TaskSource, TaskSourceKind, TaskSpec, TaskStatus,
    ValidationCheckResult, ValidationResult,
};
pub use workflow::{WorkflowStepTemplate, WorkflowTemplate, builtin_workflow_templates};
