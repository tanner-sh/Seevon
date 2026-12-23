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

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "DRAFT" => Some(Self::Draft),
            "QUEUED" => Some(Self::Queued),
            "CONTEXTUALIZING" => Some(Self::Contextualizing),
            "NEEDS_INPUT" => Some(Self::NeedsInput),
            "PLANNING" => Some(Self::Planning),
            "AWAITING_APPROVAL" => Some(Self::AwaitingApproval),
            "RUNNING" => Some(Self::Running),
            "VERIFYING" => Some(Self::Verifying),
            "DELIVERING" => Some(Self::Delivering),
            "PAUSED" => Some(Self::Paused),
            "CANCELLING" => Some(Self::Cancelling),
            "DELIVERED" => Some(Self::Delivered),
            "FAILED" => Some(Self::Failed),
            "CANCELLED" => Some(Self::Cancelled),
            _ => None,
        }
    }

    /// 是否需要用户立即关注（Today 页“需要关注”派生口径，PRD §4.2）。
    pub fn needs_attention(self) -> bool {
        matches!(
            self,
            Self::AwaitingApproval | Self::NeedsInput | Self::Verifying | Self::Failed
        )
    }

    /// 是否处于终态。
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Delivered | Self::Failed | Self::Cancelled)
    }

    /// 校验状态转移是否符合双轨生命周期规范（PRD §6.1 / VAL-01：
    /// 允许无需前置方案审批的 `PLANNING -> RUNNING` 及行内问答恢复 `NEEDS_INPUT -> RUNNING`；
    /// 严禁任何轨道从 `RUNNING` 跳过 `VERIFYING` 直接进入 `DELIVERED`）。
    pub fn can_transition_to(self, next: Self) -> bool {
        use TaskStatus::*;
        match (self, next) {
            (Draft, Queued | Cancelled) => true,
            (Queued, Contextualizing | Cancelling | Cancelled | Failed) => true,
            (Contextualizing, NeedsInput | Planning | Paused | Cancelling | Failed) => true,
            (
                NeedsInput,
                Contextualizing | Planning | Running | Paused | Cancelling | Cancelled | Failed,
            ) => true,
            (Planning, Running | AwaitingApproval | NeedsInput | Paused | Cancelling | Failed) => {
                true
            }
            (
                AwaitingApproval,
                Running | Planning | Verifying | Delivering | Paused | Cancelling | Cancelled
                | Failed,
            ) => true,
            (Running, Verifying | NeedsInput | AwaitingApproval | Paused | Cancelling | Failed) => {
                true
            }
            (Verifying, Delivering | AwaitingApproval | Running | Paused | Failed | Cancelling) => {
                true
            }
            (Delivering, Delivered | Verifying | Failed | Cancelling) => true,
            (Paused, Contextualizing | Planning | Running | Verifying | Cancelling | Cancelled) => {
                true
            }
            (Cancelling, Cancelled | Failed) => true,
            // 终态只能通过显式重试回到 Queued
            (Failed | Cancelled, Queued) => true,
            _ => false,
        }
    }
}

/// 单内核渐进式双轨编排轨道（PRD D-12 / §5.2 / §6.2）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionTrack {
    #[default]
    FastThread,
    GovernedWorkflow,
}

/// 会话交互模式（PRD §5.2：支持运行中实时切换）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InteractionMode {
    #[default]
    Build,
    Plan,
}

/// 会话权限控制模式（PRD §5.2 / §15）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    #[default]
    AutoEdit,
    Supervised,
    Auto,
}

/// 三态工作区检出模式（PRD §5.2 / §11.1 / TK-01）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckoutMode {
    #[default]
    IsolatedWorktree,
    InPlaceLocal,
    ScratchWorkspace,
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
    #[serde(default)]
    pub kind: TaskSourceKind,
    #[serde(default)]
    pub ref_id: Option<String>,
    #[serde(default)]
    pub ref_title: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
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
    #[serde(default, alias = "plan")]
    pub plan_required: bool,
    #[serde(default = "default_true", alias = "delivery")]
    pub delivery_required: bool,
}

