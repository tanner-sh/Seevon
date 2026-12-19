import { confirm as confirmDialog } from "@tauri-apps/plugin-dialog";
import { useState } from "react";
import { ArrowDown, CheckCircle2, GitBranch, Moon, Play, RotateCcw, Sliders } from "lucide-react";
import {
  api,
  errorMessage,
  type NodeAction,
  type TaskWorkbenchView,
  type NodeRequest,
  type NodeResource,
  type LineAnnotation,
} from "../../api";
import { ROLE_LABELS, PERMISSION_MODE_LABELS } from "./taskPresentation";
import {
  affectedNodes,
  annotationOwners,
  candidateSnapshots,
  layers,
  nodeState,
  nodeUsage,
  resumeModeLabel,
  unresolved,
} from "./workflowView";
import { WorkflowEditor } from "./WorkflowEditor";
import { toast } from "../../components/Toast";
import "./intelligence.css";

type Base = { view: TaskWorkbenchView; busy: boolean; run: (op: NodeAction) => Promise<unknown> };
const short = (s: string | null | undefined) => s?.slice(0, 8) ?? "—";
const receipts = {
  delivered: "已送达适配器",
  pending: "待答复",
  expired: "已过期",
  unknown: "送达待核实",
  recorded: "已记录",
};

function Question({ request: r, run, busy, view }: Base & { request: NodeRequest }) {
  const [answers, setAnswers] = useState<Record<string, string>>({});
  const name = view.task.plan?.nodes.find((n) => n.id === r.nodeId)?.title ?? r.nodeId;
  const submit = (approved?: boolean) => void run({ action: "reply", requestId: r.id, answers, approved });
  if (r.status !== "pending")
    return (
      <div className="flow-receipt">
        {name} · {short(r.id)} · {receipts[r.status]}
      </div>
    );
  return (
    <div className="flow-card" data-request={r.id}>
      <b>
        {name} · {r.permission ? "工具申请" : "等待答复"}
      </b>
      <small>
        仅发给本次执行 {short(r.attemptId)} · {new Date(r.createdAt).toLocaleTimeString()}
      </small>
      {r.permission ? (
        <>
          <p>{r.permission}</p>
          <div className="flow-row">
            <button className="btn" disabled={busy} onClick={() => submit(false)}>
              拒绝
            </button>
            <button className="btn primary" disabled={busy} onClick={() => submit(true)}>
              仅允许本次
            </button>
          </div>
        </>
      ) : (
        <>
          {r.questions.map((q) => (
            <label key={q.id}>
              {q.question}
              <div className="flow-row">
                {q.options.map((o) => (
                  <button
                    key={o.label}
                    className="btn small-btn"
                    title={o.description ?? ""}
                    onClick={() => {
                      const current = answers[q.id]?.split("\n").filter(Boolean) ?? [];
                      setAnswers({
                        ...answers,
                        [q.id]: q.multiSelect
                          ? (current.includes(o.label)
                              ? current.filter((v) => v !== o.label)
                              : [...current, o.label]
                            ).join("\n")
                          : o.label,
                      });
                    }}
                  >
                    {o.label}
                  </button>
                ))}
              </div>
              <textarea
                value={answers[q.id] ?? ""}
                rows={2}
                placeholder="输入答复"
                onChange={(e) => setAnswers({ ...answers, [q.id]: e.target.value })}
              />
            </label>
          ))}
          <button
            className="btn primary"
            disabled={busy || r.questions.some((q) => !answers[q.id]?.trim())}
            onClick={() => submit()}
          >
            回复此节点
          </button>
        </>
      )}
    </div>
  );
}
export function NodeQuestions(props: Base) {
  const all = props.view.aggregate.workflow?.flatMap((e) => (e.type === "request" ? [e.request] : [])) ?? [];
  return (
    <>
      {all
        .filter((r) => r.status !== "pending")
        .slice(-3)
        .concat(all.filter((r) => r.status === "pending"))
        .map((request) => (
          <Question {...props} key={request.id} request={request} />
        ))}
    </>
  );
}

