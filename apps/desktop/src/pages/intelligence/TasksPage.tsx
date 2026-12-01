import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { ListPlus, Pencil, Plus, RotateCcw, Search, Sparkles, Trash2, XCircle } from "lucide-react";
import { api, errorMessage, TASKS_EVENT, type ObjectLink, type Task } from "../../api";
import { ErrorBox, Modal, Skeleton } from "../../components/common";
import { ResizableSplit } from "../../components/ResizableSplit";
import { toast } from "../../components/Toast";
import { formatTime } from "../../lib/format";
import { useNav } from "../../state/nav";
import { backlinkTarget } from "../workspace/Backlinks";
import { DelegateTaskDialog } from "./DelegateTaskDialog";
import { STATUS_LABEL, TASK_QUEUE_HINT } from "./taskPresentation";

const FINISHED = new Set<Task["status"]>(["DELIVERED", "FAILED", "CANCELLED"]);
const LINK_LABEL: Record<string, string> = { todo: "待办", doc: "文档", jira: "Jira", gitlab: "GitLab", task: "自主任务" };
type LinkResult = { taskId: string; links: ObjectLink[] } | { taskId: string; error: string };

/** 自主任务列表与详情页（PRD §4.2 / §6.1 / TK-01）。 */
export function TasksPage() {
  const { current, navigate } = useNav();
  const [tasks, setTasks] = useState<Task[] | null>(null);
  const [selectedId, setSelectedId] = useState<string | null>(current.taskId ?? null);
  const [linkResult, setLinkResult] = useState<LinkResult | null>(null);
  const [filter, setFilter] = useState("");
  const [statusFilter, setStatusFilter] = useState<"all" | "active" | "done">("all");
  const [editor, setEditor] = useState<{ draft?: Task } | null>(null);
  const [deleting, setDeleting] = useState<Task | null>(null);
  const [acting, setActing] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const listRequest = useRef(0);

  const load = useCallback(async () => {
    const requestId = ++listRequest.current;
    try {
      const list = await api.taskList();
      if (requestId !== listRequest.current) return;
      setTasks(list);
      setError(null);
      setSelectedId((prev) => (prev && list.some((t) => t.id === prev) ? prev : list[0]?.id ?? null));
    } catch (e) {
      if (requestId === listRequest.current) setError(errorMessage(e));
    }
  }, []);

  useEffect(() => {
    void load();
    const unsubscribe = api.subscribe(TASKS_EVENT, () => void load());
    return () => {
      listRequest.current++;
      unsubscribe();
    };
  }, [load]);

  useEffect(() => {
    if (current.page === "tasks" && current.taskId) setSelectedId(current.taskId);
  }, [current]);

  const selected = useMemo(() => tasks?.find((t) => t.id === selectedId) ?? null, [tasks, selectedId]);
  const taskId = selected?.id;
  const currentLinks = taskId && linkResult?.taskId === taskId ? linkResult : null;
  const links = currentLinks && "links" in currentLinks ? currentLinks.links : [];

  useEffect(() => {
    if (!taskId) return;
    let active = true;
    api.objectLinksFor("task", taskId).then(
      (links) => { if (active) setLinkResult({ taskId, links }); },
      (e) => { if (active) setLinkResult({ taskId, error: errorMessage(e) }); },
    );
    return () => { active = false; };
  }, [taskId]);

  const visible = useMemo(() => {
    const q = filter.trim().toLowerCase();
    return (tasks ?? []).filter((t) => {
      if (statusFilter === "active" && FINISHED.has(t.status)) return false;
      if (statusFilter === "done" && !FINISHED.has(t.status)) return false;
      return !q || `${t.title} ${t.objective} ${STATUS_LABEL[t.status]} ${t.status}`.toLowerCase().includes(q);
    });
  }, [tasks, filter, statusFilter]);

  const runAction = async (action: () => Promise<Task>) => {
    setActing(true);
    try {
      await action();
      await load();
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setActing(false);
    }
  };

  const openLink = async (peerType: string, peerId: string) => {
    try {
      if (peerType === "doc") {
        const doc = await api.wsDoc(peerId);
        if (!doc) throw new Error("关联文档已删除或不可用");
        if (doc.kind === "daily") throw new Error("关联来源是历史日记，当前版本已移除日记页面");
        navigate(backlinkTarget({ itemType: "doc", id: doc.id, kind: doc.kind }));
      } else if (peerType === "todo") {
        navigate({ page: "todos", todoId: peerId });
      } else if (peerType === "jira") {
        navigate({ page: "jira", issueKey: peerId });
      } else if (peerType === "task") {
        navigate({ page: "tasks", taskId: peerId });
      }
    } catch (e) {
      setError(errorMessage(e));
    }
  };

  return (
    <ResizableSplit paneKey="tasks" label="自主任务列表" list={<>
        <div className="list-toolbar">
          <div className="list-meta">
            <div className="segmented">
              <button className={statusFilter === "all" ? "active" : ""} onClick={() => setStatusFilter("all")}>
                全部 {tasks ? <span className="seg-count">{tasks.length}</span> : null}
              </button>
              <button className={statusFilter === "active" ? "active" : ""} onClick={() => setStatusFilter("active")}>
                进行中
              </button>
              <button className={statusFilter === "done" ? "active" : ""} onClick={() => setStatusFilter("done")}>
                已结束
              </button>
            </div>
            <span className="spacer" />
            <button className="btn primary icon" title="新建自主任务" onClick={() => setEditor({})}>
              <Plus size={16} />
            </button>
          </div>
          <div className="input-icon">
            <Search size={14} />
            <input value={filter} placeholder="筛选自主任务" onChange={(e) => setFilter(e.target.value)} />
          </div>
        </div>

        {error && <ErrorBox message={error} onRetry={load} />}
        {!tasks && !error && <div style={{ padding: 14 }}><Skeleton lines={5} /></div>}

        <ul className="doc-list">
          {visible.map((t) => (
            <li key={t.id}>
              <button className={`doc-item${selected?.id === t.id ? " selected" : ""}`} onClick={() => setSelectedId(t.id)}>
                <span className="doc-item-title">
                  <Sparkles size={13} className="muted" />
                  <span className="ellipsis grow">{t.title}</span>
                  <span className="pill small">{STATUS_LABEL[t.status]}</span>
                </span>
                <span className="doc-item-excerpt muted small">{t.objective}</span>
                <span className="muted small">
                  {t.spec.workflowId} · v{t.revision} · {formatTime(new Date(t.updatedAt).toISOString())}
                </span>
              </button>
            </li>
          ))}
          {tasks && visible.length === 0 && (
            <li className="muted list-empty">
              还没有自主任务。可直接手工创建，或在待办、笔记、知识库中点击“交给 Seevon 执行”。
            </li>
          )}
        </ul>
      </>}>

      <section className="detail-pane">
        {!selected ? (
          <div className="detail-body empty-center" style={{ padding: 40, textAlign: "center" }}>
            <Sparkles size={28} className="muted" />
            <h2>自主任务工作台</h2>
            <p className="muted small" style={{ maxWidth: 420, margin: "8px auto 16px" }}>
              可以直接创建任务并保存草稿。{TASK_QUEUE_HINT}
            </p>
            <button className="btn primary" onClick={() => setEditor({})}>
              <Plus size={15} /> 新建自主任务
            </button>
          </div>
        ) : (
          <div className="detail-body" style={{ display: "flex", flexDirection: "column", gap: 16 }}>
            <header className="page-header task-header">
              <div>
                <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                  <h1>{selected.title}</h1>
                  <span className="pill">{STATUS_LABEL[selected.status]}</span>
                  <span className="muted small">rev.{selected.revision}</span>
                </div>
                <p className="muted small">
                  工作流：{selected.spec.workflowId} · 运行形态：{selected.spec.execution.runtime} · 更新于 {formatTime(new Date(selected.updatedAt).toISOString())}
                </p>
              </div>
              <div className="row-actions">
                {selected.status === "DRAFT" && (
                  <button className="btn" disabled={acting} onClick={() => setEditor({ draft: selected })}>
                    <Pencil size={14} /> 编辑草稿
                  </button>
                )}
                {(selected.status === "DRAFT" || selected.status === "FAILED" || selected.status === "CANCELLED") && (
                  <button className="btn primary" aria-describedby="task-queue-hint" disabled={acting} onClick={() => void runAction(() => api.taskTransitionStatus(selected.id, "QUEUED", selected.revision))}>
                    {selected.status === "DRAFT" ? <ListPlus size={14} /> : <RotateCcw size={14} />}
                    {selected.status === "DRAFT" ? "加入待处理队列" : "重新加入队列"}
                  </button>
                )}
                {!FINISHED.has(selected.status) && selected.status !== "CANCELLING" && (
                  <button className="btn" disabled={acting} onClick={() => void runAction(() => api.taskCancel(selected.id, selected.revision))}>
                    <XCircle size={14} /> 取消任务
                  </button>
                )}
                <button className="btn subtle icon" title="删除任务" aria-label="删除任务" disabled={acting} onClick={() => setDeleting(selected)}>
                  <Trash2 size={15} />
                </button>
              </div>
            </header>
            <p id="task-queue-hint" className="muted small">{TASK_QUEUE_HINT}</p>

            <div className="card">
              <h3>任务目标</h3>
              <p style={{ whiteSpace: "pre-wrap", marginTop: 6 }}>{selected.objective}</p>
            </div>

            <div className="card" style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 12 }}>
              <div>
                <h3>审批与交付策略</h3>
                <ul className="muted small" style={{ marginTop: 6, paddingLeft: 18 }}>
                  <li>方案审批：{selected.spec.approval.planRequired ? "必须人工审批" : "按项目默认策略"}</li>
                  <li>交付审批：{selected.spec.approval.deliveryRequired ? "必须人工确认（禁止自动合并保护分支）" : "自动交付"}</li>
                  <li>期望交付物：{selected.spec.deliverables.join("、") || "执行摘要"}</li>
                </ul>
              </div>
              <div>
                <h3>执行边界</h3>
                <ul className="muted small" style={{ marginTop: 6, paddingLeft: 18 }}>
                  <li>工作区：{selected.spec.execution.workspacePath || "待 M2 本地 Agent Gateway 绑定"}</li>
                  <li>最大并行节点：{selected.spec.execution.maxParallelNodes} · 最大修复尝试：{selected.spec.execution.maxRepairAttempts}</li>
                  <li>超时上限：{Math.round(selected.spec.execution.maxDurationSeconds / 60)} 分钟</li>
                </ul>
              </div>
            </div>

            {selected.spec.acceptanceCriteria.length > 0 && (
              <div className="card">
                <h3>验收标准</h3>
                <ul style={{ marginTop: 6, paddingLeft: 18 }}>
                  {selected.spec.acceptanceCriteria.map((c, idx) => (
                    <li key={idx}>{c}</li>
                  ))}
                </ul>
              </div>
            )}

            {currentLinks && "error" in currentLinks && <ErrorBox message={currentLinks.error} />}
            {links.length > 0 && (
              <div className="card">
                <h3>关联工作对象</h3>
                <ul className="links" style={{ marginTop: 6 }}>
                  {links.map((l) => {
                    const isSource = l.sourceType === "task" && l.sourceId === selected.id;
                    const peerType = isSource ? l.targetType : l.sourceType;
                    const peerId = isSource ? l.targetId : l.sourceId;
                    const source = selected.spec.source;
                    const title = source.refId === peerId ? source.refTitle || peerId : peerId;
                    const navigable = ["todo", "doc", "jira", "task"].includes(peerType);
                    return (
                      <li key={`${l.sourceType}:${l.sourceId}:${l.targetType}:${l.targetId}:${l.relation}`}>
                        <span className="pill small">{LINK_LABEL[peerType] ?? peerType}</span>
                        {navigable
                          ? <button className="link grow ellipsis" onClick={() => void openLink(peerType, peerId)}>{title}</button>
                          : <span className="grow ellipsis">{title}</span>}
                        <span className="muted small">{l.relation === "delegated_to" ? "任务来源" : l.relation}</span>
                      </li>
                    );
                  })}
                </ul>
              </div>
            )}

          </div>
        )}
      </section>

      {editor && <DelegateTaskDialog draft={editor.draft} onClose={() => setEditor(null)} onSaved={(task) => {
        setSelectedId(task.id);
        void load();
      }} />}
      {deleting && <DeleteTaskDialog task={deleting} onClose={() => setDeleting(null)} onDeleted={() => {
        setDeleting(null);
        void load();
      }} />}
    </ResizableSplit>
  );
}

