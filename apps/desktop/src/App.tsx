import { lazy, Suspense, useCallback, useEffect, useLayoutEffect, useRef, useState, type ComponentType, type ReactNode } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  BookOpen,
  BookText,
  Bot,
  CheckSquare,
  CircleDot,
  FolderGit2,
  GitBranch,
  LayoutDashboard,
  NotepadText,
  PackageCheck,
  PanelLeft,
  Plug,
  Search,
  Settings2,
  Sparkles,
  type LucideProps,
} from "lucide-react";
import { CommandPalette } from "./components/CommandPalette";
import { Spinner } from "./components/common";
import { ErrorBoundary } from "./components/ErrorBoundary";
import { MenuHost } from "./components/MenuHost";
import { api, isDesktopRuntime, NAVIGATE_MAIN_EVENT, TASKS_EVENT, TRAY_EVENT } from "./api";
import { hasActiveModal } from "./lib/useOverlayFocus";
import { countMyIssues } from "./lib/notify";
import { ACTIVITY_INTERVAL_MS, pollActivity } from "./lib/activity";
import { checkReminders, useReminderIssueChanges, useReminders } from "./lib/reminders";
import { refreshAttention, useAttention } from "./lib/attention";
import { useWorkspaceRefresh, workspaceChanged } from "./lib/workspace";
import { HomePage } from "./pages/HomePage";
import { QuickTodo } from "./pages/workspace/QuickTodo";
import { DelegateTaskGate } from "./components/DelegateTaskGate";
import { TransferPanel } from "./components/TransferPanel";
import { Toasts } from "./components/Toast";
import { WebLoginNotice } from "./components/WebLoginNotice";
import { FileDropLayer } from "./components/FileDropLayer";
import { ToolbarSlotContext } from "./components/ToolbarSlot";
import { NavProvider, PAGE_IDS, PageActiveContext, useNav, type NavTarget, type PageId } from "./state/nav";
import { openLink } from "./lib/links";
import { SettingsProvider, useSettings } from "./state/settings";

const page = <K extends string>(load: () => Promise<Record<K, ComponentType>>, name: K) => lazy(() => load().then((m) => ({ default: m[name] })));
const ActivityPage = page(() => import("./pages/jira/ActivityPage"), "ActivityPage");
const StatsPage = page(() => import("./pages/jira/StatsPage"), "StatsPage");
const KnowledgePage = page(() => import("./pages/workspace/KnowledgePage"), "KnowledgePage");
const NotesPage = page(() => import("./pages/workspace/NotesPage"), "NotesPage");
const TodoPage = page(() => import("./pages/workspace/TodoPage"), "TodoPage");
const TasksPage = __SEEVON_INTELLIGENCE__ ? page(() => import("./pages/intelligence/TasksPage"), "TasksPage") : null;
const WorkflowsPage = __SEEVON_INTELLIGENCE__ ? page(() => import("./pages/intelligence/WorkflowsPage"), "WorkflowsPage") : null;
const AgentsPage = __SEEVON_INTELLIGENCE__ ? page(() => import("./pages/intelligence/AgentsPage"), "AgentsPage") : null;
const ArtifactsPage = __SEEVON_INTELLIGENCE__ ? page(() => import("./pages/intelligence/ArtifactsPage"), "ArtifactsPage") : null;
const SettingsPage = page(() => import("./pages/SettingsPage"), "SettingsPage");
const GitlabPage = page(() => import("./pages/gitlab/GitlabPage"), "GitlabPage");
const JiraHubPage = page(() => import("./pages/jira/JiraHubPage"), "JiraHubPage");
const WeeklyPage = page(() => import("./pages/weekly/WeeklyPage"), "WeeklyPage");
const WikiHubPage = page(() => import("./pages/wiki/WikiHubPage"), "WikiHubPage");
const SearchPage = page(() => import("./pages/SearchPage"), "SearchPage");

const KEEP_ALIVE: Partial<Record<PageId, ComponentType>> = {
  todos: TodoPage,
  notes: NotesPage,
  kb: KnowledgePage,
  ...(__SEEVON_INTELLIGENCE__ && TasksPage ? { tasks: TasksPage } : {}),
  jira: JiraHubPage,
  wiki: WikiHubPage,
  gitlab: GitlabPage,
};