impl Default for TaskApprovalPolicy {
    fn default() -> Self {
        Self {
            plan_required: false,
            delivery_required: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskExecutionConfig {
    #[serde(default = "default_runtime")]
    pub runtime: String,
    #[serde(default)]
    pub workspace_path: Option<String>,
    #[serde(default)]
    pub repository_ref: Option<String>,
    #[serde(default)]
    pub target_branch: Option<String>,
    #[serde(default)]
    pub base_commit: Option<String>,
    #[serde(default)]
    pub worktree_recipe: Option<String>,
    #[serde(default)]
    pub allowed_paths: Vec<String>,
    #[serde(default)]
    pub allowed_domains: Vec<String>,
    #[serde(default)]
    pub validation_commands: Vec<Vec<String>>,
    #[serde(default = "default_parallel_nodes")]
    pub max_parallel_nodes: u32,
    #[serde(default = "default_duration_seconds")]
    pub max_duration_seconds: u64,
    #[serde(default = "default_repair_attempts")]
    pub max_repair_attempts: u32,
    /// 空闲超过该秒数时自动休眠节点进程并保留工作区与检查点（0 表示关闭自动休眠）。
    #[serde(default = "default_idle_hibernate_seconds")]
    pub idle_hibernate_seconds: u64,
}

fn default_runtime() -> String {
    "local_daemon".into()
}

fn default_parallel_nodes() -> u32 {
    2
}

fn default_duration_seconds() -> u64 {
    3600
}

fn default_repair_attempts() -> u32 {
    2
}

fn default_idle_hibernate_seconds() -> u64 {
    900
}

impl Default for TaskExecutionConfig {
    fn default() -> Self {
        Self {
            runtime: default_runtime(),
            workspace_path: None,
            repository_ref: None,
            target_branch: None,
            base_commit: None,
            worktree_recipe: None,
            allowed_paths: Vec::new(),
            allowed_domains: Vec::new(),
            validation_commands: Vec::new(),
            max_parallel_nodes: default_parallel_nodes(),
            max_duration_seconds: default_duration_seconds(),
            max_repair_attempts: default_repair_attempts(),
            idle_hibernate_seconds: default_idle_hibernate_seconds(),
        }
    }
}

/// 统一任务输入规范（PRD §5.2 / §14.2，支持 V3.1 `schema_version = 2` 并无损兼容 `schema_version = 1`）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskSpec {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub source: TaskSource,
    #[serde(default)]
    pub objective: String,
    #[serde(default)]
    pub track: ExecutionTrack,
    #[serde(default)]
    pub interaction_mode: InteractionMode,
    #[serde(default)]
    pub permission_mode: PermissionMode,
    #[serde(default)]
    pub checkout_mode: CheckoutMode,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default = "default_workflow_id")]
    pub workflow_id: String,
    #[serde(default)]
    pub default_profile_id: Option<String>,
    /// 单次任务覆盖模型（留空则继承所选 Agent Profile 的默认模型）。
    #[serde(default)]
    pub model: Option<String>,
    /// 单次任务覆盖思考深度（留空则继承所选 Agent Profile 的默认思考深度）。
    #[serde(default)]
    pub reasoning_effort: Option<String>,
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
    /// 多仓库任务组 ID（同组任务跨仓关联，逐仓展示验证/CI/MR 与失败恢复）。
    #[serde(default)]
    pub group_id: Option<String>,
    /// 多仓库任务组名称。
    #[serde(default)]
    pub group_title: Option<String>,
    /// 可视化工作流编辑器预定义的执行节点（仅允许 developer / qa，创建后由宿主包装审批与验收节点）。
    #[serde(default)]
    pub custom_nodes: Vec<crate::PlanNode>,
}

pub const CURRENT_TASK_SPEC_VERSION: u32 = 2;

fn default_schema_version() -> u32 {
    CURRENT_TASK_SPEC_VERSION
}

fn default_workflow_id() -> String {
    "fast-thread-v1".into()
}

fn default_true() -> bool {
    true
}