export function PlanSummary({ view, openFlow }: { view: TaskWorkbenchView; openFlow: () => void }) {
  const { task, latestRun } = view;
  const { plan, spec } = task;
  const events = view.aggregate.workflow ?? [];
  const review = events.flatMap((e) => (e.type === "review" ? [e] : [])).at(-1);
  const request = events.flatMap((e) => (e.type === "planRequest" ? [e] : [])).at(-1);
  const previous = request?.previous;
  const scopeChanged =
    !!request &&
    (JSON.stringify(request.previousPaths ?? []) !== JSON.stringify(spec.execution.allowedPaths ?? []) ||
      JSON.stringify(previous?.acceptanceCriteria) !== JSON.stringify(plan?.acceptanceCriteria));
  const impact = affectedNodes(previous?.nodes ?? [], plan?.nodes ?? [], scopeChanged);
  const exec = spec.execution;
  return (
    <div className="flow-card">
      <div className="flow-row">
        <b>{plan ? "计划 v" + plan.version + (plan.frozen ? " · 已冻结" : " · 待确认") : "正在规划"}</b>
        <button className="btn small-btn" onClick={openFlow}>
          查看分工与资源
        </button>
      </div>
      {events
        .flatMap((e, i) =>
          e.type === "notice" && e.nodeId === "plan"
            ? [
                <p key={i} className="flow-error">
                  {e.message}
                </p>,
              ]
            : [],
        )
        .slice(-1)}
      {plan && (
        <details open={!plan.frozen}>
          <summary>方案、权限与验收范围</summary>
          <p>{plan.summary}</p>
          <p>权限 · {PERMISSION_MODE_LABELS[spec.permissionMode ?? "auto_edit"]}。规划与审查只读。</p>
          <small>允许写入 {(exec.allowedPaths ?? []).join("、") || "授权工作区"}</small>
          {previous && (
            <>
              <strong>相对 v{previous.version} 的变更</strong>
              {previous.nodes.some((n) => !plan.nodes.some((c) => c.id === n.id)) && (
                <p>
                  {previous.nodes
                    .filter((n) => !plan.nodes.some((c) => c.id === n.id))
                    .map((n) => "移除 " + n.title)
                    .join("、")}
                </p>
              )}
              {scopeChanged && (
                <p>
                  原范围 {request?.previousPaths?.join("、") || "授权工作区"}。原验收条件{" "}
                  {previous.acceptanceCriteria.join("、") || "项目默认要求"}
                </p>
              )}
              <p>
                节点数 {previous.nodes.length} → {plan.nodes.length} · 费用依模型实际用量确定
              </p>
              <p>
                可能重跑{" "}
                {plan.nodes
                  .filter((n) => impact.has(n.id))
                  .map((n) => n.title)
                  .join("、") || "无结构变更"}
                。集成后重新审查和验收，移除节点会保留已集成改动。
              </p>
            </>
          )}
          {plan.nodes.map((n) => {
            const old = previous?.nodes.find((o) => o.id === n.id);
            return (
              <div className="flow-spec" key={n.id}>
                <strong>
                  {previous &&
                    (!old ? "新增 · " : JSON.stringify(old) === JSON.stringify(n) ? "" : "变更 · ")}
                  {n.title}
                </strong>
                <small>
                  {ROLE_LABELS[n.role]} · {n.id} ← {n.dependsOn.join("、") || "开始"}
                </small>
                {n.objective}
                {["qa", "developer"].includes(n.role) && (
                  <small>
                    写入{" "}
                    {(n.writePaths?.length ? n.writePaths : exec.allowedPaths)?.join("、") || "授权工作区"} ·{" "}
                    {n.timeoutSeconds} 秒
                  </small>
                )}
                {old && JSON.stringify(old.writePaths) !== JSON.stringify(n.writePaths) && (
                  <small>原范围 {old.writePaths?.join("、") || "授权工作区"}</small>
                )}
              </div>
            );
          })}
          <p>验收条件 · {plan.acceptanceCriteria.join("、") || "按项目默认要求"}</p>
          <code>
            {exec.validationCommands?.map((a) => a.join(" ")).join("\n") ||
              "按平台配置或项目清单选择验收命令"}
          </code>
          <small>
            并行上限 {Math.min(exec.maxParallelNodes, 2)} · 最长 {Math.min(exec.maxDurationSeconds, 3600)} 秒
            · 最多修复 {Math.min(exec.maxRepairAttempts, 2)} 次
          </small>
        </details>
      )}
      {review && (
        <p>
          审查 v{review.version} · {short(review.candidate)}{" "}
          {review.candidate !== view.aggregate.candidateHash || review.version !== plan?.version
            ? "（旧版本）"
            : ""}{" "}
          {review.approved ? "通过" : "要求修改"} · {review.summary}
        </p>
      )}
      {latestRun?.error && <p className="flow-error">{latestRun.error}</p>}
    </div>
  );
}

