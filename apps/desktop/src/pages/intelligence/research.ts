import type { Artifact, Task, TaskSpec } from "../../api";

export function suggestsResearch(text: string) {
  const asks =
    /看一下|看看|帮我看|分析|解释|调研|梳理|查一下|为什么|如何|怎样|怎么|什么|哪些|哪里|[?？]$|^(how|what|why|explain|where)\b/i;
  const writes =
    /修改|实现|修复|开发|新增|添加|改成|改为|改一下|删除|提交|发布|创建|写入|重构|优化|调整|生成|更新|部署|替换|执行|构建|\b(fix|implement|change|create|add|write|update|delete)\b/i;
  const request = text
    .replace(/(?:不要|无需|不需要|禁止|不用)(?:直接)?(?:修改|改动|更新|提交|执行|写入|创建)/g, "")
    .replace(/(?:如何|怎样|怎么)(?:被)?实现(?:的)?/g, "");
  return asks.test(text.trim()) && !writes.test(request);
}

export function compactTitle(text: string) {
  const first = text.trim().split("\n")[0];
  const title =
    first
      .replace(/^(?:请|帮我|请帮我)?(?:看一下|看看|查一下|分析一下|解释一下)\s*/, "")
      .replace(/^(当前|目前)/, "")
      .replace(/(是怎么样的|是怎样的|是怎么处理的)[？?。]?$/, "")
      .replace(/[？?。]$/, "")
      .trim() || first;
  return Array.from(title).length > 24 ? Array.from(title).slice(0, 24).join("") + "…" : title;
}

export function researchFollowup(
  task: Task,
  question: string,
  profile: string,
  base?: string | null,
): TaskSpec {
  const scratch = !task.spec.execution.workspacePath || task.spec.checkoutMode === "scratch_workspace";
  return {
    schemaVersion: 2,
    source: { kind: "manual" },
    objective: question,
    track: "fast_thread",
    workflowId: "research-v1",
    interactionMode: "build",
    permissionMode: task.spec.permissionMode ?? "supervised",
    defaultProfileId: profile || null,
    roleProfiles: {},
    contextRefs: ["task:" + task.id],
    acceptanceCriteria: [],
    approval: { planRequired: false, deliveryRequired: false },
    checkoutMode: scratch ? "scratch_workspace" : "isolated_worktree",
    execution: {
      runtime: "local_daemon",
      workspacePath: scratch ? null : task.spec.execution.workspacePath,
      baseCommit: scratch ? null : base,
      maxParallelNodes: 1,
      maxRepairAttempts: 0,
      maxDurationSeconds: 3600,
    },
    deliverables: ["summary", "test_report"],
  };
}

export function isEmptyPatch(a: Artifact) {
  if (a.kind !== "patch") return false;
  try {
    return JSON.parse(a.receiptJson || "{}").patchBytes === 0;
  } catch {
    return false;
  }
}

export function answerTurn(a: Artifact): number | undefined {
  if (a.kind !== "summary") return;
  try {
    return JSON.parse(a.receiptJson || "{}").answerTurn || undefined;
  } catch {
    return;
  }
}

// 旧记录里完成事件可能带合成 ID。只合并本轮同一答案，保留夹在中间的工具和检查点。
type TimelineItem = { kind: string; turnSeq?: number; streamKind?: string; turnId?: string; text?: string };
export function reconcileAnswer<T extends TimelineItem>(
  items: T[],
  seq: number,
  turn: string,
  summary: string,
) {
  if (!summary) return false;
  const indices: number[] = [];
  for (let i = items.length - 1; i >= 0; i--) {
    const item = items[i];
    if (item.kind === "turn") {
      if (item.turnSeq !== seq && item.turnSeq !== undefined) return false;
      break;
    }
    if (item.kind === "agent" && item.streamKind === "assistant" && (seq > 0 || item.turnId === turn)) {
      if (item.text?.trim() === summary) return true;
      indices.unshift(i);
    }
  }
  if (
    !indices.length ||
    indices
      .map((i) => items[i].text)
      .join("")
      .trim() !== summary
  )
    return false;
  const first = indices[0];
  items[first] = { ...items[first], text: summary };
  for (let j = indices.length - 1; j > 0; j--) items.splice(indices[j], 1);
  return true;
}
