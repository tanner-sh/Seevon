import { useEffect, useId, useMemo, useRef, useState } from "react";
import { useNav, type NavTarget } from "../state/nav";
import {
  AlertCircle,
  BookOpen,
  CheckSquare,
  CircleDot,
  CornerDownLeft,
  FileText,
  FolderGit2,
  GitPullRequest,
  ListFilter,
  Loader2,
  NotepadText,
  Plus,
  Search,
  Sparkles,
  Square,
  type LucideIcon,
} from "lucide-react";
import { Highlight, useUnifiedSearch } from "../lib/search";
import { useOverlayFocus } from "../lib/useOverlayFocus";
import { TaskStatusPillGate } from "./DelegateTaskGate";
import { backlinkTarget } from "../pages/workspace/Backlinks";
import { StatusPill } from "./common";
import { openLink, routeUrl } from "../lib/links";
import { useSettings } from "../state/settings";

interface Item {
  id: string;
  icon: LucideIcon;
  group: string;
  title: string;
  subtitle?: string;
  extra?: React.ReactNode;
  run: () => void;
}

interface NavCommand {
  id: string;
  label: string;
  keywords: string;
  target: NavTarget;
}

export const HIT_ICONS = { todo: CheckSquare, note: NotepadText, page: BookOpen } as const;
export const HIT_GROUPS = { todo: "待办", note: "笔记", page: "知识库" } as const;
export const MR_STATES: Record<string, string> = { opened: "打开", merged: "已合并", closed: "已关闭", locked: "已锁定" };