function Resources({ view, busy, run }: Base) {
  const [rows, setRows] = useState<NodeResource[]>();
  const [error, setError] = useState("");
  const [patch, setPatch] = useState("");
  const load = () => {
    setError("");
    void api
      .taskResources(view.task.id)
      .then(setRows)
      .catch((e) => setError(errorMessage(e)));
  };
  return (
    <section className="flow-card">
      <div className="flow-row">
        <b>工作区与资源</b>
        <button className="btn small-btn" onClick={load}>
          预览清理
        </button>
      </div>
      {error && <p className="flow-error">{error}</p>}
      {rows && (
        <small>
          主工作区 {view.latestRun?.worktreePath || "未准备"} · 检查点 {view.checkpoints.length} 个 ·{" "}
          {view.sessionLive ? "执行中，禁止清理" : "执行已结束"}。仅回收已交付、已集成且无本地文件的子工作区。
        </small>
      )}
      {rows?.length === 0 && <small>没有独立的子工作区。</small>}
      {rows?.map((r) => (
        <div key={r.attemptId} className="flow-spec">
          <b>
            {r.nodeId} · {short(r.attemptId)}
          </b>
          <code>{r.branch}</code>
          <small>{r.path}</small>
          <div className="flow-row">
            {r.patch && (
              <button
                className="btn small-btn"
                onClick={() =>
                  void api
                    .taskNodePatch(view.task.id, r.attemptId)
                    .then((v) => setPatch(v.patch || "无文件变化"))
                    .catch((e) => setError(errorMessage(e)))
                }
              >
                查看节点补丁
              </button>
            )}
            {r.reason ? (
              <small>{r.reason}</small>
            ) : (
              <button
                type="button"
                className="btn danger small-btn"
                disabled={busy}
                onClick={async () => {
                  if (
                    (await confirmDialog("确认移除已集成的子工作区与对应分支？\n" + r.path, {
                      title: "回收工作区",
                      kind: "warning",
                      okLabel: "回收",
                      cancelLabel: "取消",
                    })) &&
                    (await run({ action: "release", attemptId: r.attemptId }))
                  )
                    load();
                }}
              >
                回收 {((r.bytes ?? 0) / 1048576).toFixed(2)} MB
              </button>
            )}
          </div>
        </div>
      ))}
      {patch && (
        <>
          <small>仅供比对，节点补丁未经集成验收</small>
          <pre>{patch}</pre>
          <div className="flow-row">
            <button
              className="btn"
              onClick={() => {
                const a = document.createElement("a");
                a.href = URL.createObjectURL(new Blob([patch + "\n"], { type: "text/plain" }));
                a.download = "unverified-node.patch";
                a.click();
                setTimeout(() => URL.revokeObjectURL(a.href), 1000);
              }}
            >
              导出诊断补丁
            </button>
            <button className="btn" onClick={() => setPatch("")}>
              收起
            </button>
          </div>
        </>
      )}
    </section>
  );
}

