import { Time } from "../../components/Time";
import { useCallback, useContext, useEffect, useMemo, useState } from "react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { api, errorMessage, type Branch, type Commit, type CommitDetail, type Comparison, type Pipeline, type PipelineJob, type Project } from "../../api";
import { ArrowLeft, CheckCircle2, ChevronDown, ChevronRight, CircleAlert, CircleDot, Code2, ExternalLink, GitBranch, GitCommitHorizontal, GitCompare, GitPullRequest, GitPullRequestCreate, LoaderCircle, RefreshCw, Search, Workflow } from "lucide-react";
import { Avatar, ErrorBox, Skeleton } from "../../components/common";
import { useMenus } from "../../components/MenuHost";
import { DetailWindowContext, useDetailRowOpen, useDetailWindowTitle, useOwnDetailWindow } from "../../components/DetailWindowActions";
import { useNav } from "../../state/nav";
import { CodeBrowser, type CodeLocation } from "./CodeView";
import { branchMenu, commitMenu } from "./gitlabMenu";
import { DiffList } from "./DiffView";
import { formatJobDuration, JOB_FAILURE_LABELS, JOB_STATUS_LABELS, PIPELINE_LABELS } from "./labels";
import { MergeRequestView } from "./MergeRequestView";
import { MR_STATES, MrListBody, useMrList } from "./MrList";
import { NewMergeRequestDialog } from "./NewMergeRequestDialog";
import { RelatedIssues } from "./RelatedIssues";
import { toast } from "../../components/Toast";
import type { MrState } from "../../api";

type Tab = "code" | "mrs" | "commits" | "pipelines" | "branches" | "compare";

/**
 * `initialRef`：打开时显示的分支（可以是 tree/ 或 blob/ 之后的完整路径，取其中最长的已有分支名）；
 * `initialPath`：代码路径（可选）；
 * `initialKind`：深链类型（`blob` | `tree` | `commits`）；
 * `initialCommit`：打开时显示的提交。
 */
