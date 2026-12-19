import { useMemo, useState } from "react";
import { ArrowDown, GitBranch, Plus, Trash2, Unlink } from "lucide-react";
import type { PlanNode } from "../../api";
import { Modal } from "../../components/common";
import { ROLE_LABELS } from "./taskPresentation";
import {
  addEditorNode,
  connectDependency,
  disconnectDependency,
  editableNodesFromPlan,
  moveNodeToLayer,
  removeEditorNode,
  validateEditorGraph,
} from "./workflowGraph";
import "./intelligence.css";

interface Props {
  title?: string;
  initialSummary: string;
  initialNodes: PlanNode[];
  allowedPaths?: string[];
  busy?: boolean;
  submitLabel?: string;
  onClose: () => void;
  onSubmit: (summary: string, nodes: PlanNode[]) => Promise<void> | void;
}

/** 拖拽式可视工作流 DAG 编辑器：拖拽连线、按阶段列重排、实时校验无环与写路径隔离。 */
export function WorkflowEditor({
  title = "拖拽式工作流编辑器",
  initialSummary,
  initialNodes,
  allowedPaths = [],
  busy = false,
  submitLabel = "保存为新版计划",
  onClose,
  onSubmit,
}: Props) {
  const [initialState] = useState(() => {
    const base = editableNodesFromPlan(initialNodes);
    const seedNodes = base.length > 0 ? base : addEditorNode([], "developer");
    return {
      summary: initialSummary || "自定义多节点协作流程",
      nodes: seedNodes,
      snapshot: JSON.stringify({ summary: initialSummary || "自定义多节点协作流程", nodes: seedNodes }),
    };
  });
  const [summary, setSummary] = useState(initialState.summary);
  const [nodes, setNodes] = useState<PlanNode[]>(initialState.nodes);
  const [selectedId, setSelectedId] = useState<string>(() => initialState.nodes[0]?.id ?? "");
  const [draggingId, setDraggingId] = useState<string | null>(null);
  const [dropTarget, setDropTarget] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  const dirty = useMemo(
    () => JSON.stringify({ summary, nodes }) !== initialState.snapshot,
    [summary, nodes, initialState.snapshot],
  );
  const validation = useMemo(() => validateEditorGraph(nodes, allowedPaths), [nodes, allowedPaths]);
  const selected = useMemo(
    () => nodes.find((n) => n.id === selectedId) ?? nodes[0] ?? null,
    [nodes, selectedId],
  );

  const patchNode = (id: string, patch: Partial<PlanNode>) => {
    setNodes((prev) => prev.map((n) => (n.id === id ? { ...n, ...patch } : n)));
  };

  const renameNode = (oldId: string, nextId: string) => {
    const clean = nextId.toLowerCase().replace(/[^a-z0-9-]/g, "");
    setNodes((prev) =>
      prev.map((n) => ({
        ...n,
        id: n.id === oldId ? clean : n.id,
        dependsOn: n.dependsOn.map((d) => (d === oldId ? clean : d)),
      })),
    );
    if (selectedId === oldId) setSelectedId(clean);
  };

  return (
    <Modal
      title={title}
      onClose={onClose}
      wide
      dirty={dirty}
      busy={busy}
      footer={
        <>
          <button type="button" className="btn subtle" disabled={busy} onClick={onClose}>
            取消
          </button>
          <button
            type="button"
            className="btn primary"
            disabled={busy || !validation.valid || !summary.trim()}
            onClick={() => void onSubmit(summary.trim(), nodes)}
          >
            {busy ? "提交中…" : submitLabel}
          </button>
        </>
      }
    >
      <div className="wf-editor-shell">
        <div className="wf-editor-canvas">
          <div className="flow-row flow-between">
            <div className="flow-row">
              <GitBranch size={15} />
              <b>执行阶段画布</b>
              <small className="muted">拖到另一节点建立依赖，或拖到阶段列调整并行/串行顺序</small>
            </div>
            <div className="flow-row">
              <button
                type="button"
                className="btn small-btn"
                disabled={nodes.length >= 8}
                onClick={() => {
                  const next = addEditorNode(nodes, "developer");
                  setNodes(next);
                  setSelectedId(next.at(-1)?.id ?? "");
                  setNotice(null);
                }}
              >
                <Plus size={13} /> 开发节点
              </button>
              <button
                type="button"
                className="btn small-btn"
                disabled={nodes.length >= 8}
                onClick={() => {
                  const next = addEditorNode(nodes, "qa");
                  setNodes(next);
                  setSelectedId(next.at(-1)?.id ?? "");
                  setNotice(null);
                }}
              >
                <Plus size={13} /> 测试节点
              </button>
            </div>
          </div>

          <label className="wf-field">
            <span>计划摘要</span>
            <input
              value={summary}
              onChange={(e) => setSummary(e.target.value)}
              placeholder="概括本次多节点分工目标与接口约定"
            />
          </label>

          {notice && <p className="flow-error small" role="alert">{notice}</p>}

          <div className="wf-stages">
            {validation.layers.map((stage, stageIdx) => (
              <div key={stageIdx}>
                {stageIdx > 0 && <ArrowDown className="flow-arrow" size={14} />}
                <div
                  className={`wf-stage${dropTarget === `stage:${stageIdx}` ? " drop-active" : ""}`}
                  onDragOver={(e) => {
                    e.preventDefault();
                    setDropTarget(`stage:${stageIdx}`);
                  }}
                  onDragLeave={() => setDropTarget((cur) => (cur === `stage:${stageIdx}` ? null : cur))}
                  onDrop={(e) => {
                    e.preventDefault();
                    const src = draggingId || e.dataTransfer.getData("text/plain");
                    setDropTarget(null);
                    setDraggingId(null);
                    if (src) {
                      setNodes((prev) => moveNodeToLayer(prev, src, stageIdx));
                      setNotice(null);
                    }
                  }}
                >
                  <div className="wf-stage-head">
                    <small>阶段 {stageIdx + 1} · 可并行（{stage.length} 个节点）</small>
                  </div>
                  <div className="flow-layer">
                    {stage.map((n, nodeIdx) => (
                      <div
                        key={`${stageIdx}-${nodeIdx}-${n.id}`}
                        role="button"
                        tabIndex={0}
                        draggable
                        onDragStart={(e) => {
                          setDraggingId(n.id);
                          e.dataTransfer.setData("text/plain", n.id);
                          e.dataTransfer.effectAllowed = "move";
                        }}
                        onDragEnd={() => {
                          setDraggingId(null);
                          setDropTarget(null);
                        }}
                        onDragOver={(e) => {
                          e.preventDefault();
                          e.stopPropagation();
                          if (draggingId && draggingId !== n.id) {
                            setDropTarget(`node:${n.id}`);
                          }
                        }}
                        onDrop={(e) => {
                          e.preventDefault();
                          e.stopPropagation();
                          const src = draggingId || e.dataTransfer.getData("text/plain");
                          setDropTarget(null);
                          setDraggingId(null);
                          if (src && src !== n.id) {
                            const res = connectDependency(nodes, src, n.id);
                            setNodes(res.nodes);
                            setNotice(res.error);
                          }
                        }}
                        onClick={() => setSelectedId(n.id)}
                        onKeyDown={(e) => {
                          if (e.key === "Enter" || e.key === " ") {
                            e.preventDefault();
                            setSelectedId(n.id);
                          }
                        }}
                        className={`flow-node wf-draggable${
                          dropTarget === `node:${n.id}` ? " drop-active" : ""
                        }`}
                        aria-pressed={selected?.id === n.id}
                        aria-label={`选择节点 ${n.title || n.id}（${ROLE_LABELS[n.role]}）`}
                      >
                        <small>
                          {ROLE_LABELS[n.role]} · {n.id}
                        </small>
                        <b>{n.title || "未命名节点"}</b>
                        <small>{(n.writePaths ?? []).join("、") || "未声明写路径"}</small>
                        {n.dependsOn.length > 0 && (
                          <div className="flow-row">
                            {n.dependsOn.map((dep) => (
                              <button
                                key={dep}
                                type="button"
                                className="pill small wf-dep-chip"
                                title={`点击断开对 ${dep} 的依赖`}
                                aria-label={`断开对 ${dep} 的依赖`}
                                onClick={(e) => {
                                  e.stopPropagation();
                                  setNodes((prev) => disconnectDependency(prev, dep, n.id));
                                }}
                              >
                                ← {dep} <Unlink size={10} />
                              </button>
                            ))}
                          </div>
                        )}
                      </div>
                    ))}
                  </div>
                </div>
              </div>
            ))}

            <div
              className={`wf-stage wf-stage-new${dropTarget === "stage:new" ? " drop-active" : ""}`}
              onDragOver={(e) => {
                e.preventDefault();
                setDropTarget("stage:new");
              }}
              onDragLeave={() => setDropTarget((cur) => (cur === "stage:new" ? null : cur))}
              onDrop={(e) => {
                e.preventDefault();
                const src = draggingId || e.dataTransfer.getData("text/plain");
                setDropTarget(null);
                setDraggingId(null);
                if (src) {
                  setNodes((prev) => moveNodeToLayer(prev, src, validation.layers.length));
                  setNotice(null);
                }
              }}
            >
              <small className="muted">拖到此处新建下游串行阶段（依赖当前末层节点）</small>
            </div>
          </div>

          <div className={`wf-status ${validation.valid ? "ok" : "err"}`}>
            {validation.valid ? (
              <span>
                DAG 校验通过（{nodes.length} 个执行节点 · {validation.layers.length} 个阶段 ·
                宿主自动衔接集成、审查与独立验收）
              </span>
            ) : (
              <ul>
                {validation.errors.map((err, i) => (
                  <li key={i}>{err}</li>
                ))}
              </ul>
            )}
          </div>
        </div>

        {selected && (
          <aside className="wf-editor-inspector">
            <div className="flow-row flow-between">
              <b>节点属性</b>
              <button
                type="button"
                className="btn small-btn"
                disabled={nodes.length <= 1}
                onClick={() => {
                  const next = removeEditorNode(nodes, selected.id);
                  setNodes(next);
                  setSelectedId(next[0]?.id ?? "");
                }}
              >
                <Trash2 size={12} /> 删除
              </button>
            </div>
            <label className="wf-field">
              <span>节点 ID（小写字母/数字/短横线）</span>
              <input value={selected.id} onChange={(e) => renameNode(selected.id, e.target.value)} />
            </label>
            <label className="wf-field">
              <span>标题</span>
              <input
                value={selected.title}
                onChange={(e) => patchNode(selected.id, { title: e.target.value })}
              />
            </label>
            <label className="wf-field">
              <span>角色</span>
              <select
                value={selected.role}
                onChange={(e) =>
                  patchNode(selected.id, { role: e.target.value as "developer" | "qa" })
                }
              >
                <option value="developer">开发（developer）</option>
                <option value="qa">测试（qa）</option>
              </select>
            </label>
            <label className="wf-field">
              <span>职责说明</span>
              <textarea
                rows={3}
                value={selected.objective ?? ""}
                onChange={(e) => patchNode(selected.id, { objective: e.target.value })}
              />
            </label>
            <label className="wf-field">
              <span>写入路径（每行一个相对路径）</span>
              <textarea
                rows={3}
                value={(selected.writePaths ?? []).join("\n")}
                onChange={(e) =>
                  patchNode(selected.id, {
                    writePaths: e.target.value
                      .split("\n")
                      .map((s) => s.trim())
                      .filter(Boolean),
                  })
                }
              />
            </label>
            <div className="flow-row">
              <label className="wf-field flow-flex-1">
                <span>超时（秒）</span>
                <input
                  type="number"
                  min={10}
                  max={3600}
                  value={selected.timeoutSeconds}
                  onChange={(e) =>
                    patchNode(selected.id, {
                      timeoutSeconds: Math.max(10, Math.min(3600, Number(e.target.value) || 1800)),
                    })
                  }
                />
              </label>
              <label className="wf-field flow-flex-1">
                <span>最多尝试</span>
                <input
                  type="number"
                  min={1}
                  max={3}
                  value={selected.maxAttempts}
                  onChange={(e) =>
                    patchNode(selected.id, {
                      maxAttempts: Math.max(1, Math.min(3, Number(e.target.value) || 2)),
                    })
                  }
                />
              </label>
            </div>
            <div className="wf-field">
              <span>前置依赖（点击切换或直接拖拽连线）</span>
              <div className="flow-row">
                {nodes
                  .filter((other) => other.id !== selected.id)
                  .map((other) => {
                    const checked = selected.dependsOn.includes(other.id);
                    return (
                      <button
                        type="button"
                        key={other.id}
                        aria-pressed={checked}
                        className={`btn small-btn${checked ? " on" : ""}`}
                        onClick={() => {
                          if (checked) {
                            setNodes((prev) => disconnectDependency(prev, other.id, selected.id));
                            setNotice(null);
                          } else {
                            const res = connectDependency(nodes, other.id, selected.id);
                            setNodes(res.nodes);
                            setNotice(res.error);
                          }
                        }}
                      >
                        {other.id}
                      </button>
                    );
                  })}
              </div>
            </div>
          </aside>
        )}
      </div>
    </Modal>
  );
}
