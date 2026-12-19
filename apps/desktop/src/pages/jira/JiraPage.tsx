import { Time } from "../../components/Time";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api, errorMessage, type CreateProject, type FieldInfo, type IndexStatus, type IssueDetail, type IssueHit, type IssueSummary, type JiraFilter, type SearchResult } from "../../api";
import { Bookmark, ChevronDown, ChevronRight, CircleDot, Plus, RefreshCw, Search, SlidersHorizontal, X } from "lucide-react";
import { Avatar, ErrorBox, Modal, NotConfigured, Skeleton, StatusPill, SysImg } from "../../components/common";
import { useContextMenu, type MenuInput } from "../../components/ContextMenu";
import { ResizableSplit } from "../../components/ResizableSplit";
import { toast } from "../../components/Toast";
import { formatDateTime, parseTime } from "../../lib/format";
import { matchesMyUnresolvedIssue, removeIssueFromResult, updateIssueInResult, useJiraIssueChange } from "../../lib/jiraChanges";
import { reminderLabel, useReminders } from "../../lib/reminders";
import { markViewed, useUnseen } from "../../lib/viewed";
import { Highlight, useIndexStatus } from "./IndexStatus";
import { useNav, usePageReturn } from "../../state/nav";
import { useSettings } from "../../state/settings";
import { CreateIssueDialog } from "./CreateIssueDialog";
import { useIssueMenu } from "./issueMenu";
import { IssueView } from "./IssueView";
import { openDetailWindow } from "../../components/DetailWindowActions";
import { EMPTY_SEARCH, fieldSort, issueKeyFromText, jqlString, JQL_PRESETS as PRESETS, loadSavedQueries, searchJql, SORTS, storeSavedQueries, withOrder, type SavedQuery, type SearchForm, type SortId } from "./jql";

const PAGE_SIZE = 100;

type Mode = (typeof PRESETS)[number]["id"] | "search" | "jql";

const GROUPS = [
  { id: "none", label: "不分组" },
  { id: "status", label: "按状态" },
  { id: "project", label: "按项目" },
  { id: "priority", label: "按优先级" },
  { id: "assignee", label: "按经办人" },
] as const;
type GroupId = (typeof GROUPS)[number]["id"];

const VIEW_KEY = "seevon.jira.view";
const SOURCE_KEY = "seevon.jira.searchSource";

/** 关键词搜索的来源：本机问题库（即时、离线，可搜评论）或 Jira。 */
type SearchSource = "local" | "jira";

function loadSource(): SearchSource {
  try {
    return localStorage.getItem(SOURCE_KEY) === "jira" ? "jira" : "local";
  } catch {
    return "local";
  }
}

interface ListView {
  sort: SortId;
  group: GroupId;
  /** 每条问题下额外显示的字段 */
  fields: FieldInfo[];
}

/** 最多额外显示的字段数。 */
const MAX_FIELDS = 5;
const DUE_DATE_FIELD: FieldInfo = { id: "duedate", name: "到期日", kind: "date", custom: false };

function listFieldValue(issue: IssueSummary, field: FieldInfo): string | undefined {
  const value = field.id === "duedate" ? issue.dueDate : field.id === "created" ? issue.created : issue.extra?.[field.id];
  if (!value) return;
  return field.kind === "datetime" ? formatDateTime(value) : value;
}

function ListFields({ issue, fields }: { issue: IssueSummary; fields: FieldInfo[] }) {
  const entries = fields.flatMap((field) => {
    const value = listFieldValue(issue, field);
    return value ? [{ ...field, value }] : [];
  });
  if (!entries.length) return null;
  // 列表里只显示值，悬停显示字段名
  return <>
    {entries.map(({ id, name, value }) => (
      <span key={id} className="issue-extra-inline" title={`${name}：${value}`}>{value}</span>
    ))}
  </>;
}

function loadView(): ListView {
  const fallback: ListView = { sort: "default", group: "none", fields: [] };
  try {
    return { ...fallback, ...JSON.parse(localStorage.getItem(VIEW_KEY) ?? "{}") };
  } catch {
    return fallback;
  }
}

function groupOf(issue: IssueSummary, group: GroupId): string {
  switch (group) {
    case "status":
      return issue.status.name;
    case "project":
      return issue.project.name;
    case "priority":
      return issue.priority?.name ?? "无优先级";
    case "assignee":
      return issue.assignee ?? "未分配";
    default:
      return "";
  }
}