type NavEntry = { id: PageId; label: string; icon: ComponentType<LucideProps> };

const WORKSPACE_NAV: NavEntry[] = [
  { id: "todos", label: "待办", icon: CheckSquare },
  { id: "notes", label: "笔记", icon: NotepadText },
  { id: "kb", label: "知识库", icon: BookOpen },
];

const INTELLIGENCE_NAV: NavEntry[] = __SEEVON_INTELLIGENCE__
  ? [
      { id: "tasks", label: "自主任务", icon: Sparkles },
      { id: "workflows", label: "工作流", icon: GitBranch },
      { id: "agents", label: "Agents", icon: Bot },
      { id: "artifacts", label: "交付物", icon: PackageCheck },
    ]
  : [];

const ENTERPRISE_NAV: (NavEntry & { service: "jira" | "confluence" | "gitlab" })[] = [
  { id: "jira", label: "Jira", icon: CircleDot, service: "jira" },
  { id: "wiki", label: "Confluence", icon: BookText, service: "confluence" },
  { id: "gitlab", label: "GitLab", icon: FolderGit2, service: "gitlab" },
];

/** ⌘1…⌘9、⌘0 依次对应的页面；侧栏提示里的快捷键也由它生成。 */
const SHORTCUT_ORDER: PageId[] = [
  "home",
  "todos",
  "notes",
  "kb",
  ...(__SEEVON_INTELLIGENCE__ ? (["tasks", "workflows", "agents", "artifacts"] as PageId[]) : []),
  "jira",
  "wiki",
  ...(!__SEEVON_INTELLIGENCE__ ? (["gitlab"] as PageId[]) : []),
];
const shortcutKey = (id: PageId): string | undefined => {
  const index = SHORTCUT_ORDER.indexOf(id);
  return index < 0 ? undefined : index === 9 ? "0" : String(index + 1);
};
const SIDEBAR_HIDDEN_KEY = "seevon.sidebarHidden";

/** 顶栏左侧显示的页面标题，与侧栏名称一致。 */
const PAGE_TITLES: Partial<Record<PageId, string>> = {
  home: "今天",
  ...Object.fromEntries([...WORKSPACE_NAV, ...INTELLIGENCE_NAV, ...ENTERPRISE_NAV].map((item) => [item.id, item.label])),
  activity: "动态",
  weekly: "周报",
  stats: "统计",
  settings: "设置",
  search: "搜索",
};
const pageTitle = (id: PageId) => PAGE_TITLES[id] ?? "";

export function App() {
  return (
    <SettingsProvider>
      <NavProvider>
        <MenuHost>
          <Shell />
        </MenuHost>
      </NavProvider>
    </SettingsProvider>
  );
}