export function ProjectView({
  projectId,
  initialMr,
  initialRef,
  initialPath,
  initialKind,
  gitPath,
  gitKind,
  initialCommit,
}: {
  projectId: number;
  initialMr?: number;
  initialRef?: string;
  initialPath?: string;
  initialKind?: "blob" | "tree" | "commits";
  gitPath?: string;
  gitKind?: "blob" | "tree" | "commits";
  initialCommit?: string;
}) {
  const detailCtx = useContext(DetailWindowContext);
  const { current: navCurrent } = useNav();
  const effectivePath =
    initialPath ??
    gitPath ??
    (detailCtx?.kind === "gitlab-project" && detailCtx.projectId === projectId
      ? detailCtx.gitPath
      : navCurrent.page === "gitlab" && navCurrent.projectId === projectId
        ? navCurrent.gitPath
        : undefined);
  const effectiveKind =
    initialKind ??
    gitKind ??
    (detailCtx?.kind === "gitlab-project" && detailCtx.projectId === projectId
      ? detailCtx.gitKind
      : navCurrent.page === "gitlab" && navCurrent.projectId === projectId
        ? navCurrent.gitKind
        : undefined);

  const [project, setProject] = useState<Project | null>(null);
  const windowTarget = { kind: "gitlab-project", projectId } as const;
  useDetailWindowTitle(windowTarget, project ? `${project.pathWithNamespace} · GitLab` : undefined);
  const [branches, setBranches] = useState<Branch[]>([]);
  const [gitRef, setGitRef] = useState<string>("");
  const [tab, setTab] = useState<Tab>(() => {
    if (initialMr) return "mrs";
    if (initialCommit || effectiveKind === "commits") return "commits";
    if (effectiveKind === "blob" || effectiveKind === "tree" || effectivePath) return "code";
    if (initialRef) return "commits";
    return "code";
  });
  /** 提交标签中打开的提交 */
  const [openCommit, setOpenCommit] = useState<string | null>(initialCommit ?? null);
  const [openMr, setOpenMr] = useState<number | null>(initialMr ?? null);
  /** 新建合并请求对话框（值为预选的源分支） */
  const [creating, setCreating] = useState<string | null>(null);
  const [location, setLocation] = useState<CodeLocation>(() => ({
    path: (effectivePath ?? "").replace(/^\/+/, ""),
    isFile: effectiveKind === "blob",
  }));
  const [error, setError] = useState<string | null>(null);
  const [reloadSeq, setReloadSeq] = useState(0);

  useEffect(() => {
    let cancelled = false;
    setError(null);
    Promise.all([api.glProject(projectId), api.glBranches(projectId)])
      .then(([p, b]) => {
        if (cancelled) return;
        setProject(p);
        setBranches(b);
        const wanted = initialRef
          ? b
              .filter((x) => initialRef === x.name || initialRef.startsWith(`${x.name}/`))
              .sort((x, y) => y.name.length - x.name.length)[0]
          : undefined;
        if (initialRef && !wanted) toast(`分支 ${initialRef} 已不存在`, true);
        const resolvedBranch = wanted?.name ?? p.defaultBranch ?? b[0]?.name ?? "";
        const extractedSubPath =
          effectivePath !== undefined
            ? effectivePath.replace(/^\/+/, "")
            : wanted && initialRef && initialRef.length > wanted.name.length
              ? initialRef.slice(wanted.name.length + 1)
              : "";
        setGitRef(resolvedBranch);
        if (initialMr) {
          setTab("mrs");
        } else if (initialCommit) {
          setTab("commits");
        } else if (effectiveKind === "commits") {
          setTab("commits");
        } else if (effectiveKind === "blob" || effectiveKind === "tree" || extractedSubPath.length > 0) {
          setLocation({ path: extractedSubPath, isFile: effectiveKind === "blob" });
          setTab("code");
        } else if (initialRef) {
          setTab("commits");
        } else {
          setTab("code");
        }
      })
      .catch((e) => !cancelled && setError(errorMessage(e)));
    return () => {
      cancelled = true;
    };
    // 只在打开项目时应用一次
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [projectId, reloadSeq]);

  if (error) return <div className="detail-body"><ErrorBox message={error} onRetry={() => setReloadSeq((n) => n + 1)} /></div>;
  if (!project)
    return (
      <div className="detail-body">
        <Skeleton lines={2} height={22} />
        <Skeleton lines={10} />
      </div>
    );

  const openBranch = (name: string) => {
    setGitRef(name);
    setLocation({ path: "", isFile: false });
    setTab("code");
  };

  const switchBranchInTab = (name: string) => {
    setGitRef(name);
    setLocation({ path: "", isFile: false });
    if (tab === "commits") setOpenCommit(null);
  };

  return (
    <div className="detail-body">
      <header className="issue-header">
        <div className="issue-header-top">
          <button className="link" onClick={() => openUrl(project.webUrl)} title="在浏览器中打开">
            {project.pathWithNamespace}
          </button>
          <ExternalLink size={12} />
        </div>
        <h1>{project.name}</h1>
        {project.description && <p className="muted">{project.description}</p>}
        {gitRef && <div className="issue-actions">
          <div className="segmented" role="tablist" aria-label="项目视图">
            {(
              [
                ["code", "代码", Code2],
                ["mrs", "合并请求", GitPullRequest],
                ["commits", "提交", GitCommitHorizontal],
                ["pipelines", "流水线", Workflow],
                ["branches", `分支 ${branches.length}`, GitBranch],
                ["compare", "对比", GitCompare],
              ] as const
            ).map(([id, label, Icon]) => (
              <button
                type="button"
                role="tab"
                aria-selected={tab === id}
                key={id}
                className={tab === id ? "active" : ""}
                onClick={() => {
                  setTab(id);
                  if (id === "mrs") setOpenMr(null);
                  if (id === "commits") setOpenCommit(null);
                }}
              >
                <Icon size={14} />
                {label}
              </button>
            ))}
          </div>
          <span className="spacer" />
          {tab === "mrs" && !openMr && (
            <button type="button" className="btn primary" onClick={() => setCreating(gitRef !== project.defaultBranch ? gitRef : "")}>
              <GitPullRequestCreate size={14} />
              新建合并请求
            </button>
          )}
          {(tab === "code" || tab === "commits" || tab === "pipelines") && (
            <label className="ref-select">
              <GitBranch size={14} />
              <select value={gitRef} aria-label="当前分支" onChange={(e) => switchBranchInTab(e.target.value)}>
                {branches.map((b) => (
                  <option key={b.name} value={b.name}>
                    {b.name}
                  </option>
                ))}
              </select>
            </label>
          )}
        </div>}
      </header>

      {!gitRef && <p className="muted">这是一个空仓库。</p>}
      {tab === "code" && gitRef && (
        <CodeBrowser
          projectId={projectId}
          projectUrl={project.webUrl}
          gitRef={gitRef}
          initialLocation={location}
          location={location}
          onLocation={setLocation}
        />
      )}
      {tab === "mrs" && (openMr ? <MergeRequestView key={openMr} mrRef={{ project: projectId, iid: openMr }} onBack={() => setOpenMr(null)} /> : <ProjectMrsTab projectId={projectId} onOpen={setOpenMr} />)}
      {tab === "commits" &&
        (openCommit ? (
          <CommitDetailView projectId={projectId} projectPath={project.pathWithNamespace} sha={openCommit} onBack={() => setOpenCommit(null)} />
        ) : (
          <>
            {gitRef !== project.defaultBranch && <RelatedIssues target={{ projectPath: project.pathWithNamespace, branch: gitRef, text: gitRef }} />}
            <CommitsTab projectId={projectId} gitRef={gitRef} onOpen={setOpenCommit} />
          </>
        ))}
      {tab === "pipelines" && gitRef && <PipelinesTab projectId={projectId} branch={gitRef} />}
      {tab === "branches" && <BranchesTab branches={branches} projectUrl={project.webUrl} onOpen={openBranch} onCreateMr={(name) => setCreating(name)} />}
      {tab === "compare" && <CompareTab projectId={projectId} branches={branches} defaultBranch={project.defaultBranch ?? ""} />}
      {creating !== null && (
        <NewMergeRequestDialog
          project={project}
          branches={branches}
          initialSource={creating || undefined}
          onClose={() => setCreating(null)}
          onCreated={(mr) => {
            setCreating(null);
            setTab("mrs");
            setOpenMr(mr.iid);
          }}
        />
      )}
    </div>
  );
}

function pipelineStatusIcon(status: string, size = 15) {
  if (status === "success") return <CheckCircle2 size={size} className="pipeline-icon-ok" />;
  if (status === "failed") return <CircleAlert size={size} className="pipeline-icon-error" />;
  if (status === "running" || status === "pending" || status === "preparing" || status === "waiting_for_resource") {
    return <LoaderCircle size={size} className={status === "running" ? "spin pipeline-icon-info" : "pipeline-icon-info"} />;
  }
  return <CircleDot size={size} className="muted pipeline-icon-muted" />;
}

/** 展开查看某条流水线的各 Stage / Job 状态、耗时、失败原因与外部打开按钮（项目页与 MR 页共用）。 */
export function PipelineJobsPanel({ projectId, pipelineId }: { projectId: number; pipelineId: number }) {
  const [jobs, setJobs] = useState<PipelineJob[] | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      setJobs(await api.glPipelineJobs(projectId, pipelineId));
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setLoading(false);
    }
  }, [projectId, pipelineId]);

  useEffect(() => {
    void load();
  }, [load]);

  const stages = useMemo(() => {
    const groups: { stage: string; items: PipelineJob[] }[] = [];
    const byStage = new Map<string, PipelineJob[]>();
    for (const job of jobs ?? []) {
      const stageName = job.stage || "default";
      let bucket = byStage.get(stageName);
      if (!bucket) {
        bucket = [];
        byStage.set(stageName, bucket);
        groups.push({ stage: stageName, items: bucket });
      }
      bucket.push(job);
    }
    return groups;
  }, [jobs]);

  if (error) return <ErrorBox message={error} onRetry={() => void load()} />;
  if (!jobs && loading) return <Skeleton lines={3} height={22} />;
  if (jobs && jobs.length === 0) return <p className="muted small pipeline-empty-note">该流水线暂无 Job 明细。</p>;

  return (
    <div className="pipeline-jobs-panel">
      {stages.map(({ stage, items }) => (
        <div key={stage} className="pipeline-stage">
          <div className="muted small pipeline-stage-title">
            阶段：{stage}（{items.length}）
          </div>
          <ul className="links pipeline-jobs-list">
            {items.map((job) => {
              const dur = formatJobDuration(job.duration);
              const failReason = job.failureReason
                ? JOB_FAILURE_LABELS[job.failureReason] ?? job.failureReason
                : null;
              return (
                <li key={job.id} className="pipeline-job-row">
                  {pipelineStatusIcon(job.status, 14)}
                  <strong className="ellipsis">{job.name}</strong>
                  <span className="muted small nowrap">{JOB_STATUS_LABELS[job.status] ?? job.status}</span>
                  {failReason && <span className="due-chip overdue">{failReason}</span>}
                  <span className="spacer" />
                  {dur && <span className="muted small nowrap">{dur}</span>}
                  {job.finishedAt && <span className="muted small nowrap"><Time value={job.finishedAt} /></span>}
                  {job.webUrl && (
                    <button
                      type="button"
                      className="btn subtle icon small-icon"
                      title="在浏览器中打开 Job 日志"
                      aria-label={`在浏览器中打开 ${job.name} 日志`}
                      onClick={(e) => {
                        e.stopPropagation();
                        void openUrl(job.webUrl!);
                      }}
                    >
                      <ExternalLink size={13} />
                    </button>
                  )}
                </li>
              );
            })}
          </ul>
        </div>
      ))}
    </div>
  );
}