export function JiraPage() {
  const { isReady } = useSettings();
  const { current, navigate } = useNav();
  const [mode, setMode] = useState<Mode>("mine");
  /** 当前查询（不含排序调整）；`label` 为常用查询的名称 */
  const [query, setQuery] = useState<{ jql: string; label?: string }>({ jql: PRESETS[0].jql });
  const [customJql, setCustomJql] = useState("");
  const [form, setForm] = useState<SearchForm>(EMPTY_SEARCH);
  const [view, setView] = useState(loadView);
  const [source, setSource] = useState<SearchSource>(loadSource);
  const indexStatus = useIndexStatus();
  const hasLocalIndex = Boolean(indexStatus?.enabled && indexStatus.count > 0);
  /** 本机搜索的结果（含匹配处的摘要）；不是本机搜索时为 null */
  const [hits, setHits] = useState<Map<string, IssueHit> | null>(null);
  const [result, setResult] = useState<SearchResult | null>(null);
  const issues = result?.issues ?? null;
  const total = result?.total ?? 0;
  const [loading, setLoading] = useState(false);
  const [loadingMore, setLoadingMore] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [filter, setFilter] = useState("");
  const [selected, setSelected] = useState<string | null>(current.issueKey ?? null);
  /** 菜单操作修改了问题后递增，让详情重新加载 */
  const [detailVersion, setDetailVersion] = useState(0);
  const [collapsed, setCollapsed] = useState<string[]>([]);
  const [creating, setCreating] = useState(false);
  const [createWarning, setCreateWarning] = useState<string | null>(null);
  const [filters, setFilters] = useState<JiraFilter[]>([]);
  const [saved, setSaved] = useState<SavedQuery[]>(loadSavedQueries);
  const [savingQuery, setSavingQuery] = useState(false);
  const [managing, setManaging] = useState(false);
  const requestId = useRef(0);
  const contextMenu = useContextMenu();
  const toolbarMenu = useContextMenu();

  const exactKey = mode === "search" ? issueKeyFromText(form.text) : null;
  const activeJql = mode === "search" ? searchJql(form) : query.jql;
  const jql = activeJql && !exactKey ? withOrder(activeJql, view.sort) : activeJql;
  const fieldIds = useMemo(() => view.fields.map((f) => f.id), [view.fields]);
  const [choosingFields, setChoosingFields] = useState(false);

  // 从其他页面（概览、全局搜索、相似问题）跳转过来
  useEffect(() => {
    if (current.page !== "jira") return;
    if (current.issueKey) setSelected(current.issueKey);
    if (current.jql) {
      setMode("jql");
      setCustomJql(current.jql);
      setQuery({ jql: current.jql });
      setFilter("");
    }
  }, [current]);

  useEffect(() => {
    try {
      localStorage.setItem(VIEW_KEY, JSON.stringify(view));
    } catch {
      // 不记忆
    }
  }, [view]);

  useEffect(() => {
    if (isReady("jira")) api.jiraFavouriteFilters().then(setFilters, () => setFilters([]));
  }, [isReady]);

  const load = useCallback(async (refresh?: { count: number; excludedKey?: string; changed: IssueDetail }) => {
    if (!jql) return;
    const id = ++requestId.current;
    setError(null);
    setLoading(true);
    const cached = refresh || exactKey ? null : await api.jiraCachedSearch(jql, fieldIds).catch(() => null);
    if (id !== requestId.current) return;
    if (cached) setResult(cached);
    try {
      if (exactKey) {
        const issue = await api.jiraLookupIssue(exactKey, fieldIds);
        if (id !== requestId.current) return;
        const result = { issues: issue ? [issue] : [], total: issue ? 1 : 0 };
        setResult(refresh ? updateIssueInResult(result, refresh.changed, undefined, view.fields) : result);
        return;
      }
      const fresh = await api.jiraSearch(jql, 0, PAGE_SIZE, fieldIds);
      if (id !== requestId.current) return;
      // 修改问题后重新查询已加载的范围，保留用户展开的分页。
      if (refresh && fresh.issues.length < Math.min(refresh.count, fresh.total)) {
        const byKey = new Map(fresh.issues.map((issue) => [issue.key, issue]));
        let offset = fresh.issues.length;
        while (offset > 0 && offset < Math.min(refresh.count, fresh.total)) {
          const next = await api.jiraSearch(jql, offset, PAGE_SIZE, fieldIds);
          if (id !== requestId.current) return;
          fresh.total = next.total;
          if (!next.issues.length) break;
          offset += next.issues.length;
          for (const issue of next.issues) byKey.set(issue.key, issue);
        }
        fresh.issues = [...byKey.values()];
      }
      const result = removeIssueFromResult(fresh, refresh?.excludedKey);
      setResult(refresh ? updateIssueInResult(result, refresh.changed, undefined, view.fields) : result);
    } catch (e) {
      if (id === requestId.current) {
        setError(errorMessage(e));
        if (!cached && !refresh) setResult({ issues: [], total: 0 });
      }
    } finally {
      if (id === requestId.current) setLoading(false);
    }
  }, [jql, fieldIds, exactKey, view.fields]);

  // 完整问题号直接查 Jira，关键词可以由本机问题库查询。
  const localSearch = mode === "search" && !exactKey && source === "local" && hasLocalIndex;

  useEffect(() => {
    if (!isReady("jira")) return;
    if (!jql || exactKey) {
      requestId.current++;
      setHits(null);
      setError(null);
      setResult(null);
      setLoading(Boolean(exactKey));
      if (!exactKey) return;
      setSelected(null);
      const timer = window.setTimeout(() => void load(), 250);
      return () => {
        window.clearTimeout(timer);
        requestId.current++;
      };
    }
    if (!localSearch) {
      setHits(null);
      void load();
    }
  }, [jql, load, exactKey, isReady, localSearch]);

  // 回到 Jira 页面时在原地刷新列表（本机搜索的结果不需要）；加载过更多时不刷新，免得列表变短
  usePageReturn(() => {
    if (isReady("jira") && !localSearch && !exactKey && (issues?.length ?? 0) <= PAGE_SIZE) void load();
  });

  // 本机搜索：输入时即时搜索
  useEffect(() => {
    if (!localSearch || !searchJql(form)) return;
    const id = ++requestId.current;
    const timer = window.setTimeout(() => {
      setError(null);
      api.jiraIndexSearch({ text: form.text, project: form.project, state: form.state, mine: form.who === "me", limit: 200 }).then(
        async (list) => {
          if (id !== requestId.current) return;
          setHits(new Map(list.map((h) => [h.key, h])));
          setResult({ issues: list, total: list.length });
          setLoading(false);
          if (!fieldIds.some((id) => id !== "created") || !list.length) return;
          // 本机索引负责全文搜索，选中的额外字段按这些问题键从 Jira 补齐。
          const batches = [];
          for (let i = 0; i < list.length; i += PAGE_SIZE) {
            const keys = list.slice(i, i + PAGE_SIZE).map((issue) => jqlString(issue.key));
            batches.push(api.jiraSearch(`key in (${keys.join(", ")})`, 0, PAGE_SIZE, fieldIds));
          }
          const replies = await Promise.allSettled(batches);
          if (id !== requestId.current) return;
          const fresh = new Map(replies.flatMap((reply) => reply.status === "fulfilled" ? reply.value.issues : []).map((issue) => [issue.key, issue]));
          const original = new Map(list.map((issue) => [issue.key, issue]));
          setResult((current) => current && {
            ...current,
            issues: current.issues.map((row) => {
              const extra = fresh.get(row.key);
              if (!extra || original.get(row.key) !== row || parseTime(extra.updated) < parseTime(row.updated)) return row;
              return { ...row, extra: extra.extra, dueDate: extra.dueDate };
            }),
          });
        },
        (e) => id === requestId.current && setError(errorMessage(e)),
      );
    }, 120);
    return () => window.clearTimeout(timer);
  }, [localSearch, form, indexStatus?.lastSync, fieldIds]);

  const isUnseen = useUnseen(issues);
  const reminders = useReminders();
  const reminderOf = useMemo(() => new Map((reminders?.items ?? []).map((r) => [r.key, r])), [reminders]);

  const loadMore = async () => {
    if (!issues || !jql) return;
    const id = requestId.current;
    setLoadingMore(true);
    try {
      const result = await api.jiraSearch(jql, issues.length, PAGE_SIZE, fieldIds);
      if (id !== requestId.current) return;
      setResult((current) => ({
        issues: [...(current?.issues ?? []), ...result.issues.filter((i) => !current?.issues.some((x) => x.key === i.key))],
        total: result.total,
      }));
    } catch (e) {
      if (id === requestId.current) setError(errorMessage(e));
    } finally {
      setLoadingMore(false);
    }
  };

  const visible = useMemo(() => {
    const q = filter.trim().toLowerCase();
    if (!issues || !q) return issues ?? [];
    return issues.filter((i) => `${i.key} ${i.summary} ${i.project.name} ${i.status.name} ${i.assignee ?? ""}`.toLowerCase().includes(q));
  }, [issues, filter]);

  // 列表中都是同一个项目时不必每条都显示项目名
  const multiProject = useMemo(() => new Set((issues ?? []).map((i) => i.project.name)).size > 1, [issues]);
  const groups = useMemo(() => {
    if (exactKey || view.group === "none") return [{ name: "", issues: visible }];
    const map = new Map<string, IssueSummary[]>();
    for (const issue of visible) {
      const name = groupOf(issue, view.group);
      map.set(name, [...(map.get(name) ?? []), issue]);
    }
    return [...map.entries()].map(([name, list]) => ({ name, issues: list }));
  }, [visible, view.group, exactKey]);

  // 列表变化后若尚未选中任何问题，默认选中第一条
  useEffect(() => {
    if (!selected && visible.length > 0) setSelected(visible[0].key);
  }, [visible, selected]);

  const matchesUpdatedIssue = (updated: IssueSummary, previous?: IssueSummary) => {
    if (exactKey) return true;
    if (!localSearch && query.jql === PRESETS[0].jql) {
      return matchesMyUnresolvedIssue(updated, previous);
    }
    if ((!localSearch && query.jql === PRESETS[1].jql) || (mode === "search" && form.state === "unresolved")) {
      return !updated.resolution;
    }
    return mode !== "search" || form.state !== "resolved" || Boolean(updated.resolution);
  };

  const onIssueChanged = (updated: IssueDetail) => {
    setResult((current) => current && updateIssueInResult(current, updated, undefined, view.fields));
  };

  useJiraIssueChange((updated) => {
    if (!isReady("jira")) return;
    if (exactKey && !issues?.some((issue) => issue.key === updated.key)) return;
    setResult((current) => current && updateIssueInResult(current, updated, (previous) => matchesUpdatedIssue(updated, previous), view.fields));
    if (!localSearch) {
      const previous = issues?.find((issue) => issue.key === updated.key);
      void load({
        count: issues?.length ?? 0,
        excludedKey: matchesUpdatedIssue(updated, previous) ? undefined : updated.key,
        changed: updated,
      });
    }
  });

  const issueMenu = useIssueMenu((detail: IssueDetail) => {
    onIssueChanged(detail);
    void markViewed(detail).catch(() => {});
    if (detail.key === selected) setDetailVersion((v) => v + 1);
  });

  if (!isReady("jira")) {
    return (
      <section className="page">
        <NotConfigured label="Jira" onOpenSettings={() => navigate({ page: "settings", anchor: "jira" })} />
      </section>
    );
  }

  const chooseMode = (next: Mode) => {
    setMode(next);
    const preset = PRESETS.find((p) => p.id === next);
    if (preset) setQuery({ jql: preset.jql });
    if (next === "search") {
      const built = searchJql(form);
      if (built) setQuery({ jql: built });
    }
    // 切换到 JQL 时带上当前查询，方便在此基础上修改
    if (next === "jql" && !customJql.trim()) setCustomJql(query.jql);
  };

  const runQuery = (q: { jql: string; label?: string }) => {
    setMode("jql");
    setCustomJql(q.jql);
    setQuery(q);
  };

  const runSearch = (next: SearchForm) => {
    setForm(next);
    const key = issueKeyFromText(next.text);
    if (key) {
      setFilter("");
      if (key === exactKey && issues?.length) setSelected(issues[0].key);
    }
    const built = searchJql(next);
    if (built) setQuery({ jql: built });
  };

  const chooseSource = (next: SearchSource) => {
    setSource(next);
    try {
      localStorage.setItem(SOURCE_KEY, next);
    } catch {
      // 不记忆
    }
  };

  const updateSaved = (list: SavedQuery[]) => {
    setSaved(list);
    storeSavedQueries(list);
  };

  const savedMenu = (): MenuInput[] => [
    filters.length > 0 && { label: "Jira 收藏的过滤器", disabled: true },
    ...filters.map((f) => ({ label: f.name, checked: query.jql === f.jql, onSelect: () => runQuery({ jql: f.jql, label: f.name }) })),
    filters.length > 0 && "separator",
    saved.length > 0 && { label: "本机保存的查询", disabled: true },
    ...saved.map((q) => ({ label: q.name, checked: query.jql === q.jql, onSelect: () => runQuery(q) })),
    saved.length > 0 && "separator",
    { label: "保存当前查询…", icon: <Plus size={14} />, onSelect: () => setSavingQuery(true) },
    saved.length > 0 && { label: "管理保存的查询…", onSelect: () => setManaging(true) },
  ];

  const sortItem = (id: SortId, label: string) => ({ label, checked: view.sort === id, onSelect: () => setView((v) => ({ ...v, sort: id })) });
  const viewMenu = (): MenuInput[] => [
    {
      label: "排序",
      children: [
        ...SORTS.map((s) => sortItem(s.id, s.id === "default" ? (mode === "search" && form.text.trim() ? "按相关度" : "默认") : s.label)),
        // 额外显示的字段也可以用来排序（例如按截止日期从早到晚）
        view.fields.length > 0 && "separator",
        ...view.fields.flatMap((f) => [sortItem(fieldSort(f.id, "asc"), `${f.name} ↑`), sortItem(fieldSort(f.id, "desc"), `${f.name} ↓`)]),
      ],
    },
    { label: "分组", children: GROUPS.map((g) => ({ label: g.label, checked: view.group === g.id, onSelect: () => setView((v) => ({ ...v, group: g.id })) })) },
    "separator",
    { label: view.fields.length > 0 ? `显示字段（${view.fields.length}）…` : "显示字段…", onSelect: () => setChoosingFields(true) },
  ];

  const toggleGroup = (name: string) => setCollapsed((list) => (list.includes(name) ? list.filter((n) => n !== name) : [...list, name]));
  // 自己的未解决问题经办人都是自己，显示报告人更有用
  const personOf = (issue: IssueSummary) => (mode === "mine" ? issue.reporter : issue.assignee);

  return (
    <ResizableSplit paneKey="jira" label="问题列表" list={<>
        <div className="list-toolbar">
          <div className="segmented" role="tablist" aria-label="问题视图">
            {PRESETS.map((p) => (
              <button type="button" role="tab" aria-selected={mode === p.id} key={p.id} className={mode === p.id ? "active" : ""} onClick={() => chooseMode(p.id)}>
                {p.label}
              </button>
            ))}
            <button type="button" role="tab" aria-selected={mode === "search"} className={mode === "search" ? "active" : ""} onClick={() => chooseMode("search")}>
              搜索
            </button>
            <button type="button" role="tab" aria-selected={mode === "jql"} className={mode === "jql" ? "active" : ""} onClick={() => chooseMode("jql")}>
              JQL
            </button>
          </div>
          {mode === "search" && <SearchPanel form={form} onSearch={runSearch} source={source} onSource={chooseSource} index={indexStatus} />}
          {mode === "jql" && (
            <form
              className="jql-form"
              onSubmit={(e) => {
                e.preventDefault();
                if (customJql.trim()) setQuery({ jql: customJql.trim() });
              }}
            >
              <input value={customJql} placeholder="输入 JQL，回车查询" aria-label="JQL 查询语句" onChange={(e) => setCustomJql(e.target.value)} />
            </form>
          )}
          <div className="list-meta">
            <div className="input-icon">
              <Search size={14} />
              <input
                value={filter}
                placeholder={issues && issues.length > 0 ? `筛选 ${issues.length} 条` : "筛选当前列表"}
                aria-label="筛选当前列表"
                title="筛选当前列表，完整问题号按回车查 Jira"
                onChange={(e) => setFilter(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key !== "Enter" || e.nativeEvent.isComposing) return;
                  const key = issueKeyFromText(filter);
                  if (!key) return;
                  e.preventDefault();
                  setMode("search");
                  runSearch({ ...form, text: key });
                }}
              />
            </div>
            <button type="button" className={`btn subtle icon${toolbarMenu.target === "saved" ? " active" : ""}`} title="常用查询" aria-label="常用查询" onClick={(e) => toolbarMenu.open(e, savedMenu(), "saved")}>
              <Bookmark size={15} />
            </button>
            <button type="button" className={`btn subtle icon${view.sort !== "default" || view.group !== "none" || view.fields.length ? " on" : ""}`} title="排序、分组与显示字段" aria-label="排序、分组与显示字段" onClick={(e) => toolbarMenu.open(e, viewMenu(), "view")}>
              <SlidersHorizontal size={15} />
            </button>
            <button type="button" className="btn subtle icon" onClick={() => load()} disabled={loading} title="刷新" aria-label="刷新问题列表">
              <RefreshCw size={15} className={loading ? "spin" : ""} />
            </button>
            <button type="button" className="btn primary icon" onClick={() => setCreating(true)} title="新建问题" aria-label="新建问题">
              <Plus size={16} />
            </button>
          </div>
          {/* 条数在筛选框中显示；常用查询的名称、只加载了一部分、本机搜索时才多一行说明 */}
          {issues && !(mode === "search" && !searchJql(form)) && (query.label || localSearch || total > issues.length) && (
            <div className="muted small">
              {query.label && <strong className="query-label">{query.label} · </strong>}
              {localSearch ? `本机问题库中找到 ${total >= 200 ? "200+" : total} 条` : `共 ${total} 条${total > issues.length ? `，已显示 ${issues.length} 条` : ""}`}
            </div>
          )}
        </div>
        {error && <ErrorBox message={error} onRetry={() => load()} />}
        {createWarning && (
          <div className="notice warn small" role="status">
            <span className="grow">{createWarning}</span>
            <button type="button" className="btn subtle small-btn" onClick={() => setCreateWarning(null)}>
              知道了
            </button>
          </div>
        )}
        {mode === "search" && !searchJql(form) ? (
          <div className="list-empty muted small">
            输入完整问题号直接查 Jira。也可以输入报错信息或功能名称，按项目、解决状态或经办人筛选。
            {source === "local" && hasLocalIndex && " 本机问题库会同时搜索描述和评论。"}
          </div>
        ) : (
          <ul className="issue-list">
            {groups.map((g) => (
              <li key={g.name} className="issue-group">
                {g.name && (
                  <button className="group-header" onClick={() => toggleGroup(g.name)}>
                    {collapsed.includes(g.name) ? <ChevronRight size={13} /> : <ChevronDown size={13} />}
                    <span className="ellipsis">{g.name}</span>
                    <span className="muted">{g.issues.length}</span>
                  </button>
                )}
                {!collapsed.includes(g.name) && (
                  <ul>
                    {g.issues.map((issue) => (
                      <li key={issue.key}>
                        <button
                          className={`issue-item${selected === issue.key ? " selected" : ""}${contextMenu.target === issue.key ? " menu-target" : ""}`}
                          onClick={() => setSelected(issue.key)}
                          onDoubleClick={openDetailWindow({ kind: "jira", key: issue.key })}
                          onContextMenu={(e) => contextMenu.open(e, issueMenu.menuFor(issue, { hideOpen: true }), issue.key)}
                        >
                          {/* 第 1 行：编号、到期、显示字段，右侧状态和更新时间 */}
                          <div className="issue-item-top">
                            {isUnseen(issue) && <span className="unseen-dot" title="上次查看之后有新变化" />}
                            <SysImg service="jira" src={issue.issueType.iconUrl} className="icon16" alt={issue.issueType.name} />
                            <span className="issue-key">{issue.key}</span>
                            {!issue.resolution && reminderOf.get(issue.key) && (
                              <span className={`due-chip ${reminderOf.get(issue.key)!.kind}`}>{reminderLabel(reminderOf.get(issue.key)!.kind, reminderOf.get(issue.key)!.days)}</span>
                            )}
                            {issue.resolution && issue.status.category === "done" && <span className="muted small ellipsis">{issue.resolution}</span>}
                            <ListFields issue={issue} fields={view.fields} />
                            {multiProject && <span className="issue-project" title={issue.project.name}>{issue.project.name}</span>}
                            <StatusPill status={issue.status} />
                            <span className="issue-item-time">
                              <Time value={issue.updated} />
                            </span>
                          </div>
                          {/* 第 2 行：标题只占一行，悬停看全文；头像在行尾 */}
                          <div className="issue-item-title">
                            <span className="issue-summary" title={issue.summary}>
                              {hits ? <Highlight text={issue.summary} query={form.text} /> : issue.summary}
                            </span>
                            {personOf(issue) && (
                              <span className="person" title={mode === "mine" ? `报告人：${issue.reporter}` : `经办人：${issue.assignee}`}>
                                <Avatar name={personOf(issue)!} size={16} />
                                {mode !== "mine" && personOf(issue)}
                              </span>
                            )}
                          </div>
                          {hits?.get(issue.key)?.snippet && (
                            <div className="hit-snippet small">
                              <span className="muted">{hits.get(issue.key)!.snippet!.source === "comment" ? `${hits.get(issue.key)!.snippet!.author}：` : "描述："}</span>
                              <Highlight text={hits.get(issue.key)!.snippet!.text} query={form.text} />
                            </div>
                          )}
                        </button>
                      </li>
                    ))}
                  </ul>
                )}
              </li>
            ))}
            {!issues && !error && (
              <li className="list-skeleton-pad">
                <Skeleton lines={8} height={16} />
              </li>
            )}
            {issues && visible.length === 0 && !error && (
              <li className="muted list-empty">
                {exactKey && issues.length === 0 ? `无法找到 ${exactKey}，请核对问题号和 Jira 访问权限` : "没有匹配的问题"}
              </li>
            )}
            {issues && total > issues.length && filter.trim() && (
              <li className="muted small list-empty">
                仅筛选已加载的 {issues.length}/{total} 条{" "}
                <button type="button" className="link small" disabled={loading || loadingMore} onClick={loadMore}>
                  {loadingMore ? "加载中…" : "加载更多"}
                </button>
              </li>
            )}
            {issues && total > issues.length && !filter && (
              <li className="load-more">
                <button type="button" className="btn" disabled={loading || loadingMore} onClick={loadMore}>
                  {loadingMore ? "加载中…" : `加载更多（还有 ${total - issues.length} 条）`}
                </button>
              </li>
            )}
          </ul>
        )}
      </>}>
      <section className="detail-pane">
        {selected ? (
          <IssueView key={`${selected}:${detailVersion}`} issueKey={selected} preview={issues?.find((item) => item.key === selected)} onChanged={onIssueChanged} />
        ) : (
          <div className="empty-center">
            <CircleDot size={28} className="muted" />
            <div className="muted">选择左侧的问题查看详情</div>
          </div>
        )}
      </section>
      {contextMenu.menu}
      {toolbarMenu.menu}
      {issueMenu.dialogs}
      {creating && (
        <CreateIssueDialog
          onClose={() => setCreating(false)}
          onCreated={(key, warning) => {
            setCreating(false);
            setCreateWarning(warning ? `已创建 ${key}，但${warning}` : null);
            setSelected(key);
            void load();
          }}
        />
      )}
      {savingQuery && (
        <SaveQueryDialog
          jql={query.jql}
          initialName={query.label ?? ""}
          onClose={() => setSavingQuery(false)}
          onSave={(name) => {
            updateSaved([...saved.filter((q) => q.name !== name), { name, jql: query.jql }]);
            setQuery({ ...query, label: name });
            setSavingQuery(false);
            toast(`已保存“${name}”`);
          }}
        />
      )}
      {managing && <ManageQueriesDialog saved={saved} onChange={updateSaved} onClose={() => setManaging(false)} />}
      {choosingFields && (
        <FieldChooser
          selected={view.fields}
          onClose={() => setChoosingFields(false)}
          onChange={(fields) =>
            // 去掉的字段如果正用于排序，改回默认排序
            setView((v) => ({ ...v, fields, sort: v.sort.startsWith("field:") && !fields.some((f) => v.sort.startsWith(`field:${f.id}:`)) ? "default" : v.sort }))
          }
        />
      )}
    </ResizableSplit>
  );
}

