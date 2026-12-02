import { createContext, useContext, useEffect, useRef, type MouseEvent } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { AppWindow } from "lucide-react";
import { api, type DetailWindowTarget } from "../api";
import type { NavTarget } from "../state/nav";
import type { MenuAction } from "./ContextMenu";
import { guarded } from "./Toast";

export const DetailWindowContext = createContext<DetailWindowTarget | null>(null);
const LABEL = "在独立窗口打开";

function identity(target: DetailWindowTarget): string {
  switch (target.kind) {
    case "jira": return `jira-${target.key.toUpperCase()}`;
    case "wiki": return `wiki-${target.id}`;
    case "gitlab-project": return `project-${target.projectId}`;
    case "gitlab-mr": return `mr-${target.projectId}-${target.iid}`;
    case "gitlab-commit": return `commit-${target.projectId}-${target.sha.toLowerCase()}`;
  }
}

export function useOwnDetailWindow(target?: DetailWindowTarget): boolean {
  const current = useContext(DetailWindowContext);
  return Boolean(target && current && identity(target) === identity(current));
}

export function useDetailWindowTitle(target: DetailWindowTarget | undefined, title: string | undefined) {
  const ownWindow = useOwnDetailWindow(target);
  useEffect(() => {
    if (ownWindow && title) void getCurrentWindow().setTitle(title).catch(() => {});
  }, [ownWindow, title]);
}

export function detailWindowTarget(nav?: NavTarget): DetailWindowTarget | undefined {
  if (nav?.page === "jira" && nav.issueKey) return { kind: "jira", key: nav.issueKey };
  if (nav?.page === "wiki" && nav.wikiPage) return { kind: "wiki", id: nav.wikiPage, anchor: nav.anchor };
  if (nav?.page === "gitlab" && nav.projectId) {
    if (nav.mrIid) return { kind: "gitlab-mr", projectId: nav.projectId, iid: nav.mrIid };
    if (nav.commitSha) return { kind: "gitlab-commit", projectId: nav.projectId, sha: nav.commitSha };
    return {
      kind: "gitlab-project",
      projectId: nav.projectId,
      gitRef: nav.gitRef,
      gitPath: nav.gitPath,
      gitKind: nav.gitKind,
    };
  }
}

export const openDetailWindow = (target: DetailWindowTarget) => guarded(() => api.openDetailWindow(target));

export function detailWindowMenuItem(target: DetailWindowTarget): MenuAction {
  return { label: LABEL, icon: <AppWindow size={14} />, onSelect: openDetailWindow(target) };
}

/** 列表会随单击离开时，给鼠标双击留出时间。键盘打开仍立即执行。 */
export function useDetailRowOpen() {
  const pending = useRef<number>(undefined);
  useEffect(() => () => window.clearTimeout(pending.current), []);
  return (target: DetailWindowTarget | undefined, preview: () => void, defer = true) => ({
    onClick(event: MouseEvent) {
      window.clearTimeout(pending.current);
      if (!target || !defer || event.detail === 0) preview();
      else if (event.detail === 1) pending.current = window.setTimeout(preview, 350);
    },
    onDoubleClick: target ? () => {
      window.clearTimeout(pending.current);
      void openDetailWindow(target)();
    } : undefined,
  });
}
