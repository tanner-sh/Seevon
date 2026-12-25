import { useMinute, useToday } from "../../lib/clock";
import { Time } from "../../components/Time";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Bell,
  BookText,
  Check,
  CircleDot,
  Flag,
  GitPullRequest,
  ListChecks,
  Paperclip,
  Plus,
  Repeat as RepeatIcon,
  RotateCcw,
  Sparkles,
  Trash2,
  X,
} from "lucide-react";
import { api, errorMessage, TASKS_EVENT, type ChecklistItem, type IssueChoice, type Repeat, type Task, type Todo } from "../../api";
import { ErrorBox, Skeleton } from "../../components/common";
import { useContextMenu } from "../../components/ContextMenu";
import { ResizableSplit } from "../../components/ResizableSplit";
import { toast } from "../../components/Toast";
import { refreshAttention } from "../../lib/attention";
import {
  addDays,
  formatDay,
  formatMoment,
  fromLocalInput,
  momentPresets,
  nextMonday,
  REPEAT_LABELS,
  toLocalInput,
  today,
  useWorkspaceRefresh,
  workspaceChanged,
} from "../../lib/workspace";
import { useNav } from "../../state/nav";
import { useSettings } from "../../state/settings";
import { CreateIssueDialog } from "../jira/CreateIssueDialog";
import { markdownToJiraWiki } from "../jira/wiki/htmlToWiki";
import { DelegateTaskGate, TaskStatusPillGate } from "../../components/DelegateTaskGate";
import { Picker } from "../jira/fieldForm";
import { Backlinks } from "./Backlinks";
import { NoteEditor } from "./editor/LazyNoteEditor";
import { fromJiraSync, gitlabRefTarget, PRIORITIES, todoInput, todoMenu } from "./todoMenu";
import { uploadWorkspaceFiles, WorkspaceAttachments } from "./WorkspaceAttachments";

type View = "today" | "unscheduled" | "upcoming" | "all" | "done";

const VIEWS: { id: View; label: string }[] = [
  { id: "today", label: "今天" },
  { id: "unscheduled", label: "未安排" },
  { id: "upcoming", label: "计划" },
  { id: "all", label: "全部" },
  { id: "done", label: "已完成" },
];

function inView(todo: Todo, view: View, day: string): boolean {
  if (view === "done") return todo.done;
  if (todo.done) return false;
  switch (view) {
    case "today":
      return todo.due !== null && todo.due <= day;
    case "unscheduled":
      return todo.due === null;
    case "upcoming":
      return todo.due !== null && todo.due > day;
    default:
      return true;
  }
}

/** 列表排序：完成的按完成时间倒序；未完成的按截止日期、优先级、手动顺序。 */
function compare(view: View) {
  return (a: Todo, b: Todo) => {
    if (view === "done") return (b.completedAt ?? 0) - (a.completedAt ?? 0);
    if (view === "upcoming" || view === "today") {
      const d = (a.due ?? "").localeCompare(b.due ?? "");
      if (d !== 0) return d;
    }
    return b.priority - a.priority || a.sort - b.sort || a.createdAt - b.createdAt;
  };
}