/** 关键词搜索：关键词、项目、解决状态、是否我经办过；可选本机问题库或 Jira。 */
function SearchPanel(props: { form: SearchForm; onSearch: (form: SearchForm) => void; source: SearchSource; onSource: (s: SearchSource) => void; index: IndexStatus | null }) {
  const { form, onSearch, index } = props;
  const [draft, setDraft] = useState(form);
  useEffect(() => setDraft(form), [form]);
  const [jiraProjects, setJiraProjects] = useState<CreateProject[]>([]);
  useEffect(() => {
    api.jiraCachedCreateProjects().then((cached) => cached && setJiraProjects(cached), () => {});
    api.jiraCreateProjects().then(setJiraProjects, () => {});
  }, []);
  const local = props.source === "local" && Boolean(index?.enabled && index.count > 0);
  const exact = Boolean(issueKeyFromText(draft.text));
  // 本机问题库只能按已同步的项目筛选
  const projects = local ? (index?.projects ?? []) : jiraProjects;
  // 下拉选项修改后立即搜索；关键词在本机搜索时即时搜索，Jira 搜索时回车搜索
  const change = (patch: Partial<SearchForm>) => {
    const next = { ...draft, ...patch };
    setDraft(next);
    if (!("text" in patch) || local) onSearch(next);
  };
  return (
    <form
      className="search-panel"
      onSubmit={(e) => {
        e.preventDefault();
        onSearch(draft);
      }}
    >
      <div className="input-icon">
        <Search size={14} />
        <input autoFocus value={draft.text} placeholder="关键词或问题号，回车搜索" onChange={(e) => change({ text: e.target.value })} />
      </div>
      <div className="search-options">
        <select disabled={exact} value={draft.project} onChange={(e) => change({ project: e.target.value })} title="项目">
          <option value="">全部项目</option>
          {projects.map((p) => (
            <option key={p.key} value={p.key}>
              {p.name}
            </option>
          ))}
        </select>
        <select disabled={exact} value={draft.state} onChange={(e) => change({ state: e.target.value as SearchForm["state"] })} title="解决状态">
          <option value="all">全部状态</option>
          <option value="unresolved">未解决</option>
          <option value="resolved">已解决</option>
        </select>
        <select disabled={exact} value={draft.who} onChange={(e) => change({ who: e.target.value as SearchForm["who"] })} title="经办人">
          <option value="anyone">所有人</option>
          <option value="me">{local ? "我参与过的" : "我经办过的"}</option>
        </select>
        <select disabled={exact} value={exact ? "jira" : props.source} onChange={(e) => props.onSource(e.target.value as SearchSource)} title={index?.count ? `本机问题库有 ${index.count} 个问题` : "搜索范围"}>
          <option value="local" disabled={!index?.enabled}>
            本机
          </option>
          <option value="jira">Jira</option>
        </select>
      </div>
      {exact && <p className="muted small">按问题号直接查询 Jira</p>}
      {!exact && props.source === "local" && index?.enabled && !index.count && (
        <p className="muted small">{index.running ? `本机问题库正在建立${index.progress ? `（${index.progress.scope} ${index.progress.done}/${index.progress.total}）` : ""}，暂时使用 Jira 搜索。` : "本机问题库还没有数据，暂时使用 Jira 搜索。"}</p>
      )}
    </form>
  );
}

