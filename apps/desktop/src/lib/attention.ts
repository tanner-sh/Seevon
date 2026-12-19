// Today 页“需要关注”的实时聚合状态（无 Inbox 表，PRD §4.2 / WS-02）。
import { useEffect, useState } from "react";
import {
  ACTIVITY_CHANGED_EVENT,
  api,
  ATTENTION_EVENT,
  SETTINGS_CHANGED_EVENT,
  TASKS_EVENT,
  WORKSPACE_SYNCED_EVENT,
  type AttentionItem,
  type AttentionView,
  type Todo,
} from "../api";
import type { NavTarget } from "../state/nav";
import { isIntelligenceEnabled } from "../state/settings";
import { gitlabRefTarget, todoInput } from "../pages/workspace/todoMenu";
import { publishFeed } from "./activity";
import { WORKSPACE_CHANGED_EVENT, workspaceChanged } from "./workspace";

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
  const trigger = () => void refreshAttention().catch(() => {});
  api.subscribe(ATTENTION_EVENT, trigger);
  api.subscribe(TASKS_EVENT, trigger);
  api.subscribe(SETTINGS_CHANGED_EVENT, trigger);
  api.subscribe(WORKSPACE_SYNCED_EVENT, trigger);
  api.subscribe(ACTIVITY_CHANGED_EVENT, trigger);
  window.addEventListener(WORKSPACE_CHANGED_EVENT, trigger);
}

export function refreshAttention(): Promise<AttentionView> {
  ensureEvents();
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
  if (isIntelligenceEnabled() && item.source === "task" && item.key) return { page: "tasks", taskId: item.key };
  if (item.source === "todo" && item.key) return { page: "todos", todoId: item.key };
  if (item.source === "mr" && item.mrIid && (item.projectId || item.projectPath)) {
    return {
      page: "gitlab",
      projectId: item.projectId ?? undefined,
      projectPath: item.projectPath ?? undefined,
      mrIid: item.mrIid,
    };
  }
  if (item.system === "gitlab" && item.key) return gitlabRefTarget(item.key);
  if (item.system === "jira" && item.key) return { page: "jira", issueKey: item.key };
  if (item.system === "wiki" && item.key) return { page: "wiki", wikiPage: item.key };
  return null;
}

/** 仅对动态类关注项标记源事件已读（直接修改 activity 源状态，不维护独立 Inbox 状态表）。 */
export async function markAttentionActivityRead(item: AttentionItem): Promise<void> {
  if (item.activityIds.length === 0) return;
  const feed = await api.jiraActivityRead(item.activityIds);
  publishFeed(feed);
  await refreshAttention();
}

/** 将外部关注项转为待办并建立来源引用（支持 Jira / Wiki / GitLab MR 去重更新截止日期）。 */
export async function attentionToTodo(item: AttentionItem, due: string | null, todos: Todo[]): Promise<void> {
  const refSystem = item.system === "jira" || item.system === "wiki" || item.system === "gitlab" ? item.system : null;
  const refKey =
    refSystem && item.key
      ? item.key
      : refSystem === "gitlab" && item.projectPath && item.mrIid
        ? `${item.projectPath}!${item.mrIid}`
        : null;
  const existing =
    refSystem && refKey ? todos.find((t) => !t.done && t.refSystem === refSystem && t.refKey === refKey) : null;

  if (existing) {
    await api.wsSaveTodo(todoInput(existing, { due }));
  } else {
    await api.wsSaveTodo({
      title: item.title,
      notes: item.reason,
      due,
      refSystem: refKey ? refSystem : null,
      refKey,
      refTitle: refKey ? item.title : null,
    });
  }
  if (item.activityIds.length > 0) {
    await api.jiraActivityRead(item.activityIds).then(publishFeed, () => {});
  }
  workspaceChanged();
  await refreshAttention();
}