function Shell() {
  const { current, navigate } = useNav();
  const { isReady, baseUrl } = useSettings();
  const [sidebarHidden, setSidebarHidden] = useState(() => {
    try {
      return localStorage.getItem(SIDEBAR_HIDDEN_KEY) === "true";
    } catch {
      return false;
    }
  });
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [toolbarSlot, setToolbarSlot] = useState<HTMLDivElement | null>(null);
  const [quickTodo, setQuickTodo] = useState(false);
  const [quickTask, setQuickTask] = useState(false);
  const [issueCount, setIssueCount] = useState<number | null>(null);
  const [activeTaskCount, setActiveTaskCount] = useState<number | null>(null);
  const [kept, setKept] = useState<PageId[]>([]);
  if (KEEP_ALIVE[current.page] && !kept.includes(current.page)) setKept([...kept, current.page]);

  const jiraReady = isReady("jira");
  const wikiReady = isReady("confluence");
  const gitlabReady = isReady("gitlab");
  const configuredEnterprise = ENTERPRISE_NAV.filter((item) => isReady(item.service));

  useEffect(() => {
    try {
      localStorage.setItem(SIDEBAR_HIDDEN_KEY, String(sidebarHidden));
    } catch {
      // 本地存储不可用时仍可在当前窗口切换侧栏。
    }
  }, [sidebarHidden]);

  useEffect(() => {
    if (!isDesktopRuntime()) return;
    let disposed = false;
    let unlisten: (() => void) | undefined;
    const win = getCurrentWindow();
    const syncFullscreen = () => {
      void win.isFullscreen().then((fs) => {
        if (!disposed) document.documentElement.classList.toggle("fullscreen", fs);
      }).catch(() => {});
    };
    syncFullscreen();
    void win.onResized(syncFullscreen).then((fn) => {
      if (disposed) fn();
      else unlisten = fn;
    }).catch(() => {});
    return () => {
      disposed = true;
      unlisten?.();
      document.documentElement.classList.remove("fullscreen");
    };
  }, []);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.isComposing || !(e.metaKey || e.ctrlKey)) return;
      if (e.key.toLowerCase() === "k") {
        if (!paletteOpen && hasActiveModal()) return;
        e.preventDefault();
        setPaletteOpen((open) => !open);
        return;
      }
      if (hasActiveModal()) return;
      if (e.shiftKey && e.key.toLowerCase() === "n") {
        e.preventDefault();
        setQuickTodo(true);
        return;
      }
      if (__SEEVON_INTELLIGENCE__ && e.shiftKey && e.key.toLowerCase() === "t") {
        e.preventDefault();
        setQuickTask(true);
        return;
      }
      if (e.key === ",") {
        e.preventDefault();
        navigate({ page: "settings" });
        return;
      }
      const index = /^[0-9]$/.test(e.key) ? (e.key === "0" ? 9 : Number(e.key) - 1) : -1;
      if (!e.shiftKey && !e.altKey && index >= 0 && index < SHORTCUT_ORDER.length) {
        const targetPage = SHORTCUT_ORDER[index];
        if ((targetPage === "jira" && !jiraReady) || (targetPage === "wiki" && !wikiReady) || (targetPage === "gitlab" && !gitlabReady)) {
          return;
        }
        e.preventDefault();
        navigate({ page: targetPage });
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [navigate, jiraReady, wikiReady, gitlabReady, paletteOpen]);

  useEffect(() => {
    void refreshAttention().catch(() => {});
  }, []);

  const loadActiveTasks = useCallback(() => {
    if (!__SEEVON_INTELLIGENCE__) return;
    api.taskList().then(
      (list) => setActiveTaskCount(list.filter((t) => !["DELIVERED", "FAILED", "CANCELLED"].includes(t.status)).length),
      () => {},
    );
  }, []);
  useEffect(() => {
    if (!__SEEVON_INTELLIGENCE__) return;
    loadActiveTasks();
    return api.subscribe(TASKS_EVENT, loadActiveTasks);
  }, [loadActiveTasks]);

  useEffect(() => {
    return api.subscribe<NavTarget>(NAVIGATE_MAIN_EVENT, (target) => {
      if (target && PAGE_IDS.includes(target.page)) navigate(target);
    });
  }, [navigate]);

  useEffect(() => {
    return api.subscribe<string>(TRAY_EVENT, (payload) => {
      if (payload === "quick-todo") setQuickTodo(true);
      else if (__SEEVON_INTELLIGENCE__ && (payload === "new-task" || payload === "quick-task")) setQuickTask(true);
      else if (payload === "gitlab") navigate({ page: "gitlab" });
      else if (payload === "search") setPaletteOpen(true);
      else if (payload.startsWith("page:")) {
        const targetPage = payload.slice(5) as PageId;
        if (!__SEEVON_INTELLIGENCE__ && targetPage === "tasks") return;
        if (PAGE_IDS.includes(targetPage)) navigate({ page: targetPage });
      } else if (payload.startsWith("url:")) {
        void openLink(payload.slice(4), baseUrl, navigate);
      }
    });
  }, [navigate, baseUrl]);

  const attention = useAttention();
  const [unscheduled, setUnscheduled] = useState<number | null>(null);
  const loadUnscheduled = useCallback(() => {
    api.wsTodos().then((list) => setUnscheduled(list.filter((t) => !t.done && t.due === null).length), () => {});
  }, []);
  useEffect(loadUnscheduled, [loadUnscheduled]);
  useWorkspaceRefresh(loadUnscheduled);

  const counts: Partial<Record<PageId, number | null | undefined>> = {
    home: attention?.items.length,
    todos: unscheduled,
    tasks: activeTaskCount,
    jira: issueCount,
  };
  const reminders = useReminders();
  useReminderIssueChanges(jiraReady);
  const overdue = reminders?.items.filter((r) => r.kind === "overdue" || r.kind === "today").length ?? 0;

  useEffect(() => {
    if (!jiraReady && !wikiReady) return;
    let rounds = 0;
    const run = () => {
      void pollActivity()
        .catch(() => {})
        .finally(() => void refreshAttention().catch(() => {}));
      if (jiraReady && rounds++ % 3 === 0) {
        void countMyIssues().then(setIssueCount, () => {});
        void checkReminders().catch(() => {});
        api.wsRefreshJiraTodos().then((r) => r && r.added + r.completed + r.reopened > 0 && workspaceChanged(), () => {});
      }
    };
    run();
    const timer = setInterval(run, ACTIVITY_INTERVAL_MS);
    return () => clearInterval(timer);
  }, [jiraReady, wikiReady]);

  const sidebarAction = sidebarHidden ? "显示侧边栏" : "隐藏侧边栏";

  return (
    <div className={`shell${sidebarHidden ? " sidebar-hidden" : ""}`}>
      <header className="shell-toolbar" data-tauri-drag-region>
        <div className="toolbar-global">
          <button
            type="button"
            className="btn subtle icon sidebar-toggle"
            aria-label={sidebarAction}
            aria-controls="main-navigation"
            aria-expanded={!sidebarHidden}
            title={sidebarAction}
            onClick={() => setSidebarHidden((hidden) => !hidden)}
          >
            <PanelLeft size={16} strokeWidth={1.75} />
          </button>
        </div>
        <div className="toolbar-main">
          <div className="toolbar-title">{pageTitle(current.page)}</div>
          <div className="toolbar-slot" ref={setToolbarSlot} />
          <div className="toolbar-utilities">
            <WebLoginNotice />
            <TransferPanel />
          </div>
        </div>
      </header>
      <nav id="main-navigation" className="sidebar" aria-label="主导航" hidden={sidebarHidden}>
        <button
          type="button"
          className="search-trigger"
          onClick={() => setPaletteOpen(true)}
          title={__SEEVON_INTELLIGENCE__ ? "搜索工作空间、任务与企业系统（⌘K）" : "搜索工作空间与企业系统（⌘K）"}
        >
          <Search size={14} />
          <span>搜索</span>
          <kbd>⌘K</kbd>
        </button>

        <div className="sidebar-links">
          <div className="nav-group">
            <NavButton
              id="home"
              label="今天"
              icon={LayoutDashboard}
              shortcut={shortcutKey("home")}
              active={current.page === "home"}
              count={counts.home || null}
              onClick={() => navigate({ page: "home" })}
            />
          </div>

          <div className="nav-group">
            <div className="nav-group-label">工作空间</div>
            {WORKSPACE_NAV.map((item) => (
              <NavButton
                key={item.id}
                {...item}
                shortcut={shortcutKey(item.id)}
                active={current.page === item.id}
                count={counts[item.id] || null}
                onClick={() => navigate({ page: item.id })}
              />
            ))}
          </div>

          {__SEEVON_INTELLIGENCE__ && (
            <div className="nav-group">
              <div className="nav-group-label">智能工作</div>
              {INTELLIGENCE_NAV.map((item) => (
                <NavButton
                  key={item.id}
                  {...item}
                  shortcut={shortcutKey(item.id)}
                  active={current.page === item.id}
                  count={counts[item.id] || null}
                  onClick={() => navigate({ page: item.id })}
                />
              ))}
            </div>
          )}

          <div className="nav-group">
            <div className="nav-group-label">企业系统</div>
            {configuredEnterprise.length > 0 ? (
              configuredEnterprise.map((item) => (
                <NavButton
                  key={item.id}
                  id={item.id}
                  label={item.label}
                  icon={item.icon}
                  shortcut={shortcutKey(item.id)}
                  active={current.page === item.id}
                  count={counts[item.id] || null}
                  alert={item.id === "jira" && overdue > 0 ? `${overdue} 个问题已逾期或今天到期` : undefined}
                  onClick={() => navigate({ page: item.id })}
                />
              ))
            ) : (
              <button type="button" className="nav-item muted" onClick={() => navigate({ page: "settings" })} title="配置 Jira、Confluence 或 GitLab 连接器">
                <Plug size={15} strokeWidth={2} />
                连接企业系统…
              </button>
            )}
          </div>
        </div>

        <div className="sidebar-footer">
          <NavButton id="settings" label="设置" icon={Settings2} shortcut="," active={current.page === "settings"} onClick={() => navigate({ page: "settings" })} />
        </div>
      </nav>

      <div className="main">
        <ToolbarSlotContext.Provider value={toolbarSlot}>
        <main className="content">
          {kept.map((id) => {
            const Page = KEEP_ALIVE[id]!;
            return (
              <PageSlot key={id} active={current.page === id}>
                <Page />
              </PageSlot>
            );
          })}
          {!KEEP_ALIVE[current.page] && (
            <ErrorBoundary resetKey={current.page}>
              <Suspense fallback={<div className="page"><Spinner /></div>}>
                {current.page === "home" && <HomePage />}
                {__SEEVON_INTELLIGENCE__ && WorkflowsPage && current.page === "workflows" && <WorkflowsPage />}
                {__SEEVON_INTELLIGENCE__ && AgentsPage && current.page === "agents" && <AgentsPage />}
                {__SEEVON_INTELLIGENCE__ && ArtifactsPage && current.page === "artifacts" && <ArtifactsPage />}
                {current.page === "activity" && <ActivityPage />}
                {current.page === "weekly" && <WeeklyPage />}
                {current.page === "stats" && <StatsPage />}
                {current.page === "settings" && <SettingsPage />}
                {current.page === "search" && <SearchPage />}
              </Suspense>
            </ErrorBoundary>
          )}
        </main>
        </ToolbarSlotContext.Provider>
      </div>
      {paletteOpen && (
        <CommandPalette
          onClose={() => setPaletteOpen(false)}
          onQuickTodo={() => setQuickTodo(true)}
          onQuickTask={__SEEVON_INTELLIGENCE__ ? () => setQuickTask(true) : undefined}
        />
      )}
      {quickTodo && <QuickTodo onClose={() => setQuickTodo(false)} />}
      {__SEEVON_INTELLIGENCE__ && quickTask && <DelegateTaskGate onClose={() => setQuickTask(false)} />}
      <FileDropLayer />
      <Toasts />
    </div>
  );
}