export function TodoPage() {
  const { current, navigate } = useNav();
  const { isReady, intelligenceEnabled } = useSettings();
  const contextMenu = useContextMenu();
  const [promoting, setPromoting] = useState<Todo | null>(null);
  const [delegating, setDelegating] = useState<Todo | null>(null);
  const [delegatedTasks, setDelegatedTasks] = useState<Map<string, Task>>(() => new Map());
  const [todos, setTodos] = useState<Todo[] | null>(null);
  const [deletedTodos, setDeletedTodos] = useState<Todo[]>([]);
  const [showTrash, setShowTrash] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [view, setView] = useState<View>("today");
  const [selected, setSelected] = useState<string | null>(current.todoId ?? null);
  const [syncNote, setSyncNote] = useState<string | null>(null);
  const day = useToday();

  const load = useCallback(async () => {
    try {
      const [list, trash] = await Promise.all([api.wsTodos(), api.wsDeletedTodos(30)]);
      setTodos(list);
      setDeletedTodos(trash);
      setError(null);
    } catch (e) {
      setError(errorMessage(e));
    }
  }, []);

  useEffect(() => {
    void load();
    // 打开页面时同步一次分配给我的 Jira 问题
    api.wsRefreshJiraTodos().then(
      (r) => {
        if (r && r.added + r.completed + r.reopened > 0) {
          setSyncNote([r.added && `新增 ${r.added} 个`, r.completed && `完成 ${r.completed} 个`, r.reopened && `恢复 ${r.reopened} 个`].filter(Boolean).join("、") + "来自 Jira 的待办");
          workspaceChanged();
        }
      },
      () => {},
    );
  }, [load]);
  useWorkspaceRefresh(load);

  useEffect(() => {
    if (!intelligenceEnabled) {
      setDelegatedTasks(new Map());
      return;
    }
    let active = true;
    const loadDelegated = () => {
      api.taskList().then(
        (list) => {
          if (!active) return;
          const next = new Map<string, Task>();
          for (const task of list) {
            if (task.spec.source.kind === "todo_delegation" && task.spec.source.refId) {
              const prev = next.get(task.spec.source.refId);
              if (!prev || task.updatedAt >= prev.updatedAt) {
                next.set(task.spec.source.refId, task);
              }
            }
          }
          setDelegatedTasks(next);
        },
        () => {},
      );
    };
    loadDelegated();
    const unsub = api.subscribe(TASKS_EVENT, loadDelegated);
    return () => {
      active = false;
      unsub();
    };
  }, [intelligenceEnabled]);

  useEffect(() => {
    if (current.page === "todos" && current.todoId) {
      setShowTrash(false);
      setSelected(current.todoId);
    }
  }, [current]);

  // 深链跳转待办时，若目标不在当前视图则自动切换到目标所属视图
  useEffect(() => {
    if (current.page !== "todos" || !current.todoId || !todos) return;
    const target = todos.find((t) => t.id === current.todoId);
    if (!target || inView(target, view, day)) return;
    setView(target.done ? "done" : target.due === null ? "unscheduled" : target.due <= day ? "today" : "upcoming");
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [current, todos, day]);

  const counts = useMemo(() => {
    const result = {} as Record<View, number>;
    for (const v of VIEWS) result[v.id] = (todos ?? []).filter((t) => inView(t, v.id, day)).length;
    return result;
  }, [todos, day]);

  const visible = useMemo(() => (todos ?? []).filter((t) => inView(t, view, day)).sort(compare(view)), [todos, view, day]);
  const selectedTodo = !showTrash ? (todos?.find((t) => t.id === selected) ?? null) : null;

  const replace = (todo: Todo) => {
    setTodos((list) => (list?.some((t) => t.id === todo.id) ? list.map((t) => (t.id === todo.id ? todo : t)) : [todo, ...(list ?? [])]));
    workspaceChanged();
  };

  const removeLocal = (todo: Todo) => {
    setTodos((list) => list?.filter((t) => t.id !== todo.id) ?? list);
    setSelected((id) => (id === todo.id ? null : id));
    void load();
  };

  const restoreTodo = async (id: string) => {
    try {
      const restored = await api.wsRestoreTodo(id);
      workspaceChanged();
      void refreshAttention().catch(() => {});
      setShowTrash(false);
      setSelected(restored.id);
      await load();
      toast("已恢复待办");
    } catch (e) {
      setError(errorMessage(e));
    }
  };

  const toggle = async (todo: Todo) => {
    try {
      replace(await api.wsSetTodoDone(todo.id, !todo.done));
      void refreshAttention().catch(() => {});
    } catch (e) {
      setError(errorMessage(e));
    }
  };

  // 安排日期（“未安排”中的今天、明天）：记下的、自动同步的 Jira 待办在这里排进日程
  const plan = async (todo: Todo, due: string) => {
    try {
      replace(await api.wsSaveTodo(todoInput(todo, { due })));
    } catch (e) {
      setError(errorMessage(e));
    }
  };

  return (
    <ResizableSplit paneKey="todos" label="待办列表" className="todo-page" listClassName="todo-list-pane" list={<>
        <div className="list-toolbar">
          <div className="segmented todo-views" role="tablist" aria-label="待办视图">
            {VIEWS.map((v) => (
              <button
                key={v.id}
                type="button"
                role="tab"
                aria-selected={!showTrash && view === v.id}
                className={!showTrash && view === v.id ? "active" : ""}
                onClick={() => {
                  setShowTrash(false);
                  setView(v.id);
                }}
              >
                <span>{v.label}</span>
                {v.id !== "done" && counts[v.id] > 0 && <span className="seg-count">{counts[v.id]}</span>}
              </button>
            ))}
          </div>
          {showTrash ? (
            <div className="list-meta todo-trash-bar">
              <span className="todo-trash-title">
                <Trash2 size={14} />
                <span>最近删除</span>
                <span className="muted small">保留 30 天{deletedTodos.length > 0 ? ` · ${deletedTodos.length} 条` : ""}</span>
              </span>
              <button type="button" className="btn small-btn" onClick={() => setShowTrash(false)}>
                返回待办
              </button>
            </div>
          ) : (
            <QuickAdd
              view={view}
              onAdded={(todo) => {
                replace(todo);
                setSelected(todo.id);
              }}
              trailing={
                <button
                  type="button"
                  className="btn todo-trash-btn"
                  title="最近 30 天删除的待办"
                  onClick={() => setShowTrash(true)}
                >
                  <Trash2 size={13} />
                  <span className="todo-trash-text">最近删除</span>
                  {deletedTodos.length > 0 && <span className="todo-trash-count">{deletedTodos.length}</span>}
                </button>
              }
            />
          )}
          {syncNote && (
            <div className="notice ok small">
              <span className="grow">{syncNote}</span>
              <button type="button" className="btn subtle icon" onClick={() => setSyncNote(null)} aria-label="关闭同步提示">
                <X size={13} />
              </button>
            </div>
          )}
        </div>
        {error && <ErrorBox message={error} onRetry={load} />}
        {!todos && !error && (
          <div className="list-skeleton">
            <Skeleton lines={6} height={18} />
          </div>
        )}
        {showTrash ? (
          <ul className="doc-list">
            {deletedTodos.map((t) => (
              <li key={t.id} className="trash-item">
                <div className="trash-item-main">
                  <div className="trash-item-title">{t.title || "无标题"}</div>
                  <div className="muted small">删除于 <Time value={t.updatedAt} /></div>
                </div>
                <button type="button" className="btn small-btn" onClick={() => void restoreTodo(t.id)}>
                  <RotateCcw size={12} /> 恢复
                </button>
              </li>
            ))}
            {deletedTodos.length === 0 && <li className="muted list-empty">最近 30 天内没有已删除的待办</li>}
          </ul>
        ) : (
          <ul className="todo-list" role="listbox" aria-label="待办列表">
            {visible.map((todo) => (
              <TodoRow
                key={todo.id}
                todo={todo}
                day={day}
                selected={todo.id === selected}
                menuOpen={contextMenu.target === todo.id}
                delegatedTask={intelligenceEnabled ? delegatedTasks.get(todo.id) : undefined}
                onOpenTask={intelligenceEnabled ? (taskId) => navigate({ page: "tasks", taskId }) : undefined}
                onSelect={() => setSelected(todo.id)}
                onToggle={() => toggle(todo)}
                onPlan={view === "unscheduled" ? (due) => plan(todo, due) : undefined}
                onContextMenu={(e) =>
                  contextMenu.open(
                    e,
                    todoMenu(todo, {
                      onSaved: replace,
                      onDeleted: removeLocal,
                      navigate,
                      onDelegate: intelligenceEnabled ? setDelegating : undefined,
                      onPromote: isReady("jira") ? setPromoting : undefined,
                    }),
                    todo.id,
                  )
                }
              />
            ))}
            {todos && visible.length === 0 && (
              <li className="muted list-empty">
                {EMPTY[view]}
                {view === "today" && counts.unscheduled > 0 && (
                  <div>
                    <button className="link small" onClick={() => setView("unscheduled")}>
                      从 {counts.unscheduled} 个未安排的待办中挑几个
                    </button>
                  </div>
                )}
              </li>
            )}
          </ul>
        )}
      </>}>
      <section className="detail-pane">
        {selectedTodo ? (
          <TodoDetail
            key={selectedTodo.id}
            todo={selectedTodo}
            delegatedTask={intelligenceEnabled ? delegatedTasks.get(selectedTodo.id) : undefined}
            onSaved={replace}
            onDeleted={() => {
              removeLocal(selectedTodo);
              workspaceChanged();
            }}
          />
        ) : (
          <div className="empty-center">
            <div className="muted">{showTrash ? "可从左侧列表一键恢复最近 30 天删除的待办" : "选择左侧的待办查看详情"}</div>
            <div className="muted small">随时按 ⌘⇧N 快速记一条待办</div>
          </div>
        )}
      </section>
      {contextMenu.menu}
      {intelligenceEnabled && delegating && (
        <DelegateTaskGate
          seed={{
            title: delegating.title,
            objective: delegating.title,
            source: { kind: "todo_delegation", refId: delegating.id, refTitle: delegating.title },
          }}
          onClose={() => setDelegating(null)}
        />
      )}
      {promoting && (
        <CreateIssueDialog
          initial={{
            summary: promoting.title,
            description: promoting.markdownNotes ? markdownToJiraWiki(promoting.notes) : promoting.notes,
          }}
          onClose={() => setPromoting(null)}
          onCreated={async (key) => {
            const todo = promoting;
            setPromoting(null);
            try {
              replace(await api.wsSaveTodo(todoInput(todo, { refSystem: "jira", refKey: key, refTitle: todo.title })));
            } catch (e) {
              setError(errorMessage(e));
            }
          }}
        />
      )}
    </ResizableSplit>
  );
}

const EMPTY: Record<View, string> = {
  today: "今天没有到期的待办",
  unscheduled: "没有未安排日期的待办",
  upcoming: "没有计划中的待办",
  all: "没有未完成的待办",
  done: "还没有完成的待办",
};

function QuickAdd({ view, onAdded, trailing }: { view: View; onAdded: (todo: Todo) => void; trailing?: React.ReactNode }) {
  const [title, setTitle] = useState("");
  const [error, setError] = useState<string | null>(null);
  const add = async () => {
    const text = title.trim();
    if (!text) return;
    // 在“今天”“计划”视图中添加的待办分别默认今天、明天到期
    const due = view === "today" ? today() : view === "upcoming" ? addDays(today(), 1) : null;
    try {
      onAdded(await api.wsSaveTodo({ title: text, due }));
      setTitle("");
      setError(null);
    } catch (e) {
      setError(errorMessage(e));
    }
  };
  return (
    <>
      <div className="list-meta todo-toolbar-row">
        <div className="input-icon quick-add">
          <Plus size={15} />
          <input
            value={title}
            placeholder={view === "today" ? "添加今天的待办，回车保存" : "添加待办，回车保存"}
            onChange={(e) => setTitle(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.nativeEvent.isComposing) {
                e.preventDefault();
                void add();
              }
            }}
          />
        </div>
        {trailing}
      </div>
      {error && <ErrorBox message={error} />}
    </>
  );
}