/** 选择列表中额外显示的字段（最多 5 个）。 */
function FieldChooser({ selected, onChange, onClose }: { selected: FieldInfo[]; onChange: (fields: FieldInfo[]) => void; onClose: () => void }) {
  const [all, setAll] = useState<FieldInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [filter, setFilter] = useState("");
  const loadFields = useCallback(() => {
    setError(null);
    // 先显示缓存，再取最新的字段列表（Jira 中可能新增了字段）
    api
      .jiraFields()
      .then(setAll, () => {})
      .then(() => api.jiraFields(true))
      .then(setAll, (e) => setError(errorMessage(e)));
  }, []);
  useEffect(() => {
    loadFields();
  }, [loadFields]);
  // 列表本身已显示的字段不再提供
  const shown = new Set(["summary", "status", "issuetype", "project", "updated", "assignee", "reporter", "resolution", "issuekey", "thumbnail"]);
  const q = filter.trim().toLowerCase().replace("预期完成", "期望完成");
  const available = all?.some((f) => f.id === DUE_DATE_FIELD.id) ? all : [DUE_DATE_FIELD, ...(all ?? [])];
  const candidates = available.filter((f) => !shown.has(f.id) && !selected.some((s) => s.id === f.id) && (!q || f.name.toLowerCase().replace("预期完成", "期望完成").includes(q) || f.id.includes(q)));
  const full = selected.length >= MAX_FIELDS;
  return (
    <Modal
      title="列表显示的字段"
      onClose={onClose}
      footer={
        <button className="btn primary" onClick={onClose}>
          完成
        </button>
      }
    >
      <p className="muted small">选中的字段显示在每条问题的概要下方，也可以在“排序”中按这些字段排序。最多 {MAX_FIELDS} 个。</p>
      {selected.length > 0 && (
        <div className="chosen-fields">
          {selected.map((f) => (
            <span key={f.id} className="chip">
              {f.name}
              <button type="button" onClick={() => onChange(selected.filter((x) => x.id !== f.id))} aria-label={`移除 ${f.name}`}>
                <X size={11} />
              </button>
            </span>
          ))}
        </div>
      )}
      <div className="input-icon">
        <Search size={14} />
        <input value={filter} placeholder="搜索字段名称" onChange={(e) => setFilter(e.target.value)} />
      </div>
      {error && <ErrorBox message={error} onRetry={loadFields} />}
      {!all && !error && <Skeleton lines={5} />}
      <ul className="field-candidates">
        {candidates.slice(0, 200).map((f) => (
          <li key={f.id}>
            <button disabled={full} onClick={() => onChange([...selected, f])} title={full ? `最多选择 ${MAX_FIELDS} 个字段` : f.id}>
              <span>{f.name}</span>
              <span className="muted small">{f.custom ? "自定义" : "系统"} · {KIND_NAMES[f.kind] ?? f.kind}</span>
            </button>
          </li>
        ))}
      </ul>
    </Modal>
  );
}

