// 合并请求和流水线状态的中文名称（问题详情等其他页面也会用到，单独放一个小文件）。

/** 合并请求的状态。 */
export const STATE_LABELS: Record<string, string> = { opened: "打开", merged: "已合并", closed: "已关闭", locked: "已锁定" };

/** 流水线的状态。 */
export const PIPELINE_LABELS: Record<string, string> = {
  success: "流水线已通过", failed: "流水线失败", running: "流水线运行中", pending: "流水线等待中", canceled: "流水线已取消", skipped: "流水线已跳过",
  manual: "流水线等待手动操作", created: "流水线已创建", scheduled: "流水线已排期", preparing: "流水线准备中", waiting_for_resource: "流水线等待资源",
};

/** 单个 CI Job 的状态。 */
export const JOB_STATUS_LABELS: Record<string, string> = {
  success: "通过",
  failed: "失败",
  running: "运行中",
  pending: "等待中",
  canceled: "已取消",
  skipped: "已跳过",
  manual: "待手动触发",
  created: "已创建",
  scheduled: "已排期",
  preparing: "准备中",
  waiting_for_resource: "等待资源",
};

/** GitLab CI 常见失败原因说明。 */
export const JOB_FAILURE_LABELS: Record<string, string> = {
  script_failure: "脚本退出码非 0",
  runner_system_failure: "Runner 系统故障",
  job_execution_timeout: "执行超时",
  stuck_or_timeout_failure: "卡死或排队超时",
  unmet_prerequisites: "前置条件未满足",
  scheduler_failure: "调度失败",
  data_integrity_failure: "数据完整性校验失败",
  unknown_failure: "未知错误",
};

export function formatJobDuration(seconds?: number | null): string | null {
  if (seconds === null || seconds === undefined || Number.isNaN(seconds) || seconds < 0) return null;
  if (seconds < 1) return "<1s";
  const rounded = Math.round(seconds);
  if (rounded < 60) return `${rounded}s`;
  const mins = Math.floor(rounded / 60);
  const secs = rounded % 60;
  if (mins < 60) return secs > 0 ? `${mins}m ${secs}s` : `${mins}m`;
  const hours = Math.floor(mins / 60);
  const remMins = mins % 60;
  return remMins > 0 ? `${hours}h ${remMins}m` : `${hours}h`;
}
