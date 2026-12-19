import { useToday } from "../lib/clock";
import { PageHeader } from "../components/PageHeader";
import { Time } from "../components/Time";
import { Fragment, useCallback, useEffect, useMemo, useState } from "react";
import { ArrowRight, CheckCircle2, CheckSquare, Clock3, ExternalLink, NotepadText, Plug, Plus, Sparkles } from "lucide-react";
import { api, errorMessage, TASKS_EVENT, type Artifact, type Project, type Task, type WeeklyView, type WikiRecent } from "../api";
import { ErrorBox, Skeleton, StatusPill, SysImg } from "../components/common";
import { matchesMyUnresolvedIssue, removeIssueFromResult, updateIssueInResult, useJiraIssueChange } from "../lib/jiraChanges";
import { openLink } from "../lib/links";
import { reminderLabel, useReminders } from "../lib/reminders";
import { useNav } from "../state/nav";
import { useSettings } from "../state/settings";
import { useContextMenu } from "../components/ContextMenu";
import { detailWindowMenuItem, useDetailRowOpen } from "../components/DetailWindowActions";
import { useMenus } from "../components/MenuHost";
import { useIssueMenu } from "./jira/issueMenu";
import { MY_UNRESOLVED_JQL } from "./jira/jql";
import { AttentionCalm, AttentionCard } from "./workspace/AttentionCard";
import { QuickTodo } from "./workspace/QuickTodo";
import { TodayTodos } from "./workspace/TodayTodos";
import { useWorkspaceRefresh, workspaceChanged } from "../lib/workspace";
import { clock, eventTarget, reportText, ReportDialog, timeline, WORK_ICONS } from "./workspace/WorkLog";
import { DelegateTaskGate, TaskStatusPillGate } from "../components/DelegateTaskGate";

type Loadable<T> = { status: "loading" } | { status: "ok"; data: T } | { status: "error"; message: string } | { status: "off" };

const ARTIFACT_KIND_LABELS: Record<Artifact["kind"], string> = {
  patch: "补丁",
  merge_request: "MR",
  document: "文档",
  test_report: "测试报告",
  summary: "摘要",
};