type PanelProps = Base & {
  draft: string;
  setDraft: (v: string) => void;
  annotations: LineAnnotation[];
  annotationHash: string | null;
  clear: () => void;
  showDiff: () => void;
};
export function CoordinationPanel(props: PanelProps) {
  const { view, busy, run, draft, setDraft, annotations, annotationHash, clear, showDiff } = props;
  const { task, aggregate, sessionLive: live, latestRun } = view;
  const nodes = task.plan?.nodes ?? [];
  const events = aggregate.workflow ?? [];
  const writers = nodes.filter((n) => ["developer", "qa"].includes(n.role));
  const [selection, select] = useState("");
  const [nodeMessage, setNodeMessage] = useState("");
  const [instruction, setInstruction] = useState("");
  const [target, setTarget] = useState("");
  const [scopes, setScopes] = useState<string>();
  const [criteria, setCriteria] = useState<string>();
  const [editingWorkflow, setEditingWorkflow] = useState(false);
  const [comparePatch, setComparePatch] = useState<{ nodeId: string; text: string } | null>(null);
  const candidates = candidateSnapshots(events);
  const lines = (s?: string) =>
    s
      ?.split("\n")
      .map((l) => l.trim())
      .filter(Boolean);
  const owners = annotationOwners(
    events,
    annotations.map((a) => a.file),
    aggregate.candidateHash ?? "",
  );
  const node =
    nodes.find((n) => n.id === selection) ??
    nodes.find((n) => ["失败", "需修改", "待处理", "运行中"].includes(nodeState(view, n))) ??
    writers[0] ??
    nodes[0];
  const targetId =
    target || (owners.length === 1 ? owners[0] : annotations.length ? "" : (writers[0]?.id ?? ""));
  const attempts = view.nodeAttempts.filter((a) => a.nodeId === node?.id);
  const last = attempts.at(-1);
  const held = node && view.heldNodes?.includes(node.id);
  const candidate = aggregate.candidateHash ?? "";
  const stale = annotations.length > 0 && candidate !== annotationHash;
  const governed = task.spec.track === "governed_workflow";
  const canChange =
    !live && !busy && !["DRAFT", "DELIVERING", "DELIVERED", "CANCELLING"].includes(task.status);
  const runId = latestRun?.id ?? "";
  const revision = task.revision;
  return (
    <div className="flow-panel">
      {governed && (
        <>
          <div className="flow-row">
            <GitBranch size={15} />
            <b>执行依赖</b>
            <small>计划 v{task.plan?.version ?? "—"}</small>
            {(!live || task.status === "AWAITING_APPROVAL") &&
              !busy &&
              !["DRAFT", "DELIVERING", "DELIVERED", "CANCELLING"].includes(task.status) &&
              task.spec.execution.workspacePath && (
              <button
                type="button"
                className="btn small-btn"
                onClick={() => setEditingWorkflow(true)}
              >
                <Sliders size={12} /> 拖拽编辑流程
              </button>
            )}
          </div>
          <div className="flow-graph">
            {layers(nodes).map((group, i) => (
              <div key={i}>
                {i > 0 && <ArrowDown className="flow-arrow" size={14} />}
                <div className="flow-layer">
                  {group.map((n) => {
                    const label = nodeState(view, n);
                    return (
                      <button
                        key={n.id}
                        className="flow-node"
                        aria-pressed={n === node}
                        onClick={() => select(n.id)}
                      >
                        <small>
                          {ROLE_LABELS[n.role]} · {n.id}
                        </small>
                        <b>{n.title}</b>
                        <span
                          className={
                            "tone-chip " +
                            (["失败", "需修改", "未通过", "有冲突"].includes(label)
                              ? "error"
                              : label.startsWith("已")
                                ? "ok"
                                : "info")
                          }
                        >
                          {label}
                        </span>
                      </button>
                    );
                  })}
                </div>
              </div>
            ))}
          </div>
          {node && (
            <section className="flow-card">
              <b>{node.title}</b>
              <small>
                依赖 {node.dependsOn.join("、") || "无"} ·{" "}
                {node.writePaths?.join("、") || ROLE_LABELS[node.role]}
              </small>
              <p>{node.objective}</p>
              {attempts.map((a) => {
                const resumeLabel = resumeModeLabel(events, a.id);
                return (
                <details key={a.id} open={a === last}>
                  <summary>
                    执行 {a.attempt} · {short(a.id)} ·{" "}
                    {a.status === "hibernated"
                      ? "已休眠"
                      : a.finishedAt
                        ? Math.round((a.finishedAt - a.startedAt) / 1000) + " 秒"
                        : "等待确认"}
                    {resumeLabel ? ` · ${resumeLabel}` : ""}
                  </summary>
                  <small>{nodeUsage(events, a.id)}</small>
                  <code>{a.branchName}</code>
                  <p>{a.summary || a.error}</p>
                  <small>{a.worktreePath}</small>
                  {events.flatMap((e) =>
                    e.type === "output" && e.attemptId === a.id
                      ? [
                          <small key={a.id}>
                            改动 {e.files.join("、") || "无"} · {short(e.commit)}
                          </small>,
                        ]
                      : [],
                  )}
                  <button
                    className="btn small-btn"
                    onClick={() =>
                      document.getElementById("node-turn-" + a.id)?.scrollIntoView({ block: "center" })
                    }
                  >
                    定位本轮记录
                  </button>
                </details>
                );
              })}
              {events.map((e, i) =>
                "nodeId" in e && e.nodeId === node.id && (e.type === "notice" || e.type === "message") ? (
                  <small key={i}>{e.message}</small>
                ) : null,
              )}
              <div className="flow-row">
                {live && writers.includes(node) && (held || last?.status === "running" || !last) && (
                  <>
                    <button
                      disabled={busy}
                      className="btn"
                      onClick={() => void run({ action: held ? "resume" : "pause", nodeId: node.id, runId })}
                    >
                      {held ? "继续节点" : "暂停节点"}
                    </button>
                    {!held && last?.status === "running" && (
                      <button
                        disabled={busy}
                        className="btn small-btn"
                        title="释放节点进程并保留工作区、检查点与会话 ID"
                        onClick={() => void run({ action: "hibernate", nodeId: node.id, runId })}
                      >
                        <Moon size={12} /> 休眠释放进程
                      </button>
                    )}
                  </>
                )}
                {canChange && writers.includes(node) && last?.status === "hibernated" && task.plan?.frozen && (
                  <>
                    <button
                      className="btn primary small-btn"
                      onClick={() => void run({ action: "wake", nodeId: node.id, revision, fresh: false })}
                    >
                      <Play size={12} /> 唤醒（恢复原会话）
                    </button>
                    <button
                      className="btn small-btn"
                      onClick={() => void run({ action: "wake", nodeId: node.id, revision, fresh: true })}
                    >
                      携带摘要新开
                    </button>
                  </>
                )}
                {canChange &&
                  last &&
                  last.status !== "hibernated" &&
                  task.plan?.frozen &&
                  (writers.includes(node) || node.role === "reviewer") && (
                    <>
                      <button
                        className="btn small-btn"
                        onClick={() => void run({ action: "retry", nodeId: node.id, revision, fresh: true })}
                      >
                        <RotateCcw size={12} />
                        {node.role === "reviewer" ? "只重试审查" : "从集成基线新开"}
                      </button>
                      {writers.includes(node) && last.status !== "unknown" && (
                        <button
                          className="btn small-btn"
                          onClick={() =>
                            void run({ action: "retry", nodeId: node.id, revision, fresh: false })
                          }
                        >
                          沿用原工作区重试
                        </button>
                      )}
                    </>
                  )}
              </div>
              {live && last?.status === "running" && (
                <>
                  <textarea
                    value={nodeMessage}
                    onChange={(e) => setNodeMessage(e.target.value)}
                    placeholder="向当前节点补充要求"
                  />
                  <button
                    type="button"
                    disabled={busy || !nodeMessage.trim()}
                    className="btn"
                    onClick={async () => {
                      if (await run({ action: "message", nodeId: node.id, runId, message: nodeMessage }))
                        setNodeMessage("");
                    }}
                  >
                    发送给 {node.id}
                  </button>
                </>
              )}
            </section>
          )}
          {task.status !== "DELIVERED" && writers.length > 0 && (
            <section className="flow-card">
              <div className="flow-row">
                <b>定向返工 · {short(candidate)}</b>
                <button className="btn small-btn" onClick={showDiff}>
                  查看 Diff
                </button>
              </div>
              <small>
                {annotations.length} 条批注 ·{" "}
                {owners.length === 1
                  ? "归属 " + owners[0]
                  : owners.length
                    ? "混合归属，请指定责任节点"
                    : "未确定归属"}
              </small>
              <select aria-label="返工接收节点" value={targetId} onChange={(e) => setTarget(e.target.value)}>
                <option value="">选择节点</option>
                {writers.map((n) => (
                  <option key={n.id} value={n.id}>
                    {n.title}
                  </option>
                ))}
              </select>
              <textarea
                rows={3}
                value={draft}
                placeholder="说明修复要求，或从 Diff 批量加入行级意见"
                onChange={(e) => setDraft(e.target.value)}
              />
              {stale && <p className="flow-error">候选版本已变化，请清除旧批注并重新定位。</p>}
              <div className="flow-row">
                <button
                  className="btn primary"
                  disabled={
                    !canChange ||
                    !task.plan?.frozen ||
                    !targetId ||
                    !candidate ||
                    stale ||
                    (!annotations.length && !draft.trim())
                  }
                  onClick={async () => {
                    if (
                      await run({
                        action: "rework",
                        revision,
                        nodeId: targetId,
                        message: draft,
                        candidate,
                        annotations,
                      })
                    )
                      clear();
                  }}
                >
                  发回修复并重验
                </button>
                {view.latestRun?.worktreePath && (
                  <button
                    type="button"
                    className="btn"
                    disabled={busy || live}
                    onClick={() =>
                      void api.taskOpenTerminal(task.id).catch((e) => toast(errorMessage(e), true))
                    }
                  >
                    我来改 · 打开终端
                  </button>
                )}
                {annotations.length > 0 && (
                  <button className="btn" onClick={clear}>
                    清除草稿
                  </button>
                )}
              </div>
              {unresolved(events).map((e) => (
                <div key={e.id} className="flow-spec">
                  <b>{e.nodeId} · 待复核</b>
                  <p>{e.message}</p>
                  {e.annotations.map((a, i) => (
                    <p key={i}>
                      {a.file} L{a.newLine ?? a.oldLine} · {a.comment}
                    </p>
                  ))}
                  <button
                    className="btn"
                    disabled={!canChange}
                    onClick={() => void run({ action: "resolve", id: e.id, candidate })}
                  >
                    已核实，解决意见
                  </button>
                </div>
              ))}
            </section>
          )}
          {candidates.length > 0 && (
            <section className="flow-card">
              <b>同题多方案比较（同基线 · 同标准独立验收）</b>
              <small>两套候选互斥隔离，请对比独立验收结果与差异后手选其一合入主候选进入审查。</small>
              <div className="compare-grid">
                {candidates.map((c) => (
                  <div key={c.attemptId} className={`compare-item${c.selected ? " selected" : ""}`}>
                    <div className="flow-row flow-between">
                      <b>{c.nodeId}</b>
                      <span className={`tone-chip ${c.validationPassed ? "ok" : "error"}`}>
                        {c.validationPassed ? "验收通过" : "验收未通过"}
                      </span>
                    </div>
                    <small>{nodeUsage(events, c.attemptId)}</small>
                    <small>改动：{c.files.join("、") || "无"}</small>
                    <small>{c.validationSummary || "已完成独立验收"}</small>
                    <p>{c.diffSummary}</p>
                    <div className="flow-row">
                      <button
                        type="button"
                        className="btn small-btn"
                        onClick={() =>
                          void api
                            .taskNodePatch(task.id, c.attemptId)
                            .then(
                              (v) => setComparePatch({ nodeId: c.nodeId, text: v.patch || "无文件变化" }),
                              (e) => toast(errorMessage(e), true),
                            )
                        }
                      >
                        查看补丁
                      </button>
                      {c.selected ? (
                        <span className="tone-chip ok">
                          <CheckCircle2 size={11} /> 已选定
                        </span>
                      ) : (
                        <button
                          type="button"
                          className="btn primary small-btn"
                          disabled={!canChange}
                          onClick={() =>
                            void run({
                              action: "selectCandidate",
                              revision,
                              nodeId: c.nodeId,
                              attemptId: c.attemptId,
                            })
                          }
                        >
                          选用此方案
                        </button>
                      )}
                    </div>
                  </div>
                ))}
              </div>
              {comparePatch && (
                <>
                  <small>{comparePatch.nodeId} 候选补丁预览</small>
                  <pre>{comparePatch.text}</pre>
                  <button type="button" className="btn small-btn" onClick={() => setComparePatch(null)}>
                    收起补丁
                  </button>
                </>
              )}
            </section>
          )}
          <Resources {...props} />
        </>
      )}
      {task.status !== "DELIVERED" && (
        <section className="flow-card">
          <b>{governed ? "调整分工" : "升级为多节点计划"}</b>
          <small>
            保留任务上下文和检查点。按需分工最多同时运行两个节点，需重新确认范围、成本与验收条件。
          </small>
          {live && <p>如需变更，请先暂停任务并等待当前执行停止。</p>}
          <textarea
            value={instruction}
            onChange={(e) => setInstruction(e.target.value)}
            rows={3}
            placeholder="例如，新增一个测试节点，保持接口不变"
          />
          <details>
            <summary>修改写入范围或验收条件</summary>
            <label>
              相对文件或目录，每行一项。清空会扩大到整个授权工作区。
              <textarea
                value={scopes ?? task.spec.execution.allowedPaths?.join("\n") ?? ""}
                onChange={(e) => setScopes(e.target.value)}
              />
            </label>
            <label>
              验收条件，每行一项。独立验收命令保持不变。
              <textarea
                value={criteria ?? task.spec.acceptanceCriteria.join("\n")}
                onChange={(e) => setCriteria(e.target.value)}
              />
            </label>
          </details>
          <div className="flow-row">
            {[true, false].map((dynamic) => (
              <button
                className={"btn " + (dynamic ? "primary" : "")}
                key={String(dynamic)}
                disabled={!canChange || !task.spec.execution.workspacePath}
                onClick={() =>
                  void run({
                    action: "replan",
                    dynamic,
                    revision,
                    instruction,
                    allowedPaths: lines(scopes),
                    criteria: lines(criteria),
                  })
                }
              >
                {dynamic ? "生成动态方案" : "使用固定分工"}
              </button>
            ))}
          </div>
        </section>
      )}
      {editingWorkflow && (
        <WorkflowEditor
          title="拖拽式编辑当前任务工作流"
          initialSummary={task.plan?.summary ?? task.objective}
          initialNodes={task.plan?.nodes ?? []}
          allowedPaths={task.spec.execution.allowedPaths ?? []}
          busy={busy}
          submitLabel="提交为新版计划"
          onClose={() => setEditingWorkflow(false)}
          onSubmit={async (summary, editedNodes) => {
            if (
              await run({
                action: "editPlan",
                revision,
                summary,
                nodes: editedNodes,
                allowedPaths: lines(scopes),
                criteria: lines(criteria),
              })
            ) {
              setEditingWorkflow(false);
            }
          }}
        />
      )}
    </div>
  );
}