function PipelinesTab({ projectId, branch }: { projectId: number; branch: string }) {
  const [scope, setScope] = useState<"branch" | "all">("branch");
  const [pipelines, setPipelines] = useState<Pipeline[] | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [expandedId, setExpandedId] = useState<number | null>(null);

  const refName = scope === "branch" ? branch : null;

  const load = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const list = await api.glPipelines(projectId, refName, 20);
      setPipelines(list);
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setLoading(false);
    }
  }, [projectId, refName]);

  useEffect(() => {
    setPipelines(null);
    setExpandedId(null);
    void load();
  }, [load]);

  return (
    <section className="block">
      <div className="compare-bar">
        <div className="segmented small-seg" role="tablist" aria-label="流水线范围">
          <button type="button" role="tab" aria-selected={scope === "branch"} className={scope === "branch" ? "active" : ""} onClick={() => setScope("branch")}>
            当前分支（{branch}）
          </button>
          <button type="button" role="tab" aria-selected={scope === "all"} className={scope === "all" ? "active" : ""} onClick={() => setScope("all")}>
            全部分支
          </button>
        </div>
        <span className="spacer" />
        <button type="button" className="btn subtle icon" onClick={() => void load()} disabled={loading} title="刷新流水线" aria-label="刷新流水线">
          <RefreshCw size={14} className={loading ? "spin" : ""} />
        </button>
      </div>
      {error && <ErrorBox message={error} onRetry={() => void load()} />}
      {!pipelines && !error && <Skeleton lines={5} height={26} />}
      {pipelines && pipelines.length === 0 && (
        <p className="muted">{scope === "branch" ? `分支 ${branch} 暂无流水线记录` : "暂无流水线记录"}</p>
      )}
      {pipelines && pipelines.length > 0 && (
        <ul className="code-refs">
          {pipelines.map((p) => {
            const expanded = expandedId === p.id;
            const ref = p.ref ?? p.refName ?? "";
            const at = p.updatedAt || p.createdAt;
            return (
              <li key={p.id} className="code-ref">
                <div className="code-ref-row">
                  <button
                    type="button"
                    className="code-ref-main clickable"
                    aria-expanded={expanded}
                    onClick={() => setExpandedId(expanded ? null : p.id)}
                  >
                    {expanded ? <ChevronDown size={14} className="muted" /> : <ChevronRight size={14} className="muted" />}
                    {pipelineStatusIcon(p.status, 15)}
                    <strong>#{p.id}</strong>
                    <span>{PIPELINE_LABELS[p.status] ?? p.status}</span>
                    {ref && <code className="muted small">{ref}</code>}
                    {p.sha && <code className="muted small">{p.sha.slice(0, 8)}</code>}
                    {p.source && <span className="muted small">· {p.source}</span>}
                    <span className="spacer" />
                    {at && <span className="muted small nowrap"><Time value={at} /></span>}
                  </button>
                  {p.webUrl && (
                    <button
                      type="button"
                      className="btn subtle icon small-icon"
                      title="在浏览器中打开流水线"
                      aria-label={`在浏览器中打开流水线 #${p.id}`}
                      onClick={() => void openUrl(p.webUrl!)}
                    >
                      <ExternalLink size={13} />
                    </button>
                  )}
                </div>
                {expanded && <PipelineJobsPanel projectId={projectId} pipelineId={p.id} />}
              </li>
            );
          })}
        </ul>
      )}
    </section>
  );
}

