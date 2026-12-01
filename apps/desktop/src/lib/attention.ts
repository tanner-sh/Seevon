// Today 页“需要关注”的实时聚合状态（无 Inbox 表，PRD §4.2 / WS-02）。
import { useEffect, useState } from "react";
import { api, ATTENTION_EVENT, TASKS_EVENT, type AttentionItem, type AttentionView, type Todo } from "../api";
import type { NavTarget } from "../state/nav";
import { todoInput } from "../pages/workspace/todoMenu";
import { workspaceChanged } from "./workspace";

const ATTENTION_CHANGED = "seevon-attention-updated";
let cache: AttentionView | null = null;
let inflight: Promise<AttentionView> | null = null;
let subscribed = false;

function notify() {
  window.dispatchEvent(new Event(ATTENTION_CHANGED));
}

function ensureEvents() {
  if (subscribed) return;
  subscribed = true;
  api.subscribe(ATTENTION_EVENT, () => void refreshAttention().catch(() => {}));
  api.subscribe(TASKS_EVENT, () => void refreshAttention().catch(() => {}));
}

export function refreshAttention(): Promise<AttentionView> {
  if (!inflight) {
    inflight = api
      .todayAttention()
      .then((view) => {
        cache = view;
        notify();
        return view;
      })
      .finally(() => {
        inflight = null;
      });
  }
  return inflight;
}

export function useAttention(): AttentionView | null {
  const [view, setView] = useState<AttentionView | null>(cache);
  useEffect(() => {
    ensureEvents();
    const update = () => setView(cache);
    window.addEventListener(ATTENTION_CHANGED, update);
    if (cache) setView(cache);
    return () => window.removeEventListener(ATTENTION_CHANGED, update);
  }, []);
  return view;
}

/** 点击关注项时直接跳转到真实源对象。 */
export function attentionTarget(item: AttentionItem): NavTarget | null {
  if (item.source === "task" && item.key) return { page: "tasks", taskId: item.key };
  if (item.source === "todo" && item.key) return { page: "todos", todoId: item.key };
  if (item.source === "mr" && item.projectId && item.mrIid) {
    return { page: "gitlab", projectId: item.projectId, mrIid: item.mrIid };
  }
  if (item.system === "jira" && item.key) return { page: "jira", issueKey: item.key };
  if (item.system === "wiki" && item.key) return { page: "wiki", wikiPage: item.key };
  return null;
}

/** 仅对动态类关注项标记源事件已读（直接修改 activity 源状态，不维护独立 Inbox 状态表）。 */
export async function markAttentionActivityRead(item: AttentionItem): Promise<void> {
  if (item.activityIds.length === 0) return;
  await api.jiraActivityRead(item.activityIds);
  await refreshAttention();
}

/** 将外部关注项转为待办并建立来源引用。 */
export async function attentionToTodo(item: AttentionItem, due: string | null, todos: Todo[]): Promise<void> {
  const existing = item.system === "jira" && item.key ? todos.find((t) => !t.done && t.refSystem === "jira" && t.refKey === item.key) : null;
  if (existing) {
    await api.wsSaveTodo(todoInput(existing, { due }));
  } else {
    const refSystem = item.system === "jira" || item.system === "wiki" ? item.system : null;
    await api.wsSaveTodo({
      title: item.title,
      notes: item.reason,
      due,
      refSystem,
      refKey: refSystem ? item.key : null,
      refTitle: refSystem ? item.title : null,
    });
  }
  if (item.activityIds.length > 0) {
    await api.jiraActivityRead(item.activityIds).catch(() => {});
  }
  workspaceChanged();
  await refreshAttention();
}