function DeleteTaskDialog({ task, onClose, onDeleted }: { task: Task; onClose: () => void; onDeleted: () => void }) {
  const [impact, setImpact] = useState<{ links: number; approvals: number; artifacts: number } | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [loadingError, setLoadingError] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let active = true;
    setLoadingError(null);
    Promise.all([api.objectLinksFor("task", task.id), api.taskApprovals(task.id), api.artifactList(task.id)]).then(
      ([links, approvals, artifacts]) => {
        if (active) setImpact({ links: links.length, approvals: approvals.length, artifacts: artifacts.length });
      },
      (e) => { if (active) setLoadingError(errorMessage(e)); },
    );
    return () => { active = false; };
  }, [task.id, attempt]);

  const confirmDelete = async () => {
    if (!impact || busy) return;
    setBusy(true);
    setError(null);
    try {
      await api.taskDelete(task.id);
      toast("已删除任务");
      onDeleted();
    } catch (e) {
      setError(errorMessage(e));
      setBusy(false);
    }
  };

  return (
    <Modal
      title="删除任务"
      onClose={onClose}
      busy={busy}
      notice={error && <ErrorBox message={error} />}
      footer={
        <>
          <button className="btn" onClick={onClose} disabled={busy}>取消</button>
          <button className="btn danger" onClick={() => void confirmDelete()} disabled={busy || !impact}>
            {busy ? "删除中…" : "确认删除"}
          </button>
        </>
      }
    >
      <p>将永久删除「<strong>{task.title}</strong>」及其相关记录。</p>
      {impact && <p className="muted">同时删除 {impact.links} 条关联、{impact.approvals} 条审批记录和 {impact.artifacts} 条交付物记录。</p>}
      {loadingError && <ErrorBox message={loadingError} onRetry={() => setAttempt((n) => n + 1)} />}
      {!impact && !loadingError && <Skeleton lines={2} />}
    </Modal>
  );
}
