//! 有状态多轮 Agent 适配器统一契约与能力矩阵（PRD §7.3–7.4 / AG-02 / AG-03 / AG-05）。

use std::collections::HashMap;
use std::path::PathBuf;

use async_trait::async_trait;
use seevon_core::AppPaths;
use seevon_domain::{
    InteractionMode, LineAnnotation, PermissionMode, ProposedPlan, ProviderType, UserQuestion,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
use tokio::sync::mpsc;

pub type TurnId = String;
pub type EventStream = mpsc::Receiver<SessionEvent>;

#[derive(Debug, Error)]
pub enum GatewayError {
    #[error("当前适配器不支持能力 `{0}`")]
    Unsupported(String),
    #[error("未找到 Agent 可执行程序：{0}")]
    BinaryNotFound(String),
    #[error("Agent 协议通信错误：{0}")]
    Protocol(String),
    #[error("Agent 子进程退出或未就绪：{0}")]
    ProcessExited(String),
    #[error("{0}")]
    Other(String),
}

impl GatewayError {
    pub fn is_unsupported(&self) -> bool {
        matches!(self, Self::Unsupported(_))
    }
}

pub type GatewayResult<T> = std::result::Result<T, GatewayError>;

/// Provider 有状态协议能力矩阵（PRD §7.4：不支持的能力必须如实声明 `false` 并返回 `Unsupported`）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCapabilities {
    pub protocol: String,
    pub stateful_multi_turn: bool,
    pub steer_turn: bool,
    pub interrupt_turn: bool,
    pub plan_mode: bool,
    pub structured_questions: bool,
    pub dynamic_permissions: bool,
    pub resume_session: bool,
    pub usage_telemetry: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderStatus {
    pub provider_type: ProviderType,
    pub installed: bool,
    pub executable_path: Option<String>,
    pub version: Option<String>,
    pub detail: String,
    pub healthy: bool,
}

/// 本机自动发现条目（PRD §7.3 / §14.3 / AG-01）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredProvider {
    pub provider_type: ProviderType,
    pub display_name: String,
    pub installed: bool,
    pub executable_path: Option<String>,
    pub version: Option<String>,
    pub capabilities: AgentCapabilities,
}

/// 思考深度档位元数据（来自 Codex `supportedReasoningEfforts` 或 ACP `thought_level` 选项）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReasoningEffortOption {
    pub value: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
}

/// 单个 Provider 可用模型条目。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderModelOption {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default)]
    pub default_reasoning_effort: Option<String>,
    #[serde(default)]
    pub supported_reasoning_efforts: Vec<ReasoningEffortOption>,
}

/// 针对单个 Provider / Profile 探测得到的可用模型与思考深度目录（仅本机缓存，不参与同步）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderModelCatalog {
    pub provider_type: ProviderType,
    #[serde(default)]
    pub profile_id: Option<String>,
    /// `"dynamic"` | `"preset"` | `"unavailable"`
    pub source: String,
    #[serde(default)]
    pub models: Vec<ProviderModelOption>,
    /// 会话级统一思考深度选项（例如 ACP `thought_level` / Claude 预设）。
    #[serde(default)]
    pub reasoning_efforts: Vec<ReasoningEffortOption>,
    #[serde(default)]
    pub current_model: Option<String>,
    #[serde(default)]
    pub current_reasoning_effort: Option<String>,
    pub fetched_at: i64,
    #[serde(default)]
    pub message: Option<String>,
}

/// 针对单个 `AgentProfile` 的无副作用连接与健康探测回执（`agent_profile_probe`）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderProbeResult {
    pub profile_id: String,
    pub provider_type: ProviderType,
    pub executable_path: Option<String>,
    pub version: Option<String>,
    pub capabilities: AgentCapabilities,
    pub ready_for_execution: bool,
    pub message: String,
}

#[derive(Clone, Debug)]
pub struct SessionOpenRequest {
    pub task_id: String,
    pub app_paths: AppPaths,
    pub workspace_root: PathBuf,
    pub git_common_dir: Option<PathBuf>,
    pub interaction_mode: InteractionMode,
    pub permission_mode: PermissionMode,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub system_instructions: Option<String>,
    /// 从 `credentials:agent:<profile_id>` 读取的隔离 BYOK 密钥，仅注入本次子进程环境变量，绝不落盘。
    pub api_key: Option<String>,
    pub extra_args: Vec<String>,
    pub allow_network: bool,
    pub read_only_workspace: bool,
    /// Only explicitly approved validation commands may run unattended.
    pub approved_commands: Vec<Vec<String>>,
    /// Tasks with narrower path policies must request permission for mutations.
    pub restricted_paths: bool,
}