impl Default for TaskSpec {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_TASK_SPEC_VERSION,
            source: TaskSource::default(),
            objective: String::new(),
            track: ExecutionTrack::FastThread,
            interaction_mode: InteractionMode::Build,
            permission_mode: PermissionMode::AutoEdit,
            checkout_mode: CheckoutMode::IsolatedWorktree,
            project_id: None,
            workflow_id: default_workflow_id(),
            default_profile_id: None,
            model: None,
            reasoning_effort: None,
            role_profiles: HashMap::new(),
            acceptance_criteria: Vec::new(),
            context_refs: Vec::new(),
            approval: TaskApprovalPolicy::default(),
            execution: TaskExecutionConfig::default(),
            deliverables: vec![DeliverableKind::Patch, DeliverableKind::TestReport],
            group_id: None,
            group_title: None,
            custom_nodes: Vec::new(),
        }
    }
}

impl TaskSpec {
    /// 原目录只接受逐步审批。外部合并请求绝不能通过本地自动归档触发。
    pub(crate) fn enforce_permission_limits(&mut self) {
        if self.effective_checkout_mode() == CheckoutMode::InPlaceLocal {
            self.permission_mode = PermissionMode::Supervised;
        }
        self.approval.delivery_required = self.requires_delivery_approval();
    }

    /// 执行时也检查，覆盖旧事件回放得到的任务。
    pub fn requires_delivery_approval(&self) -> bool {
        self.approval.delivery_required
            || self.effective_checkout_mode() == CheckoutMode::InPlaceLocal
            || self.deliverables.contains(&DeliverableKind::MergeRequest)
    }

    pub fn is_research(&self) -> bool {
        self.track == ExecutionTrack::FastThread && self.workflow_id == "research-v1"
    }

    /// 解析生效的工作区检出模式：未绑定本地仓库路径时自动使用 `ScratchWorkspace` 隔离沙箱（PRD §5.2）。
    pub fn effective_checkout_mode(&self) -> CheckoutMode {
        let has_repo_path = self
            .execution
            .workspace_path
            .as_deref()
            .is_some_and(|p| !p.trim().is_empty());
        if !has_repo_path {
            CheckoutMode::ScratchWorkspace
        } else {
            self.checkout_mode
        }
    }

    /// 判断进入实际构建执行前是否必须经过人工方案审批（PRD D-12 / §6.1）。
    pub fn requires_plan_approval(&self) -> bool {
        self.approval.plan_required || self.interaction_mode == InteractionMode::Plan
    }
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

/// 三态 Diff 上的行级修改批注（PRD §5.3 / §12 / §14.3）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LineAnnotation {
    pub file: String,
    #[serde(default)]
    pub old_line: Option<u32>,
    #[serde(default)]
    pub new_line: Option<u32>,
    pub comment: String,
}

/// `Plan` 模式下输出的内联非模态方案提案（PRD §5.2 / §9.1）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposedPlan {
    pub version: u32,
    pub summary: String,
    #[serde(default)]
    pub steps: Vec<String>,
    #[serde(default)]
    pub affected_paths: Vec<String>,
    #[serde(default)]
    pub acceptance_criteria: Vec<String>,
}

/// `NEEDS_INPUT` 结构化澄清问题选项。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserQuestionOption {
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
}

/// `NEEDS_INPUT` 行内结构化提问卡片模型（PRD §5.3 / §6.1）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserQuestion {
    pub id: String,
    #[serde(default)]
    pub header: Option<String>,
    pub question: String,
    #[serde(default)]
    pub options: Vec<UserQuestionOption>,
    #[serde(default)]
    pub multi_select: bool,
}

/// 受控上下文快照条目（PRD §10.1 / §14.1）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextSnapshotItem {
    pub kind: String,
    pub id: String,
    pub title: String,
    pub version_or_sha: String,
    pub content_hash: String,
    pub untrusted_external: bool,
}

/// 任务冻结上下文快照（PRD §10.1 / §14.1）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextSnapshot {
    pub task_id: String,
    #[serde(default)]
    pub base_commit: Option<String>,
    pub content_hash: String,
    #[serde(default)]
    pub items: Vec<ContextSnapshotItem>,
    pub created_at: i64,
}