function CommitsTab({ projectId, gitRef, onOpen }: { projectId: number; gitRef: string; onOpen: (sha: string) => void }) {
  const [commits, setCommits] = useState<Commit[]>([]);
  const [page, setPage] = useState(1);
  const [hasMore, setHasMore] = useState(true);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const loadPage = useCallback(
    async (p: number) => {
      setLoading(true);
      setError(null);
      try {
        const list = await api.glCommits(projectId, gitRef, null, p);
        setCommits((old) => (p === 1 ? list : [...old, ...list]));
        setHasMore(list.length === 50);
        setPage(p);
      } catch (e) {
        setError(errorMessage(e));
      } finally {
        setLoading(false);
      }
    },
    [projectId, gitRef],
  );

  useEffect(() => {
    void loadPage(1);
  }, [loadPage]);

  return (
    <section className="block">
      {error && <ErrorBox message={error} onRetry={() => void loadPage(commits.length === 0 ? 1 : page + 1)} />}
      <CommitList projectId={projectId} commits={commits} onOpen={onOpen} />
      {hasMore && commits.length > 0 && (
        <button type="button" className="btn" onClick={() => void loadPage(page + 1)} disabled={loading}>
          {loading ? "加载中…" : "加载更多"}
        </button>
      )}
      {loading && commits.length === 0 && <Skeleton lines={6} height={26} />}
    </section>
  );
}

