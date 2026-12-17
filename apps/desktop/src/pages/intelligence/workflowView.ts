import type { PlanNode, TaskWorkbenchView, WorkflowChange } from "@seevon/types";

export function layers(nodes: PlanNode[]) {
  const done = new Set<string>();
  const result: PlanNode[][] = [];
  while (done.size < nodes.length) {
    const wave = nodes.filter((n) => !done.has(n.id) && n.dependsOn.every((d) => done.has(d)));
    if (!wave.length) {
      result.push(nodes.filter((n) => !done.has(n.id)));
      break;
    }
    wave.forEach((n) => done.add(n.id));
    result.push(wave);
  }
  return result;
}

export function unresolved(events: WorkflowChange[]) {
  const closed = new Set(events.flatMap((e) => (e.type === "resolved" ? [e.id] : [])));
  return events.flatMap((e) => (e.type === "feedback" && !closed.has(e.id) ? [e] : []));
}

export function nodeState(view: TaskWorkbenchView, n: PlanNode) {
  const events = view.aggregate.workflow ?? [];
  const attempts = view.nodeAttempts.filter((a) => a.nodeId === n.id);
  const last = attempts.at(-1);
  const needs = events.some(
    (e) =>
      e.type === "request" &&
      e.request.nodeId === n.id &&
      ["pending", "recorded", "unknown"].includes(e.request.status),
  );
  if (view.heldNodes?.includes(n.id)) return "已暂停";
  if (needs) return "待处理";
  if (n.role === "integrator") {
    if (view.latestRun?.error?.includes("冲突")) return "有冲突";
    if (
      view.task.spec.workflowId === "compare-candidates-v1" &&
      events.some((e) => e.type === "candidateEvaluated") &&
      !events.some((e) => e.type === "candidateSelected")
    ) {
      return "待选方案";
    }
    return events.some((e) => e.type === "integrated" && e.candidate === view.aggregate.candidateHash)
      ? "已集成"
      : "待集成";
  }
  if (n.role === "validator")
    return view.latestValidation?.candidateHash === view.aggregate.candidateHash && view.latestValidation
      ? view.latestValidation.checks.every((c) => !c.required || c.passed)
        ? "已通过"
        : "未通过"
      : "待验收";
  if (n.role === "delivery")
    return view.task.status === "DELIVERED" ? "已交付" : view.deliveryReady ? "待确认" : "未放行";
  if (
    n.role === "reviewer" &&
    events.some((e) => e.type === "review" && e.attemptId === last?.id && !e.approved)
  )
    return "需修改";
  if (last?.status === "running")
    return view.sessionLive && last.runId === view.latestRun?.id ? "运行中" : "待核实";
  if (last?.status === "hibernated") return "已休眠";
  if (last?.status === "unknown") return "待核实";
  if (last?.status === "failed") return "失败";
  if (last?.status === "succeeded") return last.runId === view.latestRun?.id ? "已完成" : "上次完成";
  return "待调度";
}

export function nodeUsage(events: WorkflowChange[], attemptId: string) {
  const rows = events.flatMap((e) => (e.type === "usage" && e.attemptId === attemptId ? [e] : []));
  if (!rows.length) return "用量未知";
  const tokens = rows.reduce((sum, r) => sum + r.input + r.output, 0);
  const priced = rows.filter((r) => r.cost != null);
  return (
    tokens.toLocaleString() +
    " tok · " +
    (priced.length
      ? "$" +
        (priced.reduce((sum, r) => sum + (r.cost ?? 0), 0) / 1e6).toFixed(4) +
        (priced.length < rows.length ? "（部分费用未知）" : "")
      : "费用未知")
  );
}

// This is a conservative preview. Dispatch also checks the concrete input commits.
export function affectedNodes(before: PlanNode[], after: PlanNode[], changesToPolicy = false) {
  const old = new Map(before.map((n) => [n.id, n]));
  const changed = new Set<string>();
  for (const group of layers(after)) {
    for (const n of group) {
      if (
        changesToPolicy ||
        JSON.stringify(n) !== JSON.stringify(old.get(n.id)) ||
        n.dependsOn.some((id) => changed.has(id))
      )
        changed.add(n.id);
    }
  }
  return changed;
}

export function annotationOwners(events: WorkflowChange[], files: string[], candidate: string) {
  const current = events
    .flatMap((e) => (e.type === "integrated" && e.candidate === candidate ? [e] : []))
    .at(-1);
  if (!current || !files.length) return [];
  const valid = events.flatMap((e) =>
    e.type === "output" && current.attempts.includes(e.attemptId) ? [e] : [],
  );
  if (files.some((file) => !valid.some((out) => out.files.includes(file)))) return [];
  return [...new Set(valid.filter((e) => files.some((f) => e.files.includes(f))).map((e) => e.nodeId))];
}

export function turnSource(id: unknown) {
  if (typeof id !== "string") return null;
  const parts = id.match(/^([a-z0-9-]+)\/([a-f0-9-]{36})\//);
  return parts ? { node: parts[1], attempt: parts[2] } : null;
}

export interface CandidateComparisonItem {
  nodeId: string;
  attemptId: string;
  commit: string;
  treeHash: string;
  files: string[];
  validationPassed: boolean;
  validationSummary: string;
  diffSummary: string;
  selected: boolean;
}

export function candidateSnapshots(events: WorkflowChange[]): CandidateComparisonItem[] {
  let startIndex = 0;
  for (let i = events.length - 1; i >= 0; i--) {
    if (events[i].type === "planRequest" || events[i].type === "invalidated") {
      startIndex = i + 1;
      break;
    }
  }
  const relevant = events.slice(startIndex);
  const selectedEvent = relevant.flatMap((e) => (e.type === "candidateSelected" ? [e] : [])).at(-1);
  const byNode = new Map<string, CandidateComparisonItem>();
  for (const e of relevant) {
    if (e.type === "candidateEvaluated") {
      byNode.set(e.nodeId, {
        nodeId: e.nodeId,
        attemptId: e.attemptId,
        commit: e.commit,
        treeHash: e.treeHash,
        files: e.files,
        validationPassed: e.validationPassed,
        validationSummary: e.validationSummary,
        diffSummary: e.diffSummary,
        selected: selectedEvent?.attemptId === e.attemptId,
      });
    }
  }
  return [...byNode.values()];
}

export function resumeModeLabel(events: WorkflowChange[], attemptId: string): string | null {
  const resumed = events.find((e) => e.type === "resumed" && e.attemptId === attemptId);
  if (!resumed || resumed.type !== "resumed") return null;
  return resumed.mode === "resume_session" ? "恢复原会话" : "携带摘要新开";
}