function TodoRow(props: {
  todo: Todo;
  day: string;
  selected: boolean;
  menuOpen: boolean;
  delegatedTask?: Task;
  onOpenTask?: (taskId: string) => void;
  onSelect: () => void;
  onToggle: () => void;
  onPlan?: (due: string) => void;
  onContextMenu: (e: React.MouseEvent) => void;
}) {
  const { todo, day, selected, menuOpen, delegatedTask, onOpenTask, onSelect, onToggle } = props;
  // 提醒时间是否已过随时间变化
  useMinute();
  const overdue = !todo.done && todo.due !== null && todo.due < day;
  const onRowKeyDown = (e: React.KeyboardEvent<HTMLLIElement>) => {
    if (e.target !== e.currentTarget) return;
    if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      onSelect();
    } else if (e.key === "ArrowDown") {
      e.preventDefault();
      (e.currentTarget.nextElementSibling as HTMLElement | null)?.focus();
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      (e.currentTarget.previousElementSibling as HTMLElement | null)?.focus();
    }
  };
  return (
    <li
      className={`todo-row${selected ? " selected" : ""}${menuOpen ? " menu-target" : ""}${todo.done ? " done" : ""}`}
      role="option"
      aria-selected={selected}
      tabIndex={0}
      onClick={onSelect}
      onKeyDown={onRowKeyDown}
      onContextMenu={props.onContextMenu}
    >
      <button
        type="button"
        className={`check prio-${todo.priority}${todo.done ? " checked" : ""}`}
        onClick={(e) => {
          e.stopPropagation();
          onToggle();
        }}
        aria-label={todo.done ? `标记「${todo.title}」为未完成` : `标记「${todo.title}」为完成`}
      >
        {todo.done && <Check size={12} strokeWidth={3} />}
      </button>
      <div className="todo-main">
        <div className="todo-title">{todo.title || <span className="muted">无标题</span>}</div>
        {(todo.due || todo.refKey || todo.notes || todo.priority > 0 || todo.remindAt || todo.repeat || todo.checklist.length > 0 || todo.attachments.length > 0 || Boolean(delegatedTask)) && (
          <div className="todo-meta">
            {delegatedTask && (
              <span
                className="todo-task-chip"
                role="button"
                tabIndex={0}
                onClick={(e) => {
                  e.stopPropagation();
                  onOpenTask?.(delegatedTask.id);
                }}
                onKeyDown={(e) => {
                  if (e.key === "Enter" || e.key === " ") {
                    e.preventDefault();
                    e.stopPropagation();
                    onOpenTask?.(delegatedTask.id);
                  }
                }}
              >
                <TaskStatusPillGate status={delegatedTask.status} small />
              </span>
            )}
            {todo.due && <span className={`due-chip${overdue ? " overdue" : todo.due === day ? " today" : ""}`}>{formatDay(todo.due)}</span>}
            {todo.remindAt && !todo.done && (
              <span className={`meta-chip${todo.remindAt < Date.now() ? " overdue" : ""}`} title="提醒时间">
                <Bell size={11} />
                {formatMoment(todo.remindAt)}
              </span>
            )}
            {todo.repeat && (
              <span className="meta-chip" title="重复">
                <RepeatIcon size={11} />
                {REPEAT_LABELS[todo.repeat]}
              </span>
            )}
            {todo.checklist.length > 0 && (
              <span className="meta-chip" title="检查项">
                <ListChecks size={11} />
                {todo.checklist.filter((c) => c.done).length}/{todo.checklist.length}
              </span>
            )}
            {todo.attachments.length > 0 && (
              <span className="meta-chip" title="附件">
                <Paperclip size={11} />
                {todo.attachments.length}
              </span>
            )}
            {todo.priority > 0 && (
              <span className={`prio-flag prio-${todo.priority}`}>
                <Flag size={11} />
                {PRIORITIES[todo.priority]}
              </span>
            )}
            {todo.refKey && todo.refSystem === "wiki" ? (
              <span className="ref-chip" title={todo.refTitle ?? ""}>
                <BookText size={11} />
                <span className="ellipsis">{todo.refTitle ?? "Wiki 页面"}</span>
              </span>
            ) : todo.refKey && todo.refSystem === "gitlab" ? (
              <span className="ref-chip" title={todo.refTitle ?? todo.refKey}>
                <GitPullRequest size={11} />
                <span className="ellipsis">{todo.refKey}</span>
              </span>
            ) : (
              todo.refKey && (
                <span className="ref-chip">
                  <CircleDot size={11} />
                  {todo.refKey}
                </span>
              )
            )}
            {todo.notes && <span className="muted ellipsis">{todo.notes.split("\n")[0]}</span>}
          </div>
        )}
      </div>
      {props.onPlan && (
        <span className="row-actions todo-plan" onClick={(e) => e.stopPropagation()}>
          <button type="button" className="btn small-btn" onClick={() => props.onPlan!(day)}>
            今天
          </button>
          <button type="button" className="btn subtle small-btn" onClick={() => props.onPlan!(addDays(day, 1))}>
            明天
          </button>
        </span>
      )}
    </li>
  );
}

