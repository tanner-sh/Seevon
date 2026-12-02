import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";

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

export const PAGE_IDS: PageId[] = [
  "home",
  "todos",
  "notes",
  "kb",
  ...(__SEEVON_INTELLIGENCE__ ? (["tasks", "workflows", "agents", "artifacts"] as PageId[]) : []),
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
}

const NavContext = createContext<NavContextValue | null>(null);
const STORAGE_KEY = "seevon.lastPage";

function initialTarget(): NavTarget {
  try {
    const saved = localStorage.getItem(STORAGE_KEY) as PageId | null;
    if (saved && PAGE_IDS.includes(saved) && saved !== "search") {
      return { page: saved };
    }
  } catch {
    // 本地存储不可用时使用默认页面
  }
  return { page: "home" };
}

export function NavProvider({ children, initial, onNavigate }: { children: ReactNode; initial?: NavTarget; onNavigate?: (target: NavTarget) => void }) {
  const [current, setCurrent] = useState<NavTarget>(() => initial ?? initialTarget());
  const navigate = useCallback((target: NavTarget) => {
    const resolved = !__SEEVON_INTELLIGENCE__ && !PAGE_IDS.includes(target.page) ? { page: "home" as const } : target;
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
  }, [onNavigate]);
  const value = useMemo(() => ({ current, navigate }), [current, navigate]);

  return <NavContext.Provider value={value}>{children}</NavContext.Provider>;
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