#[derive(Clone, Debug)]
pub struct SessionResumeRequest {
    pub open: SessionOpenRequest,
    pub external_session_id: String,
}

#[derive(Clone, Debug, Default)]
pub struct TurnRequest {
    pub prompt: String,
    pub line_annotations: Vec<LineAnnotation>,
}

#[derive(Clone, Debug, Default)]
pub struct SteerInput {
    pub message: String,
    pub line_annotations: Vec<LineAnnotation>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionDecision {
    pub request_id: String,
    pub approved: bool,
    #[serde(default)]
    pub allow_for_session: bool,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserInputResponse {
    pub request_id: String,
    pub answers: HashMap<String, Vec<String>>,
}

/// 归一化流式会话事件（所有文本在发出前已经过 `SecretRedactor` 自动脱敏）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SessionEvent {
    SessionOpened {
        external_session_id: String,
        protocol: String,
    },
    TurnStarted {
        turn_id: String,
    },
    MessageDelta {
        turn_id: Option<String>,
        item_id: String,
        stream_kind: String,
        delta: String,
    },
    PlanProposed {
        proposed: ProposedPlan,
    },
    ToolCompleted {
        turn_id: Option<String>,
        tool_name: String,
        summary: String,
        ok: bool,
    },
    PermissionRequested {
        request_id: String,
        tool_name: String,
        summary: String,
        raw_params: Value,
    },
    InputRequested {
        request_id: String,
        questions: Vec<UserQuestion>,
    },
    ContextUsage {
        model: Option<String>,
        used: Option<u64>,
        size: Option<u64>,
    },
    UsageUpdated {
        input_tokens: Option<u64>,
        output_tokens: Option<u64>,
        cost_usd_micros: Option<u64>,
        cost_unknown: bool,
    },
    TurnCompleted {
        turn_id: String,
        summary: String,
    },
    TurnInterrupted {
        turn_id: String,
    },
    SessionFailed {
        error: String,
    },
}

#[async_trait]
pub trait AgentAdapter: Send + Sync {
    async fn probe(&self) -> GatewayResult<ProviderStatus>;
    async fn capabilities(&self) -> GatewayResult<AgentCapabilities>;
    async fn open_session(
        &self,
        request: SessionOpenRequest,
    ) -> GatewayResult<Box<dyn AgentSession>>;
    async fn resume_session(
        &self,
        request: SessionResumeRequest,
    ) -> GatewayResult<Box<dyn AgentSession>>;
}

#[async_trait]
pub trait AgentSession: Send + Sync {
    fn external_session_id(&self) -> Option<String>;
    async fn start_turn(&self, turn: TurnRequest) -> GatewayResult<TurnId>;
    async fn steer_turn(&self, turn: TurnId, input: SteerInput) -> GatewayResult<()>;
    async fn interrupt_turn(&self, turn: TurnId) -> GatewayResult<()>;
    async fn set_modes(
        &self,
        interaction: InteractionMode,
        permission: PermissionMode,
    ) -> GatewayResult<()>;
    async fn respond_permission(&self, decision: PermissionDecision) -> GatewayResult<()>;
    async fn respond_input(&self, response: UserInputResponse) -> GatewayResult<()>;
    fn take_events(&mut self) -> Option<EventStream>;
    async fn close(&self) -> GatewayResult<()>;
}

/// 将用户指令与三态 Diff 行级修改批注合并为清晰的结构化输入文本。
pub fn format_prompt_with_annotations(base: &str, annotations: &[LineAnnotation]) -> String {
    if annotations.is_empty() {
        return base.trim().to_string();
    }
    let mut out = String::new();
    if !base.trim().is_empty() {
        out.push_str(base.trim());
        out.push_str("\n\n");
    }
    out.push_str("### 行级代码审查修改批注（请逐项定点修正）\n");
    for (idx, ann) in annotations.iter().enumerate() {
        let loc = match (ann.old_line, ann.new_line) {
            (Some(o), Some(n)) if o != n => format!("{}:{o}->{n}", ann.file),
            (_, Some(n)) => format!("{}:{n}", ann.file),
            (Some(o), None) => format!("{}:{o} (删除行)", ann.file),
            (None, None) => ann.file.clone(),
        };
        out.push_str(&format!("{}. `{}`：{}\n", idx + 1, loc, ann.comment.trim()));
    }
    out
}