/** ⌘K 全局命令面板：页面跳转、新建自主任务/待办，统一搜索工作空间、自主任务与企业系统。 */
export function CommandPalette({
  onClose,
  onQuickTodo,
  onQuickTask,
}: {
  onClose: () => void;
  onQuickTodo: () => void;
  onQuickTask?: () => void;
}) {
  const { navigate } = useNav();
  const { baseUrl, isReady, intelligenceEnabled } = useSettings();
  const [query, setQuery] = useState("");
  const { results, pending: searching, error } = useUnifiedSearch(query, 8);
  const [active, setActive] = useState(0);
  const dialogRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLUListElement>(null);
  const listId = useId();
  const searchable = query.trim().length >= 2 && !/^https?:\/\//.test(query.trim());
  const openSearchPage = () => {
    navigate({ page: "search", searchQuery: query.trim() });
    onClose();
  };

  const { onKeyDown: onOverlayKeyDown } = useOverlayFocus({
    containerRef: dialogRef,
    initialFocusRef: inputRef,
    trapFocus: true,
    isModal: true,
    restoreFocus: true,
    onEscape: onClose,
  });

  const navCommands = useMemo<NavCommand[]>(() => {
    const jiraReady = isReady("jira");
    const wikiReady = isReady("confluence");
    const gitlabReady = isReady("gitlab");

    const cmds: NavCommand[] = [
      { id: "home", label: "今天", keywords: "home today 首页 今天 概览 需要关注 jt", target: { page: "home" } },
      { id: "todos", label: "待办", keywords: "todo 待办 db", target: { page: "todos" } },
      { id: "notes", label: "笔记", keywords: "notes 笔记 bj", target: { page: "notes" } },
      { id: "kb", label: "知识库", keywords: "kb knowledge 知识库 文档 zsk", target: { page: "kb" } },
      ...(intelligenceEnabled
        ? ([
            { id: "tasks", label: "自主任务", keywords: "tasks autonomous 自主任务 智能任务 委托 zzr", target: { page: "tasks" } },
            { id: "workflows", label: "工作流", keywords: "workflows 工作流 模板 gzl", target: { page: "workflows" } },
            { id: "agents", label: "Agents", keywords: "agents provider codex claude acp antigravity 智能体", target: { page: "agents" } },
            { id: "artifacts", label: "交付物", keywords: "artifacts deliverables 交付物 补丁 报告 jfw", target: { page: "artifacts" } },
          ] satisfies NavCommand[])
        : []),
    ];

    if (jiraReady) {
      cmds.push(
        { id: "jira", label: "Jira", keywords: "jira issue 问题 我的问题 wt", target: { page: "jira", jiraTab: "issues" } },
        { id: "jira-activity", label: "动态", keywords: "activity 动态 通知 dt jira", target: { page: "jira", jiraTab: "activity" } },
        { id: "jira-stats", label: "统计", keywords: "stats 统计 报表 tj jira", target: { page: "jira", jiraTab: "stats" } },
      );
    }

    if (wikiReady) {
      cmds.push(
        { id: "wiki", label: "Confluence", keywords: "wiki confluence 文档 页面 空间 wd", target: { page: "wiki", wikiTab: "browse" } },
        { id: "wiki-weekly", label: "周报", keywords: "weekly 周报 zb wiki confluence", target: { page: "wiki", wikiTab: "weekly" } },
      );
      if (!jiraReady) {
        cmds.push({ id: "wiki-activity", label: "动态", keywords: "activity 动态 通知 dt wiki confluence", target: { page: "wiki", wikiTab: "activity" } });
      }
    }

    if (gitlabReady) {
      cmds.push({ id: "gitlab", label: "GitLab", keywords: "gitlab code 代码 项目 合并请求 dm", target: { page: "gitlab" } });
    }

    cmds.push({ id: "settings", label: "设置", keywords: "settings 设置 sz", target: { page: "settings" } });
    return cmds;
  }, [isReady, intelligenceEnabled]);

  const items = useMemo<Item[]>(() => {
    const q = query.trim().toLowerCase();
    const go = (fn: () => void) => () => {
      fn();
      onClose();
    };
    const list: Item[] = navCommands
      .filter((p) => !q || p.label.toLowerCase().includes(q) || p.keywords.includes(q))
      .map((p) => ({
        id: `page-${p.id}`,
        icon: CornerDownLeft,
        group: "跳转",
        title: p.label,
        run: go(() => navigate(p.target)),
      }));
    if (/^https?:\/\//.test(query.trim())) {
      const url = query.trim();
      const route = routeUrl(url, baseUrl);
      if (route) {
        list.unshift({
          id: "open-url",
          icon: CornerDownLeft,
          group: "打开链接",
          title:
            route === "wiki" || route.page === "wiki"
              ? "在应用内打开 Confluence 页面"
              : route.page === "jira"
                ? `打开问题 ${route.issueKey}`
                : route.mrIid
                  ? `打开合并请求 ${route.projectPath ?? ""}!${route.mrIid}`
                  : `打开项目 ${route.projectPath ?? ""}`,
          subtitle: url,
          run: go(() => void openLink(url, baseUrl, navigate)),
        });
      }
    }
    if (intelligenceEnabled && onQuickTask && (!q || "新建自主任务 交给seevon 委托 task agent".includes(q))) {
      list.push({
        id: "action-task",
        icon: Sparkles,
        group: "操作",
        title: "交给 Seevon 执行（新建自主任务）",
        subtitle: "⌘⇧T",
        run: go(onQuickTask),
      });
    }
    if (!q || "新建待办 xjdb todo".includes(q)) {
      list.push({ id: "action-todo", icon: Plus, group: "操作", title: "新建待办", subtitle: "⌘⇧N", run: go(onQuickTodo) });
    }
    if (q.length >= 2 && !/^https?:\/\//.test(q)) {
      list.push({
        id: "search-page",
        icon: ListFilter,
        group: "搜索",
        title: `查看“${query.trim()}”的全部结果`,
        subtitle: "按类型筛选 · ⌘↵",
        run: go(() => navigate({ page: "search", searchQuery: query.trim() })),
      });
      if (isReady("confluence")) {
        list.push({
          id: "wiki-search",
          icon: Search,
          group: "搜索",
          title: `在 Confluence 中搜索“${query.trim()}”`,
          subtitle: "按空间、时间筛选",
          run: go(() => navigate({ page: "wiki", wikiSearch: query.trim() })),
        });
      }
    }
    for (const h of results?.workspace ?? []) {
      const icon = h.itemType === "todo" && !h.done ? Square : HIT_ICONS[h.kind];
      list.push({
        id: `ws-${h.itemType}-${h.id}`,
        icon,
        group: "工作空间",
        title: h.title || "无标题",
        subtitle: `${HIT_GROUPS[h.kind]}${h.snippet ? ` · ${h.snippet}` : ""}`,
        run: go(() => navigate(backlinkTarget(h))),
      });
    }
    if (intelligenceEnabled) {
      for (const t of results?.tasks ?? []) {
        list.push({
          id: `task-${t.id}`,
          icon: Sparkles,
          group: "自主任务",
          title: t.title || "未命名任务",
          subtitle: t.objective,
          extra: <TaskStatusPillGate status={t.status} small />,
          run: go(() => navigate({ page: "tasks", taskId: t.id })),
        });
      }
    }
    for (const i of results?.issues ?? []) {
      const subtitle = i.snippet ? `${i.snippet.source === "comment" ? `${i.snippet.author ?? ""} 的评论：` : "描述："}${i.snippet.text}` : i.project.name;
      list.push({
        id: `issue-${i.key}`,
        icon: CircleDot,
        group: "Jira 问题",
        title: `${i.key} ${i.summary}`,
        subtitle,
        extra: <StatusPill status={i.status} />,
        run: go(() => navigate({ page: "jira", issueKey: i.key })),
      });
    }
    for (const w of results?.pages ?? []) {
      list.push({
        id: `wiki-${w.id}`,
        icon: FileText,
        group: "Confluence 页面",
        title: w.title,
        subtitle: `${w.space}${w.excerpt ? ` · ${w.excerpt}` : ""}`,
        run: go(() => navigate({ page: "wiki", wikiPage: w.id })),
      });
    }
    for (const m of results?.mergeRequests ?? []) {
      list.push({
        id: `mr-${m.id}`,
        icon: GitPullRequest,
        group: "GitLab 合并请求",
        title: `!${m.iid} ${m.title}`,
        subtitle: `${m.reference.split("!")[0]} · ${MR_STATES[m.state] ?? m.state}`,
        run: go(() => navigate({ page: "gitlab", projectId: m.projectId, mrIid: m.iid })),
      });
    }
    for (const p of results?.projects ?? []) {
      list.push({
        id: `project-${p.id}`,
        icon: FolderGit2,
        group: "GitLab 项目",
        title: p.name,
        subtitle: p.pathWithNamespace,
        run: go(() => navigate({ page: "gitlab", projectId: p.id })),
      });
    }
    return list;
  }, [query, results, navCommands, navigate, onClose, onQuickTodo, onQuickTask, baseUrl, isReady]);

  useEffect(() => setActive(0), [query]);
  useEffect(() => setActive((a) => Math.min(a, Math.max(items.length - 1, 0))), [items.length]);

  useEffect(() => {
    listRef.current?.querySelector(".palette-item.active")?.scrollIntoView({ block: "nearest" });
  }, [active]);

  const activeItem = items[active];
  const activeOptionId = activeItem ? `${listId}-opt-${active}` : undefined;

  const onInputKeyDown = (e: React.KeyboardEvent) => {
    if (e.nativeEvent.isComposing) return;
    if (e.key === "ArrowDown") {
      e.preventDefault();
      if (items.length > 0) setActive((a) => Math.min(a + 1, items.length - 1));
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      if (items.length > 0) setActive((a) => Math.max(a - 1, 0));
    } else if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) {
      e.preventDefault();
      if (searchable) openSearchPage();
    } else if (e.key === "Enter") {
      e.preventDefault();
      items[active]?.run();
    }
  };

  const footerError = error ?? (results?.errors.length ? results.errors.join("；") : null);

  let lastGroup = "";
  return (
    <div className="modal-backdrop palette-backdrop" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div
        ref={dialogRef}
        tabIndex={-1}
        className="palette"
        role="dialog"
        aria-modal="true"
        aria-label="全局搜索"
        onKeyDown={onOverlayKeyDown}
      >
        <div className="palette-search">
          {searching ? <Loader2 size={18} className="spin" /> : <Search size={18} />}
          <input
            ref={inputRef}
            className="palette-input"
            role="combobox"
            aria-label="全局搜索"
            aria-expanded="true"
            aria-controls={listId}
            aria-activedescendant={activeOptionId}
            aria-autocomplete="list"
            value={query}
            placeholder={
              intelligenceEnabled
                ? "搜索待办、笔记、知识库、任务、Jira、Confluence、GitLab，或粘贴链接…"
                : "搜索待办、笔记、知识库、Jira、Confluence、GitLab，或粘贴链接…"
            }
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={onInputKeyDown}
          />
        </div>
        <ul id={listId} className="palette-list" role="listbox" aria-label="搜索结果" ref={listRef}>
          {items.length === 0 ? (
            <li className="empty small" role="presentation">
              <span>{query.trim().length === 1 ? "至少输入 2 个字符以搜索工作空间与企业系统" : "没有找到匹配项"}</span>
            </li>
          ) : (
            items.map((item, index) => {
              const header = item.group !== lastGroup ? item.group : null;
              lastGroup = item.group;
              return (
                <li key={item.id} role="presentation">
                  {header && <div className="palette-group">{header}</div>}
                  <button
                    type="button"
                    id={`${listId}-opt-${index}`}
                    role="option"
                    aria-selected={index === active}
                    className={`palette-item${index === active ? " active" : ""}`}
                    onMouseEnter={() => setActive(index)}
                    onClick={item.run}
                  >
                    <item.icon size={15} />
                    <span className="ellipsis grow">
                      <Highlight text={item.title} query={searchable && item.group !== "搜索" ? query : ""} />
                      {item.subtitle && <span className="muted small"> · {item.subtitle}</span>}
                    </span>
                    {item.extra}
                  </button>
                </li>
              );
            })
          )}
        </ul>
        <div className="palette-footer muted small">
          {footerError ? (
            <div className="notice error small grow" role="alert">
              <AlertCircle size={14} />
              <span className="grow">{footerError}</span>
            </div>
          ) : (
            <>
              <span><kbd>↑</kbd> <kbd>↓</kbd> 选择</span>
              <span><kbd>↵</kbd> 打开</span>
              <span><kbd>⌘</kbd> <kbd>↵</kbd> 全部结果</span>
              <span><kbd>Esc</kbd> 关闭</span>
            </>
          )}
        </div>
      </div>
    </div>
  );
}