function TodoDetail({ todo, delegatedTask, onSaved, onDeleted }: { todo: Todo; delegatedTask?: Task; onSaved: (todo: Todo) => void; onDeleted: () => void }) {
  const { navigate } = useNav();
  const { isReady, intelligenceEnabled } = useSettings();
  const [draft, setDraft] = useState(todo);
  const [error, setError] = useState<string | null>(null);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [promoting, setPromoting] = useState(false);
  const [delegating, setDelegating] = useState(false);
  const [delegatingSelection, setDelegatingSelection] = useState<string | null>(null);
  const timer = useRef<number | null>(null);
  const deletedRef = useRef(false);
  const latest = useRef(draft);
  latest.current = draft;

  // 外部更新（例如同步、勾选完成）时刷新未在编辑的字段
  useEffect(() => {
    setDraft((d) => ({ ...todo, title: timer.current ? d.title : todo.title, notes: timer.current ? d.notes : todo.notes }));
  }, [todo]);

  const save = useCallback(
    async (next: Todo) => {
      if (deletedRef.current) return;
      try {
        onSaved(await api.wsSaveTodo(todoInput(next)));
        setError(null);
      } catch (e) {
        setError(errorMessage(e));
      }
    },
    [onSaved],
  );

  /** 文字输入停顿后保存，其他修改立即保存。 */
  const update = (patch: Partial<Todo>, debounce = false) => {
    if (deletedRef.current) return;
    const next = { ...latest.current, ...patch };
    setDraft(next);
    latest.current = next;
    if (timer.current) window.clearTimeout(timer.current);
    if (debounce) {
      timer.current = window.setTimeout(() => {
        timer.current = null;
        if (!deletedRef.current) void save(latest.current);
      }, 500);
    } else {
      timer.current = null;
      void save(next);
    }
  };

  /** 顶部完成状态切换：走 `wsSetTodoDone` 同步 Wiki 内联任务、工作空间与关注项。 */
  const toggleDone = async () => {
    try {
      if (timer.current) {
        window.clearTimeout(timer.current);
        timer.current = null;
        await api.wsSaveTodo(todoInput(latest.current));
      }
      const updated = await api.wsSetTodoDone(todo.id, !draft.done);
      setDraft(updated);
      latest.current = updated;
      onSaved(updated);
      void refreshAttention().catch(() => {});
      setError(null);
    } catch (e) {
      setError(errorMessage(e));
    }
  };

  // 切换到其他待办前保存未提交的输入
  useEffect(
    () => () => {
      if (timer.current) {
        window.clearTimeout(timer.current);
        timer.current = null;
        if (!deletedRef.current) void save(latest.current);
      }
    },
    [save],
  );

  const remove = async () => {
    if (timer.current) {
      window.clearTimeout(timer.current);
      timer.current = null;
    }
    deletedRef.current = true;
    try {
      await api.wsDeleteTodo(todo.id);
      void refreshAttention().catch(() => {});
      onDeleted();
    } catch (e) {
      deletedRef.current = false;
      setError(errorMessage(e));
    }
  };

  const linked: IssueChoice | null = draft.refSystem === "jira" && draft.refKey ? { key: draft.refKey, summary: draft.refTitle ?? "" } : null;

  return (
    <div className="detail-body todo-detail">
      <div className="todo-detail-head">
        <button className={`check large prio-${draft.priority}${draft.done ? " checked" : ""}`} onClick={() => void toggleDone()} aria-label="切换完成状态">
          {draft.done && <Check size={14} strokeWidth={3} />}
        </button>
        <input className="todo-title-input" value={draft.title} placeholder="待办标题" onChange={(e) => update({ title: e.target.value }, true)} />
      </div>
      {draft.autoDone && draft.done && <p className="muted small">关联的 Jira 问题已解决或不再分配给你，已自动完成。</p>}

      <div className="todo-props">
        <div className="prop-row">
          <span className="field-name">截止日期</span>
          <div className="prop-value">
            <input type="date" value={draft.due ?? ""} onChange={(e) => update({ due: e.target.value || null })} />
            <button className="btn small-btn" onClick={() => update({ due: today() })}>
              今天
            </button>
            <button className="btn small-btn" onClick={() => update({ due: addDays(today(), 1) })}>
              明天
            </button>
            <button className="btn small-btn" onClick={() => update({ due: nextMonday() })}>
              下周一
            </button>
            {draft.due && (
              <button className="btn subtle small-btn" onClick={() => update({ due: null })}>
                清除
              </button>
            )}
          </div>
        </div>
        <div className="prop-row">
          <span className="field-name">优先级</span>
          <div className="segmented">
            {PRIORITIES.map((label, p) => (
              <button key={p} className={draft.priority === p ? "active" : ""} onClick={() => update({ priority: p })}>
                {p > 0 && <Flag size={12} className={`prio-flag prio-${p}`} />}
                {label}
              </button>
            ))}
          </div>
        </div>
        <div className="prop-row">
          <span className="field-name">提醒</span>
          <div className="prop-value">
            <input type="datetime-local" value={draft.remindAt ? toLocalInput(draft.remindAt) : ""} onChange={(e) => update({ remindAt: fromLocalInput(e.target.value) })} />
            {momentPresets().map((p) => (
              <button key={p.label} className="btn small-btn" onClick={() => update({ remindAt: p.at })}>
                {p.label}
              </button>
            ))}
            {draft.remindAt && (
              <button className="btn subtle small-btn" onClick={() => update({ remindAt: null })}>
                清除
              </button>
            )}
          </div>
        </div>
        <div className="prop-row">
          <span className="field-name">重复</span>
          <div className="segmented">
            {([null, "daily", "weekdays", "weekly", "monthly"] as (Repeat | null)[]).map((r) => (
              <button
                key={r ?? "none"}
                className={draft.repeat === r ? "active" : ""}
                // 重复的待办需要一个起始日期，没有截止日期时从今天开始
                onClick={() => update({ repeat: r, due: r && !draft.due ? today() : draft.due })}
              >
                {r ? REPEAT_LABELS[r] : "不重复"}
              </button>
            ))}
          </div>
        </div>
        {draft.repeat && <p className="muted small">完成后自动生成下一次{draft.remindAt ? "，提醒时间随之顺延" : ""}。</p>}
        {draft.refSystem === "wiki" && draft.refKey && (
          <div className="prop-row">
            <span className="field-name">Wiki 页面</span>
            <div className="prop-value grow">
              <span className="linked-issue">
                <BookText size={14} className="muted" />
                <button className="link ellipsis" onClick={() => navigate({ page: "wiki", wikiPage: draft.refKey! })}>
                  {draft.refTitle ?? draft.refKey}
                </button>
                {todo.source === "wiki" && <span className="muted small nowrap">页面任务，勾选后同步到 Wiki</span>}
              </span>
            </div>
          </div>
        )}
        {draft.refSystem === "gitlab" && draft.refKey && (
          <div className="prop-row">
            <span className="field-name">合并请求</span>
            <div className="prop-value grow">
              <span className="linked-issue">
                <GitPullRequest size={14} className="muted" />
                <button className="link ellipsis" onClick={() => navigate(gitlabRefTarget(draft.refKey!))}>
                  {draft.refKey}
                  {draft.refTitle ? ` · ${draft.refTitle}` : ""}
                </button>
                <button type="button" className="btn subtle icon" title="取消关联" aria-label="取消关联的合并请求" onClick={() => update({ refSystem: null, refKey: null, refTitle: null })}>
                  <X size={14} />
                </button>
              </span>
            </div>
          </div>
        )}
        <div className="prop-row" hidden={draft.refSystem === "wiki" || draft.refSystem === "gitlab"}>
          <span className="field-name">关联问题</span>
          <div className="prop-value grow">
            {linked ? (
              <span className="linked-issue">
                <button type="button" className="link" onClick={() => navigate({ page: "jira", issueKey: linked.key })}>
                  {linked.key}
                </button>
                <span className="ellipsis">{linked.summary}</span>
                <button type="button" className="btn subtle icon" title="取消关联" aria-label={`取消关联问题 ${linked.key}`} onClick={() => update({ refSystem: null, refKey: null, refTitle: null })}>
                  <X size={14} />
                </button>
              </span>
            ) : isReady("jira") ? (
              <div className="grow">
                <Picker<IssueChoice>
                  selected={[]}
                  onChange={(list) => list[0] && update({ refSystem: "jira", refKey: list[0].key, refTitle: list[0].summary })}
                  search={async (q) => (q.trim() ? (await api.jiraPickIssues(q, null, false)).map((i) => ({ key: i.key, summary: i.summary })) : [])}
                  label={(c) => c.key}
                  detail={(c) => c.summary}
                  id={(c) => c.key}
                  placeholder="输入问题键或概要搜索 Jira 问题"
                />
              </div>
            ) : (
              <span className="muted small">配置 Jira 后可关联问题</span>
            )}
          </div>
        </div>
        {delegatedTask && (
          <div className="prop-row">
            <span className="field-name">委托执行</span>
            <div className="prop-value grow">
              <span className="linked-issue">
                <TaskStatusPillGate status={delegatedTask.status} small />
                <button className="link ellipsis" onClick={() => navigate({ page: "tasks", taskId: delegatedTask.id })}>
                  {delegatedTask.title}
                </button>
              </span>
            </div>
          </div>
        )}
      </div>

      <Checklist items={draft.checklist} onChange={(checklist, debounce) => update({ checklist }, debounce)} />

      <div className="form-field">
        <div className="form-field-head">
          <span>备注</span>
          <label className="checkbox small">
            <input
              type="checkbox"
              checked={draft.markdownNotes}
              onChange={(e) => update({ markdownNotes: e.target.checked })}
            />
            富文本 Markdown
          </label>
        </div>
        {draft.markdownNotes ? (
          <NoteEditor
            key={`${todo.id}-md`}
            docId={todo.id}
            compact
            value={draft.notes}
            onChange={(notes) => update({ notes, markdownNotes: true }, true)}
            placeholder="支持 Markdown、截图粘贴、[[ 链接文档与 Jira 问题键…"
            onOpenDoc={(id) => {
              api.wsDoc(id).then(
                (target) => {
                  if (target) navigate({ page: target.kind === "page" ? "kb" : "notes", docId: target.id });
                  else toast("关联文档不存在或已被删除", true);
                },
                (err) => toast(`无法打开关联文档：${errorMessage(err)}`, true),
              );
            }}
            onOpenIssue={(key) => navigate({ page: "jira", issueKey: key })}
            onAttachFiles={async (files) => {
              try {
                const added = await uploadWorkspaceFiles(files);
                if (added.length > 0) {
                  update({ attachments: [...latest.current.attachments, ...added] });
                }
              } catch (err) {
                setError(errorMessage(err));
              }
            }}
            onDelegateSelection={intelligenceEnabled ? (text) => setDelegatingSelection(text) : undefined}
          />
        ) : (
          <textarea className="todo-notes" rows={8} value={draft.notes} placeholder="补充说明、链接、检查项…" onChange={(e) => update({ notes: e.target.value }, true)} />
        )}
      </div>

      <WorkspaceAttachments
        attachments={draft.attachments}
        onAdd={(added) => update({ attachments: [...latest.current.attachments, ...added] })}
        onRemove={(id) => update({ attachments: latest.current.attachments.filter((a) => a.id !== id) })}
        onError={setError}
      />

      {error && <ErrorBox message={error} />}

      <Backlinks system="todo" itemKey={todo.id} title="关联工作对象" hideEmpty />

      <div className="todo-actions">
        {intelligenceEnabled && (
          <button type="button" className="btn primary" onClick={() => setDelegating(true)}>
            <Sparkles size={14} />
            交给 Seevon 执行
          </button>
        )}
        {!linked && !draft.refKey && isReady("jira") && (
          <button type="button" className="btn" onClick={() => setPromoting(true)}>
            <CircleDot size={14} />
            创建为 Jira 问题
          </button>
        )}
        <span className="spacer" />
        {!confirmDelete && (
          <span className="muted small">
            创建于 <Time value={todo.createdAt} />
          </span>
        )}
        {confirmDelete ? (
          <span className="inline-confirm">
            {linked && <span className="muted small">{fromJiraSync(todo) ? "只删除待办，不影响 Jira 问题，之后也不会再自动添加" : "只删除待办，不影响 Jira 问题"}</span>}
            <button type="button" className="btn danger small-btn" onClick={() => void remove()}>
              确认删除
            </button>
            <button type="button" className="btn small-btn" onClick={() => setConfirmDelete(false)}>
              取消
            </button>
          </span>
        ) : (
          <button type="button" className="btn subtle" onClick={() => setConfirmDelete(true)}>
            <Trash2 size={14} />
            {linked || draft.refSystem === "gitlab" ? "删除待办" : "删除"}
          </button>
        )}
      </div>

      {intelligenceEnabled && delegating && (
        <DelegateTaskGate
          seed={{
            title: draft.title,
            objective: draft.title,
            source: { kind: "todo_delegation", refId: todo.id, refTitle: draft.title },
          }}
          onClose={() => setDelegating(false)}
        />
      )}
      {intelligenceEnabled && delegatingSelection !== null && (
        <DelegateTaskGate
          seed={{
            title: delegatingSelection.split("\n")[0].trim().slice(0, 120) || draft.title,
            objective: delegatingSelection,
            source: { kind: "todo_delegation", refId: todo.id, refTitle: draft.title },
          }}
          onClose={() => setDelegatingSelection(null)}
        />
      )}
      {promoting && (
        <CreateIssueDialog
          initial={{
            summary: draft.title,
            description: draft.markdownNotes ? markdownToJiraWiki(draft.notes) : draft.notes,
          }}
          onClose={() => setPromoting(false)}
          onCreated={(key) => {
            setPromoting(false);
            update({ refSystem: "jira", refKey: key, refTitle: draft.title });
          }}
        />
      )}
    </div>
  );
}

