import type {
  ArtifactKind,
  CheckoutMode,
  DeliverableKind,
  ExecutionTrack,
  InteractionMode,
  PermissionMode,
  ProviderType,
  RoleKind,
  TaskStatus,
  ValidationResult,
} from "../../api";

export const STATUS_LABEL: Record<TaskStatus, string> = {
  DRAFT: "草稿",
  QUEUED: "排队中",
  CONTEXTUALIZING: "收集上下文",
  NEEDS_INPUT: "待澄清",
  PLANNING: "规划中",
  AWAITING_APPROVAL: "待审批",
  RUNNING: "执行中",
  VERIFYING: "独立验收",
  DELIVERING: "交付中",
  PAUSED: "已暂停",
  CANCELLING: "取消中",
  DELIVERED: "已交付",
  FAILED: "已失败",
  CANCELLED: "已取消",
};

/** 状态色调：neutral 未开始或已停止，info 排队与准备，active 正在执行，warn 需要人处理，ok 已交付，error 失败。 */
export type StatusTone = "neutral" | "info" | "active" | "warn" | "ok" | "error";

export const STATUS_TONE: Record<TaskStatus, StatusTone> = {
  DRAFT: "neutral",
  QUEUED: "info",
  CONTEXTUALIZING: "info",
  NEEDS_INPUT: "warn",
  PLANNING: "info",
  AWAITING_APPROVAL: "warn",
  RUNNING: "active",
  VERIFYING: "active",
  DELIVERING: "active",
  PAUSED: "neutral",
  CANCELLING: "neutral",
  DELIVERED: "ok",
  FAILED: "error",
  CANCELLED: "neutral",
};

export const TRACK_LABELS: Record<ExecutionTrack, string> = {
  fast_thread: "交互快轨",
  governed_workflow: "治理工作流",
};

export const INTERACTION_MODE_LABELS: Record<InteractionMode, string> = {
  build: "构建模式",
  plan: "只读规划",
};

export const PERMISSION_MODE_LABELS: Record<PermissionMode, string> = {
  auto_edit: "自动编辑",
  supervised: "逐步审批",
  auto: "受控全自动",
};

export const CHECKOUT_MODE_LABELS: Record<CheckoutMode, string> = {
  isolated_worktree: "独立 Worktree",
  in_place_local: "原目录直改",
  scratch_workspace: "临时沙箱",
};

export const DELIVERABLE_LABELS: Record<DeliverableKind, string> = {
  patch: "本地补丁 / 分支",
  test_report: "独立测试报告",
  merge_request: "GitLab MR",
  document: "知识库文档",
  summary: "执行摘要",
};

export const ARTIFACT_KIND_LABELS: Record<ArtifactKind, string> = {
  patch: "补丁",
  merge_request: "GitLab MR",
  document: "知识库文档",
  test_report: "测试报告",
  summary: "执行摘要",
};

export const PROVIDER_LABELS: Record<ProviderType, string> = {
  codex_cli: "Codex CLI",
  claude_code: "Claude Code",
  acp_generic: "ACP 兼容 Agent",
  open_code: "OpenCode",
  gemini_cli: "Gemini CLI",
  antigravity: "Antigravity",
  deepseek_harness: "DeepSeek Harness (dsh)",
  custom: "自定义适配器",
};

export const ROLE_LABELS: Record<RoleKind | string, string> = {
  context: "上下文收集",
  planner: "只读规划",
  developer: "代码开发",
  qa: "测试补充",
  reviewer: "独立审查",
  integrator: "分支集成",
  validator: "独立验证",
  delivery: "交付执行",
};

export const APPROVAL_SUBJECT_LABELS: Record<string, string> = {
  plan: "技术方案审批",
  tool_permission: "高危工具调用审批",
  worktree_hook: "仓库初始化脚本审批",
  delivery: "成果交付确认",
};

export const NODE_ATTEMPT_STATUS_LABELS: Record<string, string> = {
  pending: "待调度",
  running: "运行中",
  succeeded: "已完成",
  failed: "失败",
  hibernated: "已休眠",
  cancelled: "已取消",
  unknown: "状态待核实",
};

export const TASK_QUEUE_HINT =
  "支持交互快轨（Fast Thread）与多角色治理工作流：默认在独立 Git Worktree 沙箱中执行，须通过平台独立验收后方可交付。";

/** 校验最新验收结果是否通过所有必选检查且与当前候选哈希完全一致（PRD §12 / VAL-01）。 */
export function isValidationPassed(result: ValidationResult | null | undefined): boolean {
  if (!result) return false;
  let hasRequired = false;
  for (const check of result.checks) {
    if (check.required) {
      hasRequired = true;
      if (!check.passed) return false;
    }
  }
  return hasRequired;
}

export function isValidationFresh(
  result: ValidationResult | null | undefined,
  candidateHash: string | null | undefined,
): boolean {
  if (!result || !candidateHash || !candidateHash.trim()) return false;
  return result.candidateHash === candidateHash && isValidationPassed(result);
}