export function CommitList({ projectId, commits, onOpen }: { projectId: number; commits: Commit[]; onOpen: (sha: string) => void }) {
  const menus = useMenus();
  const bindOpen = useDetailRowOpen();
  return (
    <ul className="commits">
      {commits.map((c) => (
        <li key={c.id}>
          <button
            className={`commit-item${menus.target === c.id ? " menu-target" : ""}`}
            {...bindOpen({ kind: "gitlab-commit", projectId, sha: c.id }, () => onOpen(c.id))}
            onContextMenu={(e) => menus.open(e, commitMenu(c, projectId, () => onOpen(c.id)), c.id)}
          >
            <Avatar name={c.authorName} size={26} />
            <span className="commit-text">
              <span className="commit-title ellipsis">{c.title}</span>
              <span className="muted small">
                {c.authorName} · <Time value={c.authoredDate} />
              </span>
            </span>
            <code>{c.shortId}</code>
          </button>
        </li>
      ))}
    </ul>
  );
}

/** `projectPath` 有值时显示提到这个提交的问题。 */
export function CommitDetailView({ projectId, projectPath, sha, onBack }: { projectId: number; projectPath?: string; sha: string; onBack?: () => void }) {
  const [detail, setDetail] = useState<CommitDetail | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [reloadSeq, setReloadSeq] = useState(0);
  const [loadedProjectPath, setLoadedProjectPath] = useState<string>();
  const windowTarget = { kind: "gitlab-commit", projectId, sha } as const;
  const standalone = useOwnDetailWindow(windowTarget);
  useDetailWindowTitle(windowTarget, detail ? `${detail.commit.shortId} ${detail.commit.title} · GitLab` : undefined);

  useEffect(() => {
    setError(null);
    api.glCommit(projectId, sha).then(setDetail, (e) => setError(errorMessage(e)));
  }, [projectId, sha, reloadSeq]);
  useEffect(() => {
    if (standalone && !projectPath) void api.glProject(projectId).then((p) => setLoadedProjectPath(p.pathWithNamespace), () => {});
  }, [standalone, projectId, projectPath]);

  const path = projectPath ?? loadedProjectPath;

  return (
    <section className="block">
      {onBack && (
        <button type="button" className="btn subtle back-btn-start" onClick={onBack}>
          <ArrowLeft size={14} />
          返回
        </button>
      )}
      {error && <ErrorBox message={error} onRetry={() => setReloadSeq((n) => n + 1)} />}
      {!detail && !error && <Skeleton lines={8} height={18} />}
      {detail && (
        <>
          <div className="commit-head">
            <h2>{detail.commit.title}</h2>
            <p className="muted small">
              {detail.commit.authorName} · <Time value={detail.commit.authoredDate} /> · <code>{detail.commit.shortId}</code>
              {detail.commit.webUrl && (
                <>
                  {" "}
                  ·{" "}
                  <button className="link" onClick={() => openUrl(detail.commit.webUrl!)}>
                    在浏览器中打开
                  </button>
                </>
              )}
            </p>
            {detail.commit.message.trim() !== detail.commit.title.trim() && <pre className="commit-message">{detail.commit.message.trim()}</pre>}
          </div>
          {path && <RelatedIssues target={{ projectPath: path, sha: detail.commit.id, text: detail.commit.message || detail.commit.title }} />}
          <DiffList diffs={detail.diffs} />
        </>
      )}
    </section>
  );
}

