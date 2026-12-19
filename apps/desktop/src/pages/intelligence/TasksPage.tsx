import "./intelligence.css";
import { Time } from "../../components/Time";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { GitBranch, Layers, Plus, Search, Sparkles } from "lucide-react";
import { api, errorMessage, TASKS_EVENT, type AgentProfile, type Task } from "../../api";
import { ErrorBox, Modal, Skeleton } from "../../components/common";
import type { DelegateSeed } from "../../components/DelegateTaskGate";
import { ResizableSplit } from "../../components/ResizableSplit";
import { toast } from "../../components/Toast";
import { useNav } from "../../state/nav";
import { DelegateTaskDialog } from "./DelegateTaskDialog";
import { FastThreadComposer } from "./FastThreadComposer";
import { CreateTaskGroupDialog, TaskGroupsPanel } from "./TaskGroupsPanel";
import { STATUS_LABEL, TASK_QUEUE_HINT, TRACK_LABELS } from "./taskPresentation";
import { TaskStatusPill } from "./TaskStatusPill";
import { TaskWorkbench } from "./TaskWorkbench";

const FINISHED = new Set<Task["status"]>(["DELIVERED", "FAILED", "CANCELLED"]);
const ATTENTION = new Set<Task["status"]>(["NEEDS_INPUT", "AWAITING_APPROVAL", "FAILED"]);

