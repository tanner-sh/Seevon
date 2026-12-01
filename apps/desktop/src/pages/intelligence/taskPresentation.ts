import type { TaskStatus } from "../../api";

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

export const TASK_QUEUE_HINT = "自动执行尚未启用。加入队列后，任务会保存在本机。";
