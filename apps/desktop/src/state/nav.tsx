import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { isIntelligenceEnabled } from "./settings";

export type PageId =
  | "home"
  | "todos"
  | "notes"
  | "kb"
  | "tasks"
  | "workflows"
  | "agents"
  | "artifacts"
  | "jira"
  | "wiki"
  | "gitlab"
  | "activity"
  | "weekly"
  | "stats"
  | "settings"
  | "search";

export const INTELLIGENCE_PAGE_IDS = new Set<PageId>(["tasks", "workflows", "agents", "artifacts"]);

export const PAGE_IDS: PageId[] = [
  "home",
  "todos",
  "notes",
  "kb",
  "tasks",
  "workflows",
  "agents",
  "artifacts",
  "jira",
  "wiki",
  "gitlab",
  "activity",
  "weekly",
  "stats",
  "settings",
  "search",
];

/** 跳转时附带的目标参数。 */
export interface NavTarget {
  page: PageId;
  issueKey?: string;
  projectId?: number;
  docId?: string;
  todoId?: string;
  taskId?: string;
  jql?: string;
  wikiPage?: string;
  wikiSearch?: string;
  anchor?: string;
  projectPath?: string;
  mrIid?: number;
  gitRef?: string;
  gitPath?: string;
  gitKind?: "blob" | "tree" | "commits";
  commitSha?: string;
  searchQuery?: string;
  searchScope?: string;
  jiraTab?: "issues" | "activity" | "stats";
  wikiTab?: "browse" | "weekly" | "activity";
}

interface NavContextValue {
  current: NavTarget;
  navigate: (target: NavTarget) => void;
  registerLeaveGuard: (guard: () => boolean | Promise<boolean>) => () => void;
}

const NavContext = createContext<NavContextValue | null>(null);
const STORAGE_KEY = "seevon.lastPage";

function initialTarget(): NavTarget {
  try {
    const saved = localStorage.getItem(STORAGE_KEY) as PageId | null;
    if (saved && PAGE_IDS.includes(saved) && saved !== "search" && !INTELLIGENCE_PAGE_IDS.has(saved)) {
      return { page: saved };
    }
  } catch {
    // 本地存储不可用时使用默认页面
  }
  return { page: "home" };
}

export function NavProvider({ children, initial, onNavigate }: { children: ReactNode; initial?: NavTarget; onNavigate?: (target: NavTarget) => void }) {
  const [current, setCurrent] = useState<NavTarget>(() => initial ?? initialTarget());
  const currentRef = useRef(current);
  currentRef.current = current;
  const guardsRef = useRef(new Set<() => boolean | Promise<boolean>>());
  const pendingGuardRef = useRef(false);

  const registerLeaveGuard = useCallback((guard: () => boolean | Promise<boolean>) => {
    guardsRef.current.add(guard);
    return () => {
      guardsRef.current.delete(guard);
    };
  }, []);

  const commitNavigate = useCallback(
    (resolved: NavTarget) => {
      if (onNavigate) {
        onNavigate(resolved);
        return;
      }
      setCurrent(resolved);
      try {
        localStorage.setItem(STORAGE_KEY, resolved.page);
      } catch {
        // 本地存储不可用时仍可在当前窗口跳转。
      }
    },
    [onNavigate],
  );

  const navigate = useCallback(
    (target: NavTarget) => {
      const resolved =
        !PAGE_IDS.includes(target.page) || (!isIntelligenceEnabled() && INTELLIGENCE_PAGE_IDS.has(target.page))
          ? { page: "home" as const }
          : target;
      const leavingPage = resolved.page !== currentRef.current.page;
      if (!leavingPage || guardsRef.current.size === 0) {
        commitNavigate(resolved);
        return;
      }
      if (pendingGuardRef.current) return;
      const guards = [...guardsRef.current];
      pendingGuardRef.current = true;
      void (async () => {
        try {
          for (const guard of guards) {
            const allowed = await guard();
            if (!allowed) return;
          }
          commitNavigate(resolved);
        } finally {
          pendingGuardRef.current = false;
        }
      })();
    },
    [commitNavigate],
  );

  const value = useMemo<NavContextValue>(
    () => ({ current, navigate, registerLeaveGuard }),
    [current, navigate, registerLeaveGuard],
  );

  return <NavContext.Provider value={value}>{children}</NavContext.Provider>;
}

/** 离开当前页面前执行确认拦截；仅当 `active` 为 true 时生效。 */
export function useNavLeaveGuard(active: boolean, confirmLeave: () => boolean | Promise<boolean>) {
  const { registerLeaveGuard } = useNav();
  const confirmRef = useRef(confirmLeave);
  confirmRef.current = confirmLeave;
  useEffect(() => {
    if (!active) return;
    return registerLeaveGuard(() => confirmRef.current());
  }, [active, registerLeaveGuard]);
}

export const PageActiveContext = createContext(true);

export function usePageActive(): boolean {
  return useContext(PageActiveContext);
}

export function usePageReturn(onReturn: () => void) {
  const active = usePageActive();
  const wasActive = useRef(active);
  const latest = useRef(onReturn);
  latest.current = onReturn;
  useEffect(() => {
    if (active && !wasActive.current) latest.current();
    wasActive.current = active;
  }, [active]);
}

export function useNav(): NavContextValue {
  const value = useContext(NavContext);
  if (!value) throw new Error("useNav 必须在 NavProvider 内使用");
  return value;
}