/// 每轮隐藏 Git 引用检查点记录（PRD §11.3 / §14.1）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskCheckpoint {
    pub task_id: String,
    pub turn_seq: u32,
    pub git_ref: String,
    pub commit_hash: String,
    pub tree_hash: String,
    pub summary: String,
    pub files_changed: u32,
    pub created_at: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueuedFollowupStatus {
    #[default]
    Queued,
    Dispatched,
    Cancelled,
}

/// 持久化排队追问（PRD §6.1 / §14.1：当前轮次收敛后自动派发，刷新或重启不丢失）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedFollowup {
    pub id: String,
    pub task_id: String,
    pub seq: u32,
    pub message: String,
    #[serde(default)]
    pub line_annotations: Vec<LineAnnotation>,
    pub status: QueuedFollowupStatus,
    pub created_at: i64,
    pub updated_at: i64,
}

/// 任务单次工作流运行实例（PRD §14.1）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowRun {
    pub id: String,
    pub task_id: String,
    pub attempt: u32,
    pub runtime: String,
    pub status: String,
    pub checkout_mode: CheckoutMode,
    pub worktree_path: Option<String>,
    pub branch_name: Option<String>,
    pub base_commit: Option<String>,
    pub external_session_id: Option<String>,
    pub active_profile_id: Option<String>,
    pub active_turn_id: Option<String>,
    pub active_turn_seq: u32,
    pub candidate_hash: Option<String>,
    pub lease_id: Option<String>,
    pub fencing_token: u64,
    pub error: Option<String>,
    pub started_at: i64,
    pub updated_at: i64,
}

/// DAG 子节点执行尝试记录（PRD §6.1 / §14.1）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeAttempt {
    pub id: String,
    pub run_id: String,
    pub task_id: String,
    pub node_id: String,
    pub role: String,
    pub attempt: u32,
    pub status: String,
    pub profile_id: Option<String>,
    pub worktree_path: Option<String>,
    pub branch_name: Option<String>,
    pub external_session_id: Option<String>,
    pub output_hash: Option<String>,
    pub summary: String,
    pub error: Option<String>,
    pub started_at: i64,
    pub finished_at: Option<i64>,
}