/** 检查项（子任务）：勾选、改文字、删除，底部输入框回车添加。 */
function Checklist({ items, onChange }: { items: ChecklistItem[]; onChange: (items: ChecklistItem[], debounce?: boolean) => void }) {
  const [draft, setDraft] = useState("");
  const add = () => {
    const text = draft.trim();
    if (!text) return;
    onChange([...items, { id: crypto.randomUUID(), text, done: false }]);
    setDraft("");
  };
  const done = items.filter((i) => i.done).length;
  return (
    <div className="form-field checklist">
      <span>
        检查项{items.length > 0 && <span className="muted small"> {done}/{items.length}</span>}
      </span>
      {items.length > 0 && (
        <ul>
          {items.map((item) => (
            <li key={item.id} className={item.done ? "done" : ""}>
              <button
                type="button"
                className={`check small${item.done ? " checked" : ""}`}
                onClick={() => onChange(items.map((i) => (i.id === item.id ? { ...i, done: !i.done } : i)))}
                aria-label={item.done ? `标记检查项「${item.text}」为未完成` : `标记检查项「${item.text}」为完成`}
              >
                {item.done && <Check size={10} strokeWidth={3} />}
              </button>
              <input value={item.text} aria-label="检查项内容" onChange={(e) => onChange(items.map((i) => (i.id === item.id ? { ...i, text: e.target.value } : i)), true)} />
              <button type="button" className="btn subtle icon" title="删除检查项" aria-label={`删除检查项「${item.text}」`} onClick={() => onChange(items.filter((i) => i.id !== item.id))}>
                <X size={13} />
              </button>
            </li>
          ))}
        </ul>
      )}
      <div className="input-icon quick-add">
        <Plus size={14} />
        <input
          value={draft}
          placeholder="添加检查项，回车保存"
          onChange={(e) => setDraft(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && !e.nativeEvent.isComposing) {
              e.preventDefault();
              add();
            }
          }}
        />
      </div>
    </div>
  );
}