function useLoad<T>(enabled: boolean, load: () => Promise<T>, cached?: () => Promise<T | null>, revision?: object) {
  const [state, setState] = useState<Loadable<T>>(enabled ? { status: "loading" } : { status: "off" });
  const [retryRev, setRetryRev] = useState(0);
  const reload = useCallback(() => setRetryRev((n) => n + 1), []);
  useEffect(() => {
    if (!enabled) {
      setState({ status: "off" });
      return;
    }
    let cancelled = false;
    setState((s) => (s.status === "error" ? { status: "loading" } : s));
    cached?.().then((data) => !cancelled && data && setState((s) => (s.status === "ok" ? s : { status: "ok", data })), () => {});
    load().then(
      (data) => !cancelled && setState({ status: "ok", data }),
      (e) => !cancelled && setState((s) => (s.status === "ok" ? s : { status: "error", message: errorMessage(e) })),
    );
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [enabled, revision, retryRev]);
  return [state, setState, reload] as const;
}

export function HomePage() {
  const { isReady, settings, baseUrl, intelligenceEnabled } = useSettings();
  const { navigate } = useNav();
  const bindOpen = useDetailRowOpen();
  const menus = useMenus();
  const contextMenu = useContextMenu();
  const [issueChange, setIssueChange] = useState<{ excludedKey?: string }>();
  const [creatingTask, setCreatingTask] = useState(false);
  const [creatingTodo, setCreatingTodo] = useState(false);
  const [creatingNote, setCreatingNote] = useState(false);
  const [starterError, setStarterError] = useState<string | null>(null);
  const [taskList, setTasks] = useState<Task[] | null>(null);
  const [taskError, setTaskError] = useState<string | null>(null);
  const [artifactList, setArtifacts] = useState<Artifact[] | null>(null);
  const [artifactError, setArtifactError] = useState<string | null>(null);
  const tasks = taskList ?? [];
  const artifacts = artifactList ?? [];
  // 子模块（今天的待办、工作记录）没有内容时不占位置，汇总成底部一行提示
  const [empty, setEmpty] = useState<{ todos?: boolean; worklog?: boolean }>({});
  const onTodosEmpty = useCallback((value: boolean) => setEmpty((e) => (e.todos === value ? e : { ...e, todos: value })), []);
  const onWorklogEmpty = useCallback((value: boolean) => setEmpty((e) => (e.worklog === value ? e : { ...e, worklog: value })), []);
  const issueMenu = useIssueMenu();
  const reminders = useReminders();
  const reminderOf = new Map((reminders?.items ?? []).map((r, i) => [r.key, { ...r, rank: i }]));
  const dueCount = (reminders?.items ?? []).filter((r) => r.kind !== "stale").length;

  const jiraReady = isReady("jira");
  const wikiReady = isReady("confluence");
  const gitlabReady = isReady("gitlab");
  const anyEnterpriseReady = jiraReady || wikiReady || gitlabReady;

  const [issueResult, setIssues, reloadIssues] = useLoad(
    jiraReady,
    () => api.jiraSearch(MY_UNRESOLVED_JQL),
    issueChange ? undefined : () => api.jiraCachedSearch(MY_UNRESOLVED_JQL),
    issueChange,
  );
  const issues = issueResult.status === "ok"
    ? { ...issueResult, data: removeIssueFromResult(issueResult.data, issueChange?.excludedKey) }
    : issueResult;
  const [weekly, , reloadWeekly] = useLoad(wikiReady && Boolean(settings?.weeklyPageId), () => api.weeklyLoad());
  const [projects, , reloadProjects] = useLoad(gitlabReady, () => api.glProjects(), () => api.glCachedProjects());
  const [wikiRecent, , reloadWikiRecent] = useLoad(wikiReady, () => api.wikiRecent(8));

  useJiraIssueChange((updated) => {
    if (!jiraReady) return;
    const previous = issues.status === "ok" ? issues.data.issues.find((issue) => issue.key === updated.key) : undefined;
    setIssues((state) => {
      if (state.status !== "ok") return state;
      return { status: "ok", data: updateIssueInResult(state.data, updated, (issue) => matchesMyUnresolvedIssue(updated, issue)) };
    });
    setIssueChange({ excludedKey: matchesMyUnresolvedIssue(updated, previous) ? undefined : updated.key });
  });

  const loadIntelligence = useCallback(() => {
    if (!intelligenceEnabled) {
      setTasks(null);
      setArtifacts(null);
      setTaskError(null);
      setArtifactError(null);
      return;
    }
    api.taskList().then(
      (list) => {
        setTasks(list);
        setTaskError(null);
      },
      (e) => setTaskError(errorMessage(e)),
    );
    api.artifactList().then(
      (list) => {
        setArtifacts(list);
        setArtifactError(null);
      },
      (e) => setArtifactError(errorMessage(e)),
    );
  }, [intelligenceEnabled]);

  useEffect(() => {
    loadIntelligence();
    if (!intelligenceEnabled) return;
    return api.subscribe(TASKS_EVENT, loadIntelligence);
  }, [loadIntelligence, intelligenceEnabled]);

  const createStarterNote = async () => {
    if (creatingNote) return;
    setCreatingNote(true);
    setStarterError(null);
    try {
      const doc = await api.wsSaveDoc({ kind: "note", title: "", content: "" });
      workspaceChanged();
      navigate({ page: "notes", docId: doc.id });
    } catch (e) {
      setStarterError(errorMessage(e));
    } finally {
      setCreatingNote(false);
    }
  };

  // 顶栏中的日期跨天更新
  useToday();
  const now = new Date();
  const showLocalStarter = !anyEnterpriseReady && empty.todos && empty.worklog;
  const emptyHints: { label: string; onClick?: () => void }[] = [
    ...(empty.todos && !showLocalStarter ? [{ label: "今天没有到期的待办", onClick: () => navigate({ page: "todos" }) }] : []),
    ...(empty.worklog && !showLocalStarter ? [{ label: "今天还没有工作记录" }] : []),
    ...(intelligenceEnabled && taskList?.length === 0 ? [{ label: "没有自主任务", onClick: () => setCreatingTask(true) }] : []),
    ...(intelligenceEnabled && artifactList?.length === 0 ? [{ label: "暂无交付物", onClick: () => navigate({ page: "artifacts" }) }] : []),
  ];

  return (
    <section className="page home-page">
      <PageHeader
        title="今天"
        meta={
          <>
            <span>
              {now.getMonth() + 1} 月 {now.getDate()} 日 · 星期{"日一二三四五六"[now.getDay()]}
            </span>
            <AttentionCalm />
          </>
        }
        actions={
          intelligenceEnabled && (
            <button className="btn primary" onClick={() => setCreatingTask(true)}>
              <Sparkles size={14} /> 交给 Seevon 执行
            </button>
          )
        }
      />

      <div className="home-grid">
        <AttentionCard />

        {jiraReady && (
          <div className="card home-card wide-card">
            <div className="card-title">
              <h2>
                我的未解决问题 {issues.status === "ok" && <span className="count">{issues.data.total}</span>}
                {dueCount > 0 && <span className="due-chip soon">{dueCount} 个快到期或已逾期</span>}
              </h2>
              <button className="btn subtle" onClick={() => navigate({ page: "jira" })}>
                全部 <ArrowRight size={14} />
              </button>
            </div>
            <CardBody state={issues} offLabel="Jira" onRetry={reloadIssues} onSettings={() => navigate({ page: "settings", anchor: "jira" })}>
              {(data) =>
                data.issues.length === 0 ? (
                  <p className="muted">没有未解决的问题</p>
                ) : (
                  <ul className="home-list">
                    {[...data.issues]
                      .sort((a, b) => (reminderOf.get(a.key)?.rank ?? 1e9) - (reminderOf.get(b.key)?.rank ?? 1e9))
                      .slice(0, 8)
                      .map((i) => (
                        <li key={i.key}>
                          <button
                            className={`home-row${contextMenu.target === i.key ? " menu-target" : ""}`}
                            {...bindOpen({ kind: "jira", key: i.key }, () => navigate({ page: "jira", issueKey: i.key }))}
                            onContextMenu={(e) => contextMenu.open(e, issueMenu.menuFor(i), i.key)}
                          >
                            <SysImg service="jira" src={i.issueType.iconUrl} className="icon16" />
                            <span className="issue-key">{i.key}</span>
                            <span className="ellipsis grow">{i.summary}</span>
                            {reminderOf.get(i.key) && (
                              <span className={`due-chip ${reminderOf.get(i.key)!.kind}`}>
                                {reminderLabel(reminderOf.get(i.key)!.kind, reminderOf.get(i.key)!.days)}
                              </span>
                            )}
                            <StatusPill status={i.status} />
                            <span className="muted small nowrap"><Time value={i.updated} /></span>
                          </button>
                        </li>
                      ))}
                  </ul>
                )
              }
            </CardBody>
          </div>
        )}

        <WorkLogCard onEmptyChange={onWorklogEmpty} />
        <TodayTodos onEmptyChange={onTodosEmpty} />

        {intelligenceEnabled && (
          <>
            {(tasks.length > 0 || taskError) && (
            <div className="card home-card">
              <div className="card-title">
                <h2>
                  自主任务 {tasks.length > 0 && <span className="count">{tasks.length}</span>}
                </h2>
                <span className="row-actions">
                  <button type="button" className="btn subtle" onClick={() => setCreatingTask(true)}>
                    <Plus size={14} /> 新建
                  </button>
                  <button type="button" className="btn subtle" onClick={() => navigate({ page: "tasks" })}>
                    全部 <ArrowRight size={14} />
                  </button>
                </span>
              </div>
              {taskError ? (
                <ErrorBox message={taskError} onRetry={loadIntelligence} compact />
              ) : (
                <ul className="home-list">
                  {tasks.slice(0, 6).map((t) => (
                    <li key={t.id}>
                      <button type="button" className="home-row" onClick={() => navigate({ page: "tasks", taskId: t.id })}>
                        <Sparkles size={13} className="muted" />
                        <span className="ellipsis grow">{t.title}</span>
                        <TaskStatusPillGate status={t.status} small />
                        <span className="muted small nowrap"><Time value={t.updatedAt} /></span>
                      </button>
                    </li>
                  ))}
                </ul>
              )}
            </div>
            )}

            {(artifacts.length > 0 || artifactError) && (
            <div className="card home-card">
              <div className="card-title">
                <h2>
                  最近交付 {artifacts.length > 0 && <span className="count">{artifacts.length}</span>}
                </h2>
                <button type="button" className="btn subtle" onClick={() => navigate({ page: "artifacts" })}>
                  全部 <ArrowRight size={14} />
                </button>
              </div>
              {artifactError ? (
                <ErrorBox message={artifactError} onRetry={loadIntelligence} compact />
              ) : (
                <ul className="home-list">
                  {artifacts.slice(0, 6).map((a) => (
                    <li key={a.id}>
                      <div className="home-row">
                        {a.verified ? <CheckCircle2 size={13} className="ok-text" /> : <Clock3 size={13} className="muted" />}
                        <button type="button" className="link-plain ellipsis grow" onClick={() => navigate({ page: "tasks", taskId: a.taskId })}>
                          {a.title}
                        </button>
                        <span className="pill small">{ARTIFACT_KIND_LABELS?.[a.kind] ?? a.kind}</span>
                        <span className="muted small nowrap"><Time value={a.createdAt} /></span>
                        {a.externalUrl && (
                          <button
                            type="button"
                            className="btn subtle icon"
                            title="打开关联链接"
                            aria-label="打开关联链接"
                            onClick={() => void openLink(a.externalUrl!, baseUrl, navigate)}
                          >
                            <ExternalLink size={13} />
                          </button>
                        )}
                      </div>
                    </li>
                  ))}
                </ul>
              )}
            </div>
            )}
          </>
        )}

        {wikiReady && Boolean(settings?.weeklyPageId) && (
          <div className="card home-card">
            <div className="card-title">
              <h2>本周周报</h2>
              <button type="button" className="btn subtle" onClick={() => navigate({ page: "wiki", wikiTab: "weekly" })}>
                去填写 <ArrowRight size={14} />
              </button>
            </div>
            <CardBody state={weekly} offLabel="Confluence 周报页面" onRetry={reloadWeekly} onSettings={() => navigate({ page: "settings", anchor: "weekly" })}>
              {(data: WeeklyView) => <WeeklyStatus view={data} />}
            </CardBody>
          </div>
        )}

        {wikiReady && (
          <div className="card home-card quiet-card">
            <div className="card-title">
              <h2>最近查看的 Confluence</h2>
              <button type="button" className="btn subtle" onClick={() => navigate({ page: "wiki" })}>
                全部 <ArrowRight size={14} />
              </button>
            </div>
            <CardBody state={wikiRecent} offLabel="Confluence" onRetry={reloadWikiRecent} onSettings={() => navigate({ page: "settings", anchor: "confluence" })}>
              {(data: WikiRecent[]) =>
                data.length === 0 ? (
                  <p className="muted">还没有查看过页面</p>
                ) : (
                  <ul className="home-list">
                    {data.slice(0, 6).map((p) => (
                      <li key={p.id}>
                        <button className="home-row" {...bindOpen({ kind: "wiki", id: p.id }, () => navigate({ page: "wiki", wikiPage: p.id }))} onContextMenu={(e) => menus.open(e, menus.wikiPage(p), p.id)}>
                          <span className="ellipsis grow">
                            {p.title} <span className="muted small">{p.space}</span>
                          </span>
                          <span className="muted small nowrap"><Time value={p.at} /></span>
                        </button>
                      </li>
                    ))}
                  </ul>
                )
              }
            </CardBody>
          </div>
        )}

        {gitlabReady && (
          <div className="card home-card quiet-card">
            <div className="card-title">
              <h2>最近活跃的项目</h2>
              <button className="btn subtle" onClick={() => navigate({ page: "gitlab" })}>
                全部 <ArrowRight size={14} />
              </button>
            </div>
            <CardBody state={projects} offLabel="GitLab" onRetry={reloadProjects} onSettings={() => navigate({ page: "settings", anchor: "gitlab" })}>
              {(data) => (
                <ul className="home-list">
                  {data.slice(0, 6).map((p: Project) => (
                    <li key={p.id}>
                      <button className="home-row" {...bindOpen({ kind: "gitlab-project", projectId: p.id }, () => navigate({ page: "gitlab", projectId: p.id }))} onContextMenu={(e) => menus.open(e, [detailWindowMenuItem({ kind: "gitlab-project", projectId: p.id })], String(p.id))}>
                        <span className="ellipsis grow">
                          <strong>{p.name}</strong> <span className="muted small">{p.pathWithNamespace}</span>
                        </span>
                        <span className="muted small nowrap"><Time value={p.lastActivityAt} /></span>
                      </button>
                    </li>
                  ))}
                </ul>
              )}
            </CardBody>
          </div>
        )}

        {showLocalStarter && (
          <div className="home-starter wide-card">
            <div className="home-starter-head">
              <div>
                <h2>开始今天的工作</h2>
                <p className="muted small">今天还没有待办或记录，可以直接记下今天的事项或开始写笔记，全部保存在本机工作空间。</p>
              </div>
              <div className="home-starter-actions">
                <button type="button" className="btn primary" onClick={() => setCreatingTodo(true)}>
                  <CheckSquare size={14} /> 新建待办
                </button>
                <button type="button" className="btn" disabled={creatingNote} onClick={() => void createStarterNote()}>
                  <NotepadText size={14} /> {creatingNote ? "创建中…" : "新建笔记"}
                </button>
              </div>
            </div>
            {starterError && <ErrorBox message={starterError} compact />}
          </div>
        )}

        {emptyHints.length > 0 && (
          <p className="home-empty-line wide-card">
            {emptyHints.map((hint, i) => (
              <Fragment key={hint.label}>
                {i > 0 && <span className="faint"> · </span>}
                {hint.onClick ? (
                  <button type="button" className="link-plain muted" onClick={hint.onClick}>
                    {hint.label}
                  </button>
                ) : (
                  <span>{hint.label}</span>
                )}
              </Fragment>
            ))}
          </p>
        )}

        {!anyEnterpriseReady && (
          <div className="card home-card wide-card connect-card">
            <Plug size={16} className="muted" />
            <span className="muted small grow">
              {intelligenceEnabled
                ? "个人工作空间与自主任务可独立运行；如需接入 Jira、Confluence 或 GitLab 作为可选上下文与交付目标，可随时在设置中连接。"
                : "个人工作空间可独立运行；如需接入 Jira、Confluence 或 GitLab，可随时在设置中连接。"}
            </span>
            <button type="button" className="btn" onClick={() => navigate({ page: "settings", anchor: "jira" })}>
              连接企业系统
            </button>
          </div>
        )}
      </div>

      {creatingTodo && <QuickTodo onClose={() => setCreatingTodo(false)} />}
      {intelligenceEnabled && creatingTask && <DelegateTaskGate onClose={() => setCreatingTask(false)} />}
      {contextMenu.menu}
      {issueMenu.dialogs}
    </section>
  );
}

function WorkLogCard({ onEmptyChange }: { onEmptyChange: (empty: boolean) => void }) {
  const { navigate } = useNav();
  const day = useToday();
  const [wsRev, setWsRev] = useState({});
  useWorkspaceRefresh(() => setWsRev({}));
  // 跨天后改为加载新一天的日志
  const revision = useMemo(() => ({ wsRev, day }), [wsRev, day]);
  const [log, , reloadLog] = useLoad(true, () => api.wsWorklog(day), undefined, revision);
  const [report, setReport] = useState<string | null>(null);
  const empty = log.status === "ok" && log.data.events.length === 0;
  useEffect(() => onEmptyChange(empty), [empty, onEmptyChange]);
  if (empty && report === null) return null;
  return (
    <div className="card home-card">
      <div className="card-title">
        <h2>
          今天的工作记录 {log.status === "ok" && log.data.events.length > 0 && <span className="count">{log.data.events.length}</span>}
        </h2>
        <span className="row-actions">
          <button type="button" className="btn subtle" disabled={log.status !== "ok"} onClick={() => log.status === "ok" && setReport(reportText(log.data))}>
            生成日报
          </button>
        </span>
      </div>
      {log.status === "loading" && <Skeleton lines={3} />}
      {log.status === "error" && <ErrorBox message={log.message} onRetry={reloadLog} compact />}
      {log.status === "ok" &&
        (log.data.events.length === 0 ? (
          <p className="muted small">今天还没有记录。完成的待办，以及已连接系统的 Jira 流转、代码推送与 Confluence 编辑会自动汇总在这里。</p>
        ) : (
          <ul className="home-list">
            {timeline(log.data.events)
              .slice(-6)
              .reverse()
              .map(({ at, first, text }, i) => {
                const Icon = WORK_ICONS[first.system];
                const target = eventTarget(first);
                return (
                  <li key={`${at}-${i}`}>
                    <button className="home-row" onClick={() => target && navigate(target)} disabled={!target}>
                      <span className="muted small nowrap">{clock(at)}</span>
                      <Icon size={13} className={`muted worklog-icon system-${first.system}`} />
                      <span className="ellipsis grow">{text}</span>
                    </button>
                  </li>
                );
              })}
          </ul>
        ))}
      {report !== null && <ReportDialog day={day} text={report} onClose={() => setReport(null)} />}
    </div>
  );
}

function WeeklyStatus({ view }: { view: WeeklyView }) {
  const entry = view.entry;
  if (!view.currentWeekExists) return <p className="notice warn">本周（{view.currentWeekTitle}）的小节还没有创建。</p>;
  if (!entry?.rowFound) return <p className="notice warn">本周小节中没有找到「{view.personName}」的行。</p>;
  const filled = entry.content.length > 0;
  return (
    <div className="weekly-status">
      <span className={`big-state ${filled ? "ok" : "todo"}`}>{filled ? <CheckCircle2 size={22} /> : <Clock3 size={22} />}</span>
      <div>
        <div className="stat-title">{filled ? "已填写" : "未填写"}</div>
        <div className="muted small">
          {entry.sectionTitle} · {filled ? `${entry.content.filter((i) => i.level === 0).length} 个分组，${entry.content.length} 条` : "可以从 Jira 和 GitLab 生成草稿"}
        </div>
      </div>
    </div>
  );
}

function CardBody<T>({ state, offLabel, onRetry, onSettings, children }: { state: Loadable<T>; offLabel: string; onRetry?: () => void; onSettings: () => void; children: (data: T) => React.ReactNode }) {
  switch (state.status) {
    case "loading":
      return <Skeleton lines={3} />;
    case "error":
      return <ErrorBox message={state.message} onRetry={onRetry} compact />;
    case "off":
      return (
        <p className="muted">
          尚未配置 {offLabel}。
          <button type="button" className="link" onClick={onSettings}>
            去设置
          </button>
        </p>
      );
    case "ok":
      return <>{children(state.data)}</>;
  }
}