/// 工作区独占/并发租约与 `fencing_token`（PRD §9.2 / §11.1）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceLease {
    pub workspace_key: String,
    pub task_id: String,
    pub run_id: String,
    pub checkout_mode: CheckoutMode,
    pub fencing_token: u64,
    pub pid: u32,
    pub acquired_at: i64,
    pub heartbeat_at: i64,
    pub expires_at: i64,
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
    #[serde(default)]
    pub subject_id: Option<String>,
    pub subject_version: u32,
    pub requested_action: String,
    pub status: ApprovalStatus,
    #[serde(default)]
    pub actor: Option<String>,
    pub decision_note: Option<String>,
    #[serde(default)]
    pub payload_json: Option<String>,
    #[serde(default)]
    pub expires_at: Option<i64>,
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
    #[serde(default)]
    pub candidate_hash: Option<String>,
    #[serde(default)]
    pub idempotency_key: Option<String>,
    #[serde(default)]
    pub receipt_json: Option<String>,
    pub verified: bool,
    pub created_at: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcceptanceCheckKind {
    Command,
    TestSuite,
    DiffPolicy,
    SymlinkEscape,
    IndependentReview,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcceptanceCheckSpec {
    pub id: String,
    pub kind: AcceptanceCheckKind,
    #[serde(default)]
    pub command: Vec<String>,
    #[serde(default)]
    pub allowed_paths: Vec<String>,
    pub required: bool,
}

/// 经批准或模板生成的验收合同，禁止执行 Agent 单方面修改或绕过（PRD §12 / VAL-01）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcceptanceContract {
    pub version: u32,
    pub target: String,
    #[serde(default)]
    pub checks: Vec<AcceptanceCheckSpec>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ValidationCheckResult {
    pub check_id: String,
    pub passed: bool,
    pub required: bool,
    pub summary: String,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub output_excerpt: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ValidationResult {
    pub contract_version: u32,
    pub candidate_hash: String,
    #[serde(default)]
    pub evidence_hash: String,
    #[serde(default)]
    pub validated_at: i64,
    pub checks: Vec<ValidationCheckResult>,
}

impl ValidationResult {
    /// 至少存在一项必填检查且所有必填检查均通过时才视为验收通过（PRD §12 / VAL-01）。
    pub fn is_passed(&self) -> bool {
        let mut has_required = false;
        for check in &self.checks {
            if check.required {
                has_required = true;
                if !check.passed {
                    return false;
                }
            }
        }
        has_required
    }

    /// 校验验收结果是否通过且与当前工作区候选哈希完全一致（任何新增修改立即失效，PRD §9.2 / §12）。
    pub fn is_fresh_for(&self, current_candidate_hash: &str) -> bool {
        !current_candidate_hash.trim().is_empty()
            && self.candidate_hash == current_candidate_hash
            && self.is_passed()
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
    pub has_api_key: bool,
    pub enabled: bool,
    pub updated_at: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forbids_skipping_verification_to_delivered_and_allows_fast_track_transitions() {
        assert!(!TaskStatus::Running.can_transition_to(TaskStatus::Delivered));
        assert!(TaskStatus::Planning.can_transition_to(TaskStatus::Running));
        assert!(TaskStatus::NeedsInput.can_transition_to(TaskStatus::Running));
        assert!(TaskStatus::Running.can_transition_to(TaskStatus::Verifying));
        assert!(TaskStatus::Verifying.can_transition_to(TaskStatus::Delivering));
        assert!(TaskStatus::Delivering.can_transition_to(TaskStatus::Delivered));
    }

    #[test]
    fn validation_requires_all_mandatory_checks_and_fresh_candidate_hash() {
        let failing = ValidationResult {
            contract_version: 1,
            candidate_hash: "abc".into(),
            checks: vec![
                ValidationCheckResult {
                    check_id: "build".into(),
                    passed: true,
                    required: true,
                    summary: "ok".into(),
                    ..Default::default()
                },
                ValidationCheckResult {
                    check_id: "test".into(),
                    passed: false,
                    required: true,
                    summary: "failed".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert!(!failing.is_passed());

        let optional_only = ValidationResult {
            contract_version: 1,
            candidate_hash: "abc".into(),
            checks: vec![ValidationCheckResult {
                check_id: "review".into(),
                passed: true,
                required: false,
                summary: "ok".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(
            !optional_only.is_passed(),
            "缺少必选检查项时严禁视为验收通过"
        );

        let passing = ValidationResult {
            contract_version: 1,
            candidate_hash: "abc".into(),
            checks: vec![
                ValidationCheckResult {
                    check_id: "build".into(),
                    passed: true,
                    required: true,
                    summary: "ok".into(),
                    ..Default::default()
                },
                ValidationCheckResult {
                    check_id: "lint".into(),
                    passed: false,
                    required: false,
                    summary: "warn".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert!(passing.is_passed());
        assert!(passing.is_fresh_for("abc"));
        assert!(
            !passing.is_fresh_for("def"),
            "候选哈希变更后旧验收结果必须立即失效"
        );
    }

    #[test]
    fn deserializes_v1_task_spec_cleanly_with_safe_v31_defaults() {
        let legacy_json = r#"{
            "schemaVersion": 1,
            "source": { "kind": "manual" },
            "objective": "修复缓存穿透",
            "workflowId": "software-delivery-v1"
        }"#;
        let spec: TaskSpec = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(spec.track, ExecutionTrack::FastThread);
        assert_eq!(spec.interaction_mode, InteractionMode::Build);
        assert_eq!(spec.permission_mode, PermissionMode::AutoEdit);
        assert_eq!(spec.checkout_mode, CheckoutMode::IsolatedWorktree);
        assert_eq!(
            spec.effective_checkout_mode(),
            CheckoutMode::ScratchWorkspace
        );
    }
}