const KIND_NAMES: Record<string, string> = { date: "日期", datetime: "时间", array: "多选", user: "用户", string: "文本", number: "数字", option: "单选", priority: "优先级", version: "版本" };

function SaveQueryDialog({ jql, initialName, onClose, onSave }: { jql: string; initialName: string; onClose: () => void; onSave: (name: string) => void }) {
  const [name, setName] = useState(initialName);
  return (
    <Modal
      title="保存当前查询"
      dirty={name.trim() !== initialName.trim()}
      onClose={onClose}
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>
            取消
          </button>
          <button type="button" className="btn primary" disabled={!name.trim()} onClick={() => onSave(name.trim())}>
            保存
          </button>
        </>
      }
    >
      <label className="form-field">
        <span>名称</span>
        <input value={name} onChange={(e) => setName(e.target.value)} onKeyDown={(e) => e.key === "Enter" && !e.nativeEvent.isComposing && name.trim() && onSave(name.trim())} />
      </label>
      <div className="form-field">
        <span>JQL</span>
        <code className="jql-preview">{jql}</code>
      </div>
      <p className="muted small">保存在本机，点击工具栏的书签按钮即可使用。</p>
    </Modal>
  );
}

function ManageQueriesDialog({ saved, onChange, onClose }: { saved: SavedQuery[]; onChange: (list: SavedQuery[]) => void; onClose: () => void }) {
  return (
    <Modal
      title="保存的查询"
      onClose={onClose}
      footer={
        <button className="btn primary" onClick={onClose}>
          完成
        </button>
      }
    >
      {saved.length === 0 && <p className="muted">没有保存的查询</p>}
      <ul className="saved-queries">
        {saved.map((q, i) => (
          <li key={q.name}>
            <div className="grow">
              <div>{q.name}</div>
              <code className="jql-preview">{q.jql}</code>
            </div>
            <button className="btn subtle small-btn" disabled={i === 0} onClick={() => onChange([...saved.slice(0, i - 1), q, saved[i - 1], ...saved.slice(i + 1)])}>
              上移
            </button>
            <button className="btn subtle small-btn danger-text" onClick={() => onChange(saved.filter((x) => x !== q))}>
              删除
            </button>
          </li>
        ))}
      </ul>
    </Modal>
  );
}