function ProjectMrsTab({ projectId, onOpen }: { projectId: number; onOpen: (iid: number) => void }) {
  const [state, setState] = useState<MrState>("opened");
  const [input, setInput] = useState("");
  const [search, setSearch] = useState("");
  const list = useMrList({ project: projectId }, state, search);
  return (
    <section className="block">
      <div className="compare-bar">
        <div className="segmented small-seg" role="tablist" aria-label="合并请求状态">
          {MR_STATES.map(([id, label]) => (
            <button type="button" role="tab" aria-selected={state === id} key={id} className={state === id ? "active" : ""} onClick={() => setState(id)}>
              {label}
            </button>
          ))}
        </div>
        <form
          className="input-icon"
          onSubmit={(e) => {
            e.preventDefault();
            setSearch(input.trim());
          }}
        >
          <Search size={14} />
          <input value={input} placeholder="搜索标题、描述，回车" aria-label="搜索合并请求" onChange={(e) => setInput(e.target.value)} />
        </form>
      </div>
      <div className="project-mrs">
        <MrListBody list={list} selected={null} showProject={false} onOpen={(mr) => onOpen(mr.iid)} empty="没有符合条件的合并请求" />
      </div>
    </section>
  );
}

function BranchesTab({ branches, projectUrl, onOpen, onCreateMr }: { branches: Branch[]; projectUrl: string; onOpen: (name: string) => void; onCreateMr: (name: string) => void }) {
  const menus = useMenus();
  const [filter, setFilter] = useState("");
  const visible = branches.filter((b) => b.name.toLowerCase().includes(filter.trim().toLowerCase()));
  return (
    <section className="block">
      <div className="input-icon branches-filter">
        <Search size={14} />
        <input value={filter} placeholder="筛选分支" aria-label="筛选分支" onChange={(e) => setFilter(e.target.value)} />
      </div>
      <ul className="commits">
        {visible.map((b) => (
          <li key={b.name}>
            <div
              className={`branch-row${menus.target === `branch:${b.name}` ? " menu-target" : ""}`}
              onContextMenu={(e) => menus.open(e, branchMenu(b, projectUrl, { onOpen: () => onOpen(b.name), onCreateMr: !b.default && !b.merged ? () => onCreateMr(b.name) : undefined }), `branch:${b.name}`)}
            >
              <button
                type="button"
                className="commit-item"
                onClick={() => onOpen(b.name)}
              >
                <GitBranch size={15} className="muted" />
                <span className="commit-text">
                  <span className="commit-title">
                    {b.name}
                    {b.default && <span className="tag">默认</span>}
                    {b.protected && <span className="tag">保护</span>}
                    {b.merged && <span className="tag muted-tag">已合并</span>}
                  </span>
                  <span className="muted small ellipsis">
                    {b.commit.title} · {b.commit.authorName} · <Time value={b.commit.authoredDate} />
                  </span>
                </span>
              </button>
              {!b.default && !b.merged && (
                <button
                  type="button"
                  className="btn subtle small-btn branch-mr"
                  title="以这个分支发起合并请求"
                  onClick={() => onCreateMr(b.name)}
                >
                  <GitPullRequestCreate size={13} />
                  发起合并请求
                </button>
              )}
            </div>
          </li>
        ))}
        {visible.length === 0 && <li className="muted list-empty">没有匹配的分支</li>}
      </ul>
    </section>
  );
}

