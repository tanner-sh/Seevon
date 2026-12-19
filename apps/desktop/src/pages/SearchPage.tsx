import { PageHeader } from "../components/PageHeader";
import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { CircleDot, Clock3, FileText, FolderGit2, GitPullRequest, Loader2, Search, Sparkles, Square, X } from "lucide-react";
import type { SearchResults } from "../api";
import { Chip, ErrorBox, Skeleton, StatusPill } from "../components/common";
import { HIT_GROUPS, HIT_ICONS, MR_STATES } from "../components/CommandPalette";
import { useMenus } from "../components/MenuHost";
import { detailWindowMenuItem, detailWindowTarget, useDetailRowOpen } from "../components/DetailWindowActions";
import { formatTime } from "../lib/format";
import { Highlight, useUnifiedSearch } from "../lib/search";
import { TaskStatusPillGate } from "../components/DelegateTaskGate";
import { backlinkTarget } from "./workspace/Backlinks";
import { useNav, type NavTarget } from "../state/nav";
import { useSettings } from "../state/settings";

type Scope = "all" | "workspace" | "tasks" | "jira" | "wiki" | "gitlab";

const HISTORY_KEY = "seevon.search.history";
const MAX_HISTORY = 8;

function loadHistory(): string[] {
  try {
    const raw = JSON.parse(localStorage.getItem(HISTORY_KEY) ?? "[]");
    return Array.isArray(raw) ? raw.filter((item): item is string => typeof item === "string" && item.trim().length >= 2).slice(0, MAX_HISTORY) : [];
  } catch {
    return [];
  }
}

function saveHistory(list: string[]) {
  try {
    localStorage.setItem(HISTORY_KEY, JSON.stringify(list.slice(0, MAX_HISTORY)));
  } catch {
    // 忽略本地存储异常
  }
}

function buildScopes(intelligenceEnabled: boolean): [Scope, string][] {
  return [
    ["all", "全部"],
    ["workspace", "工作空间"],
    ...(intelligenceEnabled ? ([["tasks", "自主任务"]] as [Scope, string][]) : []),
    ["jira", "Jira"],
    ["wiki", "Wiki"],
    ["gitlab", "GitLab"],
  ];
}

/** 每类结果的条数；“全部”中每类只显示前几条。 */
const LIMIT = 50;
const PREVIEW = 5;

function count(results: SearchResults | null, scope: Scope, intelligenceEnabled: boolean): number {
  if (!results) return 0;
  switch (scope) {
    case "workspace":
      return results.workspace.length;
    case "tasks":
      return intelligenceEnabled ? results.tasks.length : 0;
    case "jira":
      return results.issues.length;
    case "wiki":
      return results.pages.length;
    case "gitlab":
      return results.mergeRequests.length + results.projects.length;
    default:
      return buildScopes(intelligenceEnabled)
        .slice(1)
        .reduce((n, [s]) => n + count(results, s, intelligenceEnabled), 0);
  }
}

