import { useToday } from "../../lib/clock";
import { useCallback, useEffect, useState } from "react";
import { BookText, ArrowRight, Check, CircleDot, GitPullRequest } from "lucide-react";
import { api, errorMessage, type Todo } from "../../api";
import { ErrorBox, Skeleton } from "../../components/common";
import { refreshAttention } from "../../lib/attention";
import { formatDay, useWorkspaceRefresh, workspaceChanged } from "../../lib/workspace";
import { useNav } from "../../state/nav";
import { useSettings } from "../../state/settings";
import { useContextMenu } from "../../components/ContextMenu";
import { DelegateTaskGate } from "../../components/DelegateTaskGate";
import { gitlabRefTarget, todoMenu } from "./todoMenu";

/** 首页的“今天”：到期（含逾期）的待办，可直接勾选；添加和安排在“待办”页（或 ⌘⇧N）。 */
export function TodayTodos({ onEmptyChange }: { onEmptyChange?: (empty: boolean) => void } = {}) {
  const { navigate } = useNav();
  const { intelligenceEnabled } = useSettings();
  const [todos, setTodos] = useState<Todo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [delegating, setDelegating] = useState<Todo | null>(null);
  const contextMenu = useContextMenu();
  const day = useToday();

  const load = useCallback(() => {
    api.wsTodos().then(
      (list) => {
        setTodos(list.filter((t) => !t.done && t.due !== null && t.due <= day));
        setError(null);
      },
      (e) => setError(errorMessage(e)),
    );
  }, [day]);
  useEffect(load, [load]);
  useWorkspaceRefresh(load);

  const complete = async (todo: Todo) => {
    setActionError(null);
    setTodos((list) => list?.filter((t) => t.id !== todo.id) ?? list);
    try {
      await api.wsSetTodoDone(todo.id, true);
      workspaceChanged();
      void refreshAttention().catch(() => {});
    } catch (e) {
      setActionError(errorMessage(e));
      setTodos((list) => (list ? [...list, todo] : [todo]));
    }
  };

  const sorted = [...(todos ?? [])].sort((a, b) => (a.due ?? "").localeCompare(b.due ?? "") || b.priority - a.priority);
  const empty = !error && !actionError && todos !== null && todos.length === 0;
  useEffect(() => onEmptyChange?.(empty), [empty, onEmptyChange]);
  // 没有到期的待办时不占位置，由今天页底部的一行提示代替
  if (empty && onEmptyChange && !delegating) return null;

  return (
    <div className="card home-card">
      <div className="card-title">
        <h2>
          今天的待办 {todos && todos.length > 0 && <span className="count">{todos.length}</span>}
        </h2>
        <button type="button" className="btn subtle" onClick={() => navigate({ page: "todos" })}>
          全部 <ArrowRight size={14} />
        </button>
      </div>
      {error && <ErrorBox message={error} onRetry={load} compact />}
      {actionError && <ErrorBox message={actionError} compact />}
      {!todos && !error && <Skeleton lines={3} />}
      {todos && (
      <ul className="home-list">
        {sorted.map((t) => (
          <li key={t.id}>
            <div
              className={`home-row${contextMenu.target === t.id ? " menu-target" : ""}`}
              // 列表随 workspaceChanged 刷新，不需要单独更新
              onContextMenu={(e) =>
                contextMenu.open(
                  e,
                  todoMenu(t, {
                    onSaved: () => {},
                    onDeleted: () => {},
                    navigate,
                    onDelegate: intelligenceEnabled ? setDelegating : undefined,
                  }),
                  t.id,
                )
              }
            >
              <button type="button" className={`check prio-${t.priority}`} onClick={() => void complete(t)} aria-label={`完成待办：${t.title}`}>
                <Check size={11} strokeWidth={3} className="check-hover" />
              </button>
              <button type="button" className="link-plain ellipsis grow" onClick={() => navigate({ page: "todos", todoId: t.id })}>
                {t.title}
              </button>
              {t.refKey && t.refSystem === "jira" && (
                <button
                  type="button"
                  className="ref-chip"
                  title={t.refTitle ?? t.refKey}
                  onClick={() => navigate({ page: "jira", issueKey: t.refKey! })}
                >
                  <CircleDot size={11} />
                  {t.refKey}
                </button>
              )}
              {t.refKey && t.refSystem === "wiki" && (
                <button
                  type="button"
                  className="ref-chip"
                  title={t.refTitle ?? "Wiki 页面"}
                  onClick={() => navigate({ page: "wiki", wikiPage: t.refKey! })}
                >
                  <BookText size={11} />
                  Wiki
                </button>
              )}
              {t.refKey && t.refSystem === "gitlab" && (
                <button
                  type="button"
                  className="ref-chip"
                  title={t.refTitle ?? t.refKey}
                  onClick={() => navigate(gitlabRefTarget(t.refKey!))}
                >
                  <GitPullRequest size={11} />
                  {t.refKey}
                </button>
              )}
              {t.due && t.due < day && <span className="due-chip overdue">{formatDay(t.due)}</span>}
            </div>
          </li>
        ))}
        {todos.length === 0 && (
          <li className="muted small todo-empty-hint">
            今天没有到期的待办。按 ⌘⇧N 随时记一条，或到
            <button type="button" className="link small" onClick={() => navigate({ page: "todos" })}>
              待办
            </button>
            中安排。
          </li>
        )}
      </ul>
      )}
      {intelligenceEnabled && delegating && (
        <DelegateTaskGate
          seed={{
            title: delegating.title,
            objective: [delegating.title, delegating.notes].filter(Boolean).join("\n\n"),
            source: { kind: "todo_delegation", refId: delegating.id, refTitle: delegating.title },
          }}
          onClose={() => setDelegating(null)}
        />
      )}
      {contextMenu.menu}
    </div>
  );
}