function CompareTab({ projectId, branches, defaultBranch }: { projectId: number; branches: Branch[]; defaultBranch: string }) {
  const [from, setFrom] = useState(defaultBranch);
  const [to, setTo] = useState(branches.find((b) => b.name !== defaultBranch)?.name ?? defaultBranch);
  const [result, setResult] = useState<Comparison | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [selected, setSelected] = useState<string | null>(null);

  const compare = async () => {
    setLoading(true);
    setError(null);
    setResult(null);
    try {
      setResult(await api.glCompare(projectId, from, to));
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setLoading(false);
    }
  };

  if (selected) return <CommitDetailView projectId={projectId} sha={selected} onBack={() => setSelected(null)} />;

  const select = (value: string, onChange: (v: string) => void) => (
    <select value={value} onChange={(e) => onChange(e.target.value)}>
      {branches.map((b) => (
        <option key={b.name} value={b.name}>
          {b.name}
        </option>
      ))}
    </select>
  );

  return (
    <section className="block">
      <div className="compare-bar">
        {select(from, setFrom)}
        <span className="muted">…</span>
        {select(to, setTo)}
        <button className="btn primary" onClick={compare} disabled={loading || from === to}>
          {loading ? "对比中…" : "对比"}
        </button>
      </div>
      <p className="muted small">显示从「{from}」到「{to}」新增的提交与改动。</p>
      {error && <ErrorBox message={error} onRetry={() => void compare()} />}
      {result && (
        <>
          <h2>提交 ({result.commits.length})</h2>
          {result.commits.length === 0 ? <p className="muted">没有差异。</p> : <CommitList projectId={projectId} commits={result.commits} onOpen={setSelected} />}
          {result.diffs.length > 0 && (
            <>
              <h2>改动文件 ({result.diffs.length})</h2>
              <DiffList diffs={result.diffs} />
            </>
          )}
        </>
      )}
    </section>
  );
}