function PageSlot({ active, children }: { active: boolean; children: ReactNode }) {
  const ref = useRef<HTMLDivElement>(null);
  const activeRef = useRef(active);
  const scrolls = useRef(new Map<Element, number>());

  useEffect(() => {
    const slot = ref.current!;
    const onScroll = (e: Event) => {
      if (activeRef.current && e.target instanceof Element) scrolls.current.set(e.target, e.target.scrollTop);
    };
    slot.addEventListener("scroll", onScroll, true);
    return () => slot.removeEventListener("scroll", onScroll, true);
  }, []);

  useLayoutEffect(() => {
    activeRef.current = active;
    const slot = ref.current!;
    if (!active) {
      if (document.activeElement instanceof HTMLElement && slot.contains(document.activeElement)) document.activeElement.blur();
      return;
    }
    for (const [el, top] of scrolls.current) {
      if (!el.isConnected) scrolls.current.delete(el);
      else if (el.scrollTop !== top) el.scrollTop = top;
    }
  }, [active]);

  return (
    <div ref={ref} className="page-slot" hidden={!active}>
      <PageActiveContext.Provider value={active}>
        <ErrorBoundary resetKey={String(active)}>
          <Suspense fallback={<div className="page"><Spinner /></div>}>{children}</Suspense>
        </ErrorBoundary>
      </PageActiveContext.Provider>
    </div>
  );
}

function NavButton(props: {
  id: PageId;
  label: string;
  icon: ComponentType<LucideProps>;
  shortcut?: string;
  active: boolean;
  count?: number | null;
  alert?: string;
  onClick: () => void;
}) {
  const Icon = props.icon;
  return (
    <button
      type="button"
      className={`nav-item${props.active ? " active" : ""}`}
      onClick={props.onClick}
      aria-current={props.active ? "page" : undefined}
      title={`${props.label}${props.shortcut ? `（⌘${props.shortcut}）` : ""}${props.alert ? `\n${props.alert}` : ""}`}
    >
      <Icon size={16} strokeWidth={1.9} />
      {props.label}
      {props.count ? <span className={`nav-count${props.alert ? " alert" : ""}`}>{props.count}</span> : null}
    </button>
  );
}