/** 自主任务三栏执行工作台（PRD §4.2 / §5.1 / §6.1 / TK-01）。 */
export function TasksPage() {
  const { current } = useNav();
  const [tasks, setTasks] = useState<Task[] | null>(null);
  const [profiles, setProfiles] = useState<AgentProfile[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(current.taskId ?? null);
  const [filter, setFilter] = useState("");
  const [statusFilter, setStatusFilter] = useState<"all" | "active" | "attention" | "done">("all");
  const [editor, setEditor] = useState<{ draft?: Task; seed?: DelegateSeed } | null>(null);
  const [showGroups, setShowGroups] = useState(false);
  const [creatingGroup, setCreatingGroup] = useState(false);
  const [deleting, setDeleting] = useState<Task | null>(null);
  const [error, setError] = useState<string | null>(null);
  const listRequest = useRef(0);

  const load = useCallback(async () => {
    const requestId = ++listRequest.current;
    try {
      const [list, profs] = await Promise.all([
        api.taskList(),
        api.agentProfiles().catch((): AgentProfile[] => []),
      ]);
      if (requestId !== listRequest.current) return;
      setTasks(list);
      setProfiles(profs.filter((p) => p.enabled));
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
  const attentionCount = useMemo(
    () => (tasks ?? []).filter((t) => ATTENTION.has(t.status)).length,
    [tasks],
  );

  const visible = useMemo(() => {
    const q = filter.trim().toLowerCase();
    return (tasks ?? []).filter((t) => {
      if (statusFilter === "active" && FINISHED.has(t.status)) return false;
      if (statusFilter === "attention" && !ATTENTION.has(t.status)) return false;
      if (statusFilter === "done" && !FINISHED.has(t.status)) return false;
      return !q || `${t.title} ${t.objective} ${STATUS_LABEL[t.status]} ${t.status}`.toLowerCase().includes(q);
    });
  }, [tasks, filter, statusFilter]);

  return (
    <ResizableSplit
      paneKey="tasks"
      label="自主任务列表"
      list={
        <>
          <div className="list-toolbar">
            <div className="tasks-toolbar-head">
              <div className="segmented" role="tablist" aria-label="任务状态筛选">
                <button
                  type="button"
                  role="tab"
                  aria-selected={statusFilter === "all"}
                  className={statusFilter === "all" ? "active" : ""}
                  onClick={() => setStatusFilter("all")}
                >
                  全部 {tasks ? <span className="seg-count">{tasks.length}</span> : null}
                </button>
                <button
                  type="button"
                  role="tab"
                  aria-selected={statusFilter === "active"}
                  className={statusFilter === "active" ? "active" : ""}
                  onClick={() => setStatusFilter("active")}
                >
                  运行中
                </button>
                <button
                  type="button"
                  role="tab"
                  aria-selected={statusFilter === "attention"}
                  className={statusFilter === "attention" ? "active" : ""}
                  onClick={() => setStatusFilter("attention")}
                >
                  待处理 {attentionCount > 0 ? <span className="seg-count">{attentionCount}</span> : null}
                </button>
                <button
                  type="button"
                  role="tab"
                  aria-selected={statusFilter === "done"}
                  className={statusFilter === "done" ? "active" : ""}
                  onClick={() => setStatusFilter("done")}
                >
                  已结束
                </button>
              </div>
              <div className="row-actions">
                <button
                  type="button"
                  className={`btn icon${showGroups ? " on" : ""}`}
                  aria-pressed={showGroups}
                  title="多仓库任务组"
                  aria-label="多仓库任务组"
                  onClick={() => setShowGroups((v) => !v)}
                >
                  <Layers size={15} />
                </button>
                <button
                  type="button"
                  className="btn primary icon"
                  title="高级委托配置弹窗"
                  aria-label="新建自主任务"
                  onClick={() => setEditor({})}
                >
                  <Plus size={16} />
                </button>
              </div>
            </div>

            <FastThreadComposer
              compact
              onCreated={(task) => {
                setShowGroups(!!task.spec.groupId);
                setSelectedId(task.id);
                void load();
              }}
              onOpenAdvanced={(seed) => setEditor({ seed })}
            />

            <div className="input-icon">
              <Search size={14} />
              <input value={filter} placeholder="搜索自主任务" onChange={(e) => setFilter(e.target.value)} />
            </div>
          </div>

          {error && <ErrorBox message={error} onRetry={load} />}
          {!tasks && !error && (
            <div className="list-skeleton">
              <Skeleton lines={5} />
            </div>
          )}

          <ul className="doc-list">
            {visible.map((t) => {
              const track = t.spec.track ?? "fast_thread";
              return (
                <li key={t.id}>
                  <button
                    type="button"
                    className={`doc-item${!showGroups && selected?.id === t.id ? " selected" : ""}`}
                    onClick={() => {
                      setShowGroups(false);
                      setSelectedId(t.id);
                    }}
                  >
                    <span className="doc-item-title">
                      {track === "governed_workflow" ? (
                        <GitBranch size={13} className="muted" />
                      ) : (
                        <Sparkles size={13} className="muted" />
                      )}
                      <span className="ellipsis grow">{t.title}</span>
                      <TaskStatusPill status={t.status} small />
                    </span>
                    {t.title !== t.objective && <span className="doc-item-excerpt muted small">{t.objective}</span>}
                    <span className="muted small">
                      {t.spec.groupTitle ? `组:${t.spec.groupTitle} · ` : ""}
                      {t.spec.workflowId === "research-v1" ? "只读调研" : TRACK_LABELS[track]} · <Time value={t.updatedAt} />
                    </span>
                  </button>
                </li>
              );
            })}
            {tasks && visible.length === 0 && (
              <li className="muted list-empty">
                当前筛选下没有自主任务。可在上方输入框直接按 ⌘Enter 启动快轨会话，或在待办、文档、Jira、GitLab MR 中点击“交给 Seevon 执行”。
              </li>
            )}
          </ul>
        </>
      }
    >
      {showGroups ? (
        <TaskGroupsPanel
          onSelectTask={(id) => {
            setShowGroups(false);
            setSelectedId(id);
          }}
          onChanged={() => void load()}
          onOpenCreate={() => setCreatingGroup(true)}
        />
      ) : selected ? (
        <TaskWorkbench
          key={selected.id}
          taskId={selected.id}
          profiles={profiles}
          onEditDraft={(draft) => setEditor({ draft })}
          onDeleteTask={(target) => setDeleting(target)}
          onTaskMutated={() => void load()}
        />
      ) : (
        <section className="detail-pane">
          <div className="detail-body empty-center task-empty">
            <Sparkles size={28} className="muted" />
            <h2>自主执行工作台</h2>
            <p className="muted small">{TASK_QUEUE_HINT}</p>
            <div className="tasks-empty-composer">
              <FastThreadComposer
                onCreated={(task) => {
                  setShowGroups(!!task.spec.groupId);
                  setSelectedId(task.id);
                  void load();
                }}
                onOpenAdvanced={(seed) => setEditor({ seed })}
              />
            </div>
          </div>
        </section>
      )}

      {editor && (
        <DelegateTaskDialog
          draft={editor.draft}
          seed={editor.seed}
          onClose={() => setEditor(null)}
          onSaved={(task) => {
            setSelectedId(task.id);
            void load();
          }}
        />
      )}

      {creatingGroup && (
        <CreateTaskGroupDialog
          profiles={profiles}
          onClose={() => setCreatingGroup(false)}
          onCreated={(first) => {
            setCreatingGroup(false);
            setShowGroups(true);
            setSelectedId(first.id);
            void load();
          }}
        />
      )}

      {deleting && (
        <DeleteTaskDialog
          key={deleting.id}
          task={deleting}
          onClose={() => setDeleting(null)}
          onDeleted={() => {
            setDeleting(null);
            void load();
          }}
        />
      )}
    </ResizableSplit>
  );
}

function DeleteTaskDialog({
  task,
  onClose,
  onDeleted,
}: {
  task: Task;
  onClose: () => void;
  onDeleted: () => void;
}) {
  const [impact, setImpact] = useState<{ links: number; approvals: number; artifacts: number } | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [loadingError, setLoadingError] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let active = true;
    setImpact(null);
    setLoadingError(null);
    Promise.all([
      api.objectLinksFor("task", task.id),
      api.taskApprovals(task.id),
      api.artifactList(task.id),
    ]).then(
      ([links, approvals, artifacts]) => {
        if (active) setImpact({ links: links.length, approvals: approvals.length, artifacts: artifacts.length });
      },
      (e) => {
        if (active) setLoadingError(errorMessage(e));
      },
    );
    return () => {
      active = false;
    };
  }, [task.id, attempt]);

  const confirmDelete = async () => {
    if (!impact || busy) return;
    setBusy(true);
    setError(null);
    try {
      await api.taskDelete(task.id);
      toast(task.spec.track==="governed_workflow"?"已删除任务记录，工作区与 Git 检查点已保留":"已删除任务并清理任务占用的本地资源");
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
          <button type="button" className="btn subtle" onClick={onClose} disabled={busy}>取消</button>
          <button type="button" className="btn danger" onClick={() => void confirmDelete()} disabled={busy || !impact}>
            {busy ? "删除中…" : "确认删除"}
          </button>
        </>
      }
    >
      <p>将永久删除「<strong>{task.title}</strong>」及其事件流。{task.spec.track==="governed_workflow"?"将保留分支、工作区和 Git 检查点。若要回收已合并的子工作区，请先在分工页预览清理。" : task.spec.checkoutMode === "isolated_worktree" ? "将同时删除任务的隔离工作树、本地任务分支及 Git 检查点。未保存到其他位置的改动将丢失。" : "将同时清理临时工作区及任务检查点，保留原目录。"}</p>
      {impact && (
        <p className="muted">
          同时清理 {impact.links} 条关联记录、{impact.approvals} 条审批记录和 {impact.artifacts} 条交付物归档。
        </p>
      )}
      {loadingError && <ErrorBox message={loadingError} onRetry={() => setAttempt((n) => n + 1)} />}
      {!impact && !loadingError && <Skeleton lines={2} />}
    </Modal>
  );
}