/** 统一搜索：工作空间、自主任务、Jira 问题、Wiki 页面、GitLab 合并请求和项目，按类型筛选。 */
export function SearchPage() {
  const { current } = useNav();
  const { isReady, intelligenceEnabled } = useSettings();
  const allScopes = useMemo(() => buildScopes(intelligenceEnabled), [intelligenceEnabled]);
  const [input, setInput] = useState(current.searchQuery ?? "");
  const [scope, setScope] = useState<Scope>((allScopes.find(([s]) => s === current.searchScope)?.[0] as Scope) ?? "all");
  const [retryNonce, setRetryNonce] = useState(0);
  const [history, setHistory] = useState<string[]>(loadHistory);
  const { results, pending, error } = useUnifiedSearch(input, LIMIT, 250 + (retryNonce % 2));
  const inputRef = useRef<HTMLInputElement>(null);

  const jiraReady = isReady("jira");
  const wikiReady = isReady("confluence");
  const gitlabReady = isReady("gitlab");

  const visibleScopes = useMemo(
    () =>
      allScopes.filter(([s]) => {
        if (s === "jira") return jiraReady || count(results, "jira", intelligenceEnabled) > 0;
        if (s === "wiki") return wikiReady || count(results, "wiki", intelligenceEnabled) > 0;
        if (s === "gitlab") return gitlabReady || count(results, "gitlab", intelligenceEnabled) > 0;
        return true;
      }),
    [allScopes, jiraReady, wikiReady, gitlabReady, results, intelligenceEnabled],
  );

  useEffect(() => {
    if (!visibleScopes.some(([s]) => s === scope)) setScope("all");
  }, [visibleScopes, scope]);

  // 从 ⌘K 再次进入时同步搜索词与范围
  useEffect(() => {
    if (current.page !== "search") return;
    if (current.searchQuery !== undefined) setInput(current.searchQuery);
    if (current.searchScope && allScopes.some(([s]) => s === current.searchScope)) {
      setScope(current.searchScope as Scope);
    }
    inputRef.current?.focus();
  }, [current, allScopes]);

  const q = input.trim();

  // 记录已完成的有效搜索词（仅存短查询词，不存正文或 URL）
  useEffect(() => {
    if (!results || pending || q.length < 2 || q.length > 80 || /^https?:\/\//.test(q)) return;
    if (count(results, "all", intelligenceEnabled) === 0) return;
    setHistory((prev) => {
      const next = [q, ...prev.filter((item) => item !== q)].slice(0, MAX_HISTORY);
      saveHistory(next);
      return next;
    });
  }, [results, pending, q]);

  const removeHistory = (term: string) => {
    setHistory((prev) => {
      const next = prev.filter((item) => item !== term);
      saveHistory(next);
      return next;
    });
  };

  const show = (s: Scope) => scope === "all" || scope === s;
  const take = <T,>(list: T[]) => (scope === "all" ? list.slice(0, PREVIEW) : list);
  const more = (s: Scope, n: number) =>
    scope === "all" && n > PREVIEW ? (
      <button type="button" className="link small search-more" onClick={() => setScope(s)}>
        查看全部 {n} 条
      </button>
    ) : null;

  const totalAll = count(results, "all", intelligenceEnabled);
  const totalScope = count(results, scope, intelligenceEnabled);

  return (
    <section className="page search-page">
      <PageHeader
        title="搜索"
        description={
          intelligenceEnabled
            ? "本机数据（待办、笔记、知识库、自主任务、本机问题库和 Wiki 库）先显示，GitLab 等服务器结果随后补上。"
            : "本机数据（待办、笔记、知识库、本机问题库和 Wiki 库）先显示，GitLab 等服务器结果随后补上。"
        }
      />
      <div className="input-icon search-input">
        {pending ? <Loader2 size={16} className="spin" /> : <Search size={16} />}
        <input
          ref={inputRef}
          autoFocus
          value={input}
          aria-label="全局搜索"
          placeholder="输入至少两个字"
          onChange={(e) => setInput(e.target.value)}
        />
        {input.length > 0 && (
          <button
            type="button"
            className="btn subtle icon search-clear"
            title="清空搜索词"
            aria-label="清空搜索词"
            onClick={() => {
              setInput("");
              inputRef.current?.focus();
            }}
          >
            <X size={14} />
          </button>
        )}
      </div>
      <div className="segmented" role="tablist" aria-label="搜索范围">
        {visibleScopes.map(([s, label]) => (
          <button
            key={s}
            type="button"
            role="tab"
            aria-selected={scope === s}
            className={scope === s ? "active" : ""}
            onClick={() => setScope(s)}
          >
            {label}
            {results && <span className="seg-count">{count(results, s, intelligenceEnabled)}</span>}
          </button>
        ))}
      </div>
      {error && <ErrorBox message={error} onRetry={() => setRetryNonce((n) => n + 1)} />}
      {results && results.errors.length > 0 && <p className="notice warn small">{results.errors.join("；")}</p>}
      {q.length < 2 && (
        <>
          {history.length > 0 && (
            <div className="search-history">
              <span className="search-history-label">
                <Clock3 size={12} /> 最近搜索
              </span>
              {history.map((term) => (
                <Chip
                  key={term}
                  onClick={() => {
                    setInput(term);
                    inputRef.current?.focus();
                  }}
                  onRemove={() => removeHistory(term)}
                  removeLabel={`删除搜索记录 ${term}`}
                >
                  {term}
                </Chip>
              ))}
            </div>
          )}
          <div className="empty">
            <Search size={24} />
            <p className="muted">输入至少两个字开始搜索。</p>
          </div>
        </>
      )}
      {q.length >= 2 && pending && !results && <Skeleton lines={5} height={18} />}
      {results && q.length >= 2 && totalScope === 0 && !pending && (
        <div className="empty">
          <Search size={24} />
          <p className="muted">
            {scope !== "all" && totalAll > 0
              ? `当前范围没有匹配结果，但在「全部」中找到 ${totalAll} 条。`
              : "没有找到相关内容。"}
          </p>
          {scope !== "all" && totalAll > 0 && (
            <button type="button" className="btn" onClick={() => setScope("all")}>
              切换到「全部」查看 {totalAll} 条
            </button>
          )}
        </div>
      )}

      {results && (
        <>
          {show("workspace") && results.workspace.length > 0 && (
            <ResultGroup title="工作空间" n={results.workspace.length} more={more("workspace", results.workspace.length)}>
              {take(results.workspace).map((h) => {
                const Icon = h.itemType === "todo" && !h.done ? Square : HIT_ICONS[h.kind];
                return (
                  <Row
                    key={`${h.itemType}-${h.id}`}
                    rowKey={`ws:${h.itemType}:${h.id}`}
                    icon={<Icon size={15} />}
                    target={backlinkTarget(h)}
                    title={h.title || "无标题"}
                    query={q}
                    meta={HIT_GROUPS[h.kind]}
                    snippet={h.snippet}
                    done={h.done}
                  />
                );
              })}
            </ResultGroup>
          )}
          {intelligenceEnabled && show("tasks") && results.tasks.length > 0 && (
            <ResultGroup title="自主任务" n={results.tasks.length} more={more("tasks", results.tasks.length)}>
              {take(results.tasks).map((t) => (
                <Row
                  key={t.id}
                  rowKey={`task:${t.id}`}
                  icon={<Sparkles size={15} />}
                  target={{ page: "tasks", taskId: t.id }}
                  title={t.title || "未命名任务"}
                  query={q}
                  meta={`${t.spec.workflowId} · rev.${t.revision} · ${formatTime(new Date(t.updatedAt).toISOString())}`}
                  snippet={t.objective}
                  extra={<TaskStatusPillGate status={t.status} small />}
                />
              ))}
            </ResultGroup>
          )}
          {show("jira") && results.issues.length > 0 && (
            <ResultGroup title="Jira 问题" note={results.issuesSource === "local" ? "本机问题库" : "Jira 搜索"} n={results.issues.length} more={more("jira", results.issues.length)}>
              {take(results.issues).map((i) => (
                <Row
                  key={i.key}
                  rowKey={`jira:${i.key}`}
                  icon={<CircleDot size={15} />}
                  target={{ page: "jira", issueKey: i.key }}
                  issue={i}
                  title={`${i.key} ${i.summary}`}
                  query={q}
                  meta={[i.project.name, i.assignee, i.resolved ? `${formatTime(i.resolved)} 解决` : formatTime(i.updated)].filter(Boolean).join(" · ")}
                  snippet={i.snippet ? `${i.snippet.source === "comment" ? `${i.snippet.author ?? ""}：` : ""}${i.snippet.text}` : undefined}
                  extra={<StatusPill status={i.status} />}
                />
              ))}
            </ResultGroup>
          )}
          {show("wiki") && results.pages.length > 0 && (
            <ResultGroup title="Wiki 页面" n={results.pages.length} more={more("wiki", results.pages.length)}>
              {take(results.pages).map((w) => (
                <Row
                  key={w.id}
                  rowKey={`wiki:${w.id}`}
                  icon={<FileText size={15} />}
                  target={{ page: "wiki", wikiPage: w.id }}
                  wikiPage={w}
                  title={w.title}
                  query={q}
                  meta={w.space}
                  snippet={w.excerpt}
                />
              ))}
            </ResultGroup>
          )}
          {show("gitlab") && results.mergeRequests.length > 0 && (
            <ResultGroup title="GitLab 合并请求" n={results.mergeRequests.length} more={more("gitlab", count(results, "gitlab", intelligenceEnabled))}>
              {take(results.mergeRequests).map((m) => (
                <Row
                  key={m.id}
                  rowKey={`mr:${m.projectId}:${m.iid}`}
                  icon={<GitPullRequest size={15} />}
                  target={{ page: "gitlab", projectId: m.projectId, mrIid: m.iid }}
                  title={`!${m.iid} ${m.title}`}
                  query={q}
                  meta={`${m.reference.split("!")[0]} · ${m.author.name} · ${formatTime(m.updatedAt)}`}
                  extra={<span className="tag muted-tag">{MR_STATES[m.state] ?? m.state}</span>}
                />
              ))}
            </ResultGroup>
          )}
          {show("gitlab") && results.projects.length > 0 && (
            <ResultGroup title="GitLab 项目" n={results.projects.length} more={more("gitlab", count(results, "gitlab", intelligenceEnabled))}>
              {take(results.projects).map((p) => (
                <Row
                  key={p.id}
                  rowKey={`project:${p.id}`}
                  icon={<FolderGit2 size={15} />}
                  target={{ page: "gitlab", projectId: p.id }}
                  title={p.name}
                  query={q}
                  meta={p.pathWithNamespace}
                  snippet={p.description ?? undefined}
                />
              ))}
            </ResultGroup>
          )}
        </>
      )}
    </section>
  );
}

function ResultGroup({ title, n, note, more, children }: { title: string; n: number; note?: string; more?: ReactNode; children: ReactNode }) {
  return (
    <div className="search-group">
      <h2>
        {title} <span className="count">{n}</span>
        {note && <span className="muted small">{note}</span>}
        <span className="spacer" />
        {more}
      </h2>
      <ul className="search-results">{children}</ul>
    </div>
  );
}

function Row(props: {
  rowKey: string;
  icon: ReactNode;
  title: string;
  query: string;
  target?: NavTarget;
  onOpen?: () => void;
  meta?: string;
  snippet?: string;
  extra?: ReactNode;
  done?: boolean;
  issue?: Parameters<ReturnType<typeof useMenus>["issue"]>[0];
  wikiPage?: { id: string; title: string; space: string };
}) {
  const { navigate } = useNav();
  const menus = useMenus();
  const open = props.onOpen ?? (() => props.target && navigate(props.target));
  const standalone = detailWindowTarget(props.target);
  const bindOpen = useDetailRowOpen();
  const menuKey = `search:${props.rowKey}`;
  const onContextMenu = props.issue
    ? (e: React.MouseEvent) => menus.open(e, menus.issue(props.issue!), menuKey)
    : props.wikiPage
      ? (e: React.MouseEvent) => menus.open(e, menus.wikiPage(props.wikiPage!), menuKey)
      : standalone
        ? (e: React.MouseEvent) => menus.open(e, [detailWindowMenuItem(standalone)], menuKey)
        : undefined;
  return (
    <li>
      <div
        className={`search-row${menus.target === menuKey ? " menu-target" : ""}`}
        role="button"
        tabIndex={0}
        {...bindOpen(standalone, open)}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            open();
          }
        }}
        onContextMenu={onContextMenu}
      >
        <span className="search-row-icon muted">{props.icon}</span>
        <span className="search-row-body">
          <span className={`search-row-title ellipsis${props.done ? " strike" : ""}`}>
            <Highlight text={props.title} query={props.query} />
          </span>
          {props.meta && <span className="muted small ellipsis">{props.meta}</span>}
          {props.snippet && (
            <span className="search-row-snippet hit-snippet">
              <Highlight text={props.snippet} query={props.query} />
            </span>
          )}
        </span>
        {props.extra}
      </div>
    </li>
  );
}
