use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::{Plan, ProviderType};

/// 自主任务生命周期状态（PRD §6.1）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TaskStatus {
    Draft,
    Queued,
    Contextualizing,
    NeedsInput,
    Planning,
    AwaitingApproval,
    Running,
    Verifying,
    Delivering,
    Paused,
    Cancelling,
    Delivered,
    Failed,
    Cancelled,
}

impl TaskStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "DRAFT",
            Self::Queued => "QUEUED",
            Self::Contextualizing => "CONTEXTUALIZING",
            Self::NeedsInput => "NEEDS_INPUT",
            Self::Planning => "PLANNING",
            Self::AwaitingApproval => "AWAITING_APPROVAL",
            Self::Running => "RUNNING",
            Self::Verifying => "VERIFYING",
            Self::Delivering => "DELIVERING",
            Self::Paused => "PAUSED",
            Self::Cancelling => "CANCELLING",
            Self::Delivered => "DELIVERED",
            Self::Failed => "FAILED",
            Self::Cancelled => "CANCELLED",
        }
    }

    /// 是否需要用户立即关注（Today 页“需要关注”派生口径，PRD §4.2）。
    pub fn needs_attention(self) -> bool {
        matches!(self, Self::AwaitingApproval | Self::NeedsInput | Self::Verifying | Self::Failed)
    }

    /// 校验状态转移是否符合生命周期规范（PRD §6.1 / VAL-01：禁止从 RUNNING 跳过 VERIFYING 直接进入 DELIVERED）。
    pub fn can_transition_to(self, next: Self) -> bool {
        use TaskStatus::*;
        match (self, next) {
            (Draft, Queued | Cancelled) => true,
            (Queued, Contextualizing | Cancelling | Cancelled | Failed) => true,
            (Contextualizing, NeedsInput | Planning | Paused | Cancelling | Failed) => true,
            (NeedsInput, Contextualizing | Planning | Cancelling | Cancelled) => true,
            (Planning, AwaitingApproval | NeedsInput | Paused | Cancelling | Failed) => true,
            (AwaitingApproval, Running | Planning | Delivering | Cancelling | Cancelled) => true,
            (Running, Verifying | NeedsInput | AwaitingApproval | Paused | Cancelling | Failed) => true,
            (Verifying, Delivering | AwaitingApproval | Running | Failed | Cancelling) => true,
            (Delivering, Delivered | Failed | Cancelling) => true,
            (Paused, Contextualizing | Planning | Running | Verifying | Cancelling | Cancelled) => true,
            (Cancelling, Cancelled | Failed) => true,
            // 终态只能通过显式重试回到 Queued
            (Failed | Cancelled, Queued) => true,
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TaskSourceKind {
    #[default]
    Manual,
    TodoDelegation,
    DocDelegation,
    Jira,
    Gitlab,
    ApiWebhook,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskSource {
    pub kind: TaskSourceKind,
    pub ref_id: Option<String>,
    pub ref_title: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliverableKind {
    Patch,
    TestReport,
    MergeRequest,
    Document,
    Summary,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskApprovalPolicy {
    pub plan_required: bool,
    pub delivery_required: bool,
}

impl Default for TaskApprovalPolicy {
    fn default() -> Self {
        Self { plan_required: true, delivery_required: true }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskExecutionConfig {
    pub runtime: String,
    pub workspace_path: Option<String>,
    pub repository_ref: Option<String>,
    pub target_branch: Option<String>,
    pub max_parallel_nodes: u32,
    pub max_duration_seconds: u64,
    pub max_repair_attempts: u32,
}

impl Default for TaskExecutionConfig {
    fn default() -> Self {
        Self {
            runtime: "local".into(),
            workspace_path: None,
            repository_ref: None,
            target_branch: None,
            max_parallel_nodes: 2,
            max_duration_seconds: 3600,
            max_repair_attempts: 2,
        }
    }
}

/// 统一任务输入规范（PRD §14.2）。所有来源入口统一转换为 TaskSpec。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskSpec {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub source: TaskSource,
    pub objective: String,
    pub project_id: Option<String>,
    pub workflow_id: String,
    #[serde(default)]
    pub role_profiles: HashMap<String, String>,
    #[serde(default)]
    pub acceptance_criteria: Vec<String>,
    #[serde(default)]
    pub context_refs: Vec<String>,
    #[serde(default)]
    pub approval: TaskApprovalPolicy,
    #[serde(default)]
    pub execution: TaskExecutionConfig,
    #[serde(default)]
    pub deliverables: Vec<DeliverableKind>,
}

fn default_schema_version() -> u32 {
    1
}

/// 持久化自主任务对象。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    pub id: String,
    pub title: String,
    pub objective: String,
    pub status: TaskStatus,
    pub revision: u32,
    pub spec: TaskSpec,
    pub plan: Option<Plan>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalStatus {
    Pending,
    Approved,
    Rejected,
    Expired,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Approval {
    pub id: String,
    pub task_id: String,
    pub subject_type: String,
    pub subject_version: u32,
    pub requested_action: String,
    pub status: ApprovalStatus,
    pub decision_note: Option<String>,
    pub created_at: i64,
    pub decided_at: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind {
    Patch,
    MergeRequest,
    Document,
    TestReport,
    Summary,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Artifact {
    pub id: String,
    pub task_id: String,
    pub kind: ArtifactKind,
    pub title: String,
    pub summary: String,
    pub storage_ref: Option<String>,
    pub external_url: Option<String>,
    pub verified: bool,
    pub created_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ValidationCheckResult {
    pub check_id: String,
    pub passed: bool,
    pub required: bool,
    pub summary: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ValidationResult {
    pub contract_version: u32,
    pub candidate_hash: String,
    pub checks: Vec<ValidationCheckResult>,
}

impl ValidationResult {
    /// 所有必填检查均通过时才视为验收通过（PRD §12 / VAL-01）。
    pub fn is_passed(&self) -> bool {
        !self.checks.is_empty() && self.checks.iter().filter(|c| c.required).all(|c| c.passed)
    }
}

/// 用户或项目配置的 Agent Profile（不包含明文密钥，仅保存引用与能力配置）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentProfile {
    pub id: String,
    pub name: String,
    pub provider_type: ProviderType,
    pub role_default: Option<String>,
    pub model: Option<String>,
    pub executable_path: Option<String>,
    pub enabled: bool,
    pub updated_at: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forbids_skipping_verification_to_delivered() {
        assert!(!TaskStatus::Running.can_transition_to(TaskStatus::Delivered));
        assert!(TaskStatus::Running.can_transition_to(TaskStatus::Verifying));
        assert!(TaskStatus::Verifying.can_transition_to(TaskStatus::Delivering));
        assert!(TaskStatus::Delivering.can_transition_to(TaskStatus::Delivered));
    }

    #[test]
    fn validation_requires_all_mandatory_checks() {
        let failing = ValidationResult {
            contract_version: 1,
            candidate_hash: "abc".into(),
            checks: vec![
                ValidationCheckResult { check_id: "build".into(), passed: true, required: true, summary: "ok".into() },
                ValidationCheckResult { check_id: "test".into(), passed: false, required: true, summary: "failed".into() },
            ],
        };
        assert!(!failing.is_passed());

        let passing = ValidationResult {
            contract_version: 1,
            candidate_hash: "abc".into(),
            checks: vec![
                ValidationCheckResult { check_id: "build".into(), passed: true, required: true, summary: "ok".into() },
                ValidationCheckResult { check_id: "lint".into(), passed: false, required: false, summary: "warn".into() },
            ],
        };
        assert!(passing.is_passed());
    }
}
