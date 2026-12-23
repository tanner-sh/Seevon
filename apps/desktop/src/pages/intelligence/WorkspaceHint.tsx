import { useEffect, useState } from "react";
import { api, errorMessage, type CheckoutMode, type RepositoryPreview, type WorkspacePreview } from "../../api";
import "./intelligence.css";
import { repoName, workspaceIssue } from "./workspacePreview";

export function useWorkspacePreview(input: string) {
  const path = input.trim();
  const [attempt, setAttempt] = useState(0);
  const [result, setResult] = useState<{ path: string; preview?: WorkspacePreview; error?: string }>();
  useEffect(() => {
    setResult(undefined);
    if (!path) return;
    let active = true;
    const timer = setTimeout(() => {
      api.taskWorkspacePreview(path).then(
        preview => { if (active) setResult({path, preview}); },
        error => { if (active) setResult({path, error: errorMessage(error)}); },
      );
    }, 280);
    return () => { active = false; clearTimeout(timer); };
  }, [path, attempt]);
  const current = result?.path === path ? result : undefined;
  return {
    path, preview: current?.preview, error: current?.error,
    retry: () => { setResult(undefined); setAttempt(n => n + 1); },
  };
}

export function repoStatus(repo: RepositoryPreview) {
  return [repo.branch || "分离 HEAD", repo.head?.slice(0, 8) || "无可用提交",
    repo.dirty == null ? "修改状态未知" : repo.dirty ? "有未提交内容" : ""].filter(Boolean).join(" · ");
}

interface Props {
  state: ReturnType<typeof useWorkspacePreview>;
  mode: CheckoutMode;
  onSelect: (repo: RepositoryPreview) => void;
  onGroup?: (preview: WorkspacePreview) => void;
}

export function WorkspaceHint({ state, mode, onSelect, onGroup }: Props) {
  const { path, preview, error, retry } = state;
  if (!path) return null;
  if (mode === "scratch_workspace") return <small className="muted">临时沙箱不会带入所选目录的文件。</small>;
  if (!preview) {
    return (
      <div className="flow-row small" role={error ? "alert" : "status"}>
        <span className={error ? "error-text" : "muted"}>{error || "正在检查工作区…"}</span>
        {error && (
          <button type="button" className="btn subtle small-btn" onClick={retry}>
            重试
          </button>
        )}
      </div>
    );
  }
  const repo = preview.repositories[0];
  const issue = workspaceIssue(preview, mode);
  return <div className="workspace-hint small">
    {preview.container ? <>
      <strong>发现 {preview.repositories.length} 个子仓库</strong>
      <span>{preview.repositories.length === 1
        ? "当前选中的是外层目录，切换到唯一子仓库后即可启动："
        : onGroup ? "选择一个仓库，或勾选多个仓库分别执行。" : "请选择一个仓库。跨仓任务请使用多仓库任务组。"}</span>
      {preview.repositories.length === 1 ? (
        <>
          <button type="button" disabled={!repo.head}
            className="btn on small-btn" title={repo.root} onClick={() => onSelect(repo)}>
            切换到 {repoName(repo.root)}
          </button>
          <span className="muted">
            {repoStatus(repo)}{repo.dirty ? "（不影响隔离副本启动）" : ""}
          </span>
        </>
      ) : (
        preview.repositories.map(r => <button type="button" key={r.root} disabled={!r.head}
          className="btn small-btn" title={r.root} onClick={() => onSelect(r)}>
          {repoName(r.root)} · {repoStatus(r)}
        </button>)
      )}
      {onGroup && preview.repositories.length > 1 && <button type="button" className="btn on small-btn" onClick={() => onGroup(preview)}>选择多仓库任务组…</button>}
    </> : <>
      {repo && <span>{repoName(repo.root)} · {repoStatus(repo)}</span>}
      {issue ? <span className="error-text">{issue}</span> :
        mode === "in_place_local" ? <strong className="warn-text">执行时将直接修改原仓库。</strong> :
        <span className="workspace-scope">{repo.root !== preview.path ? "隔离副本可读取完整仓库，从所选子目录执行并核验修改范围，原目录不变。" : "读取已提交版本，在隔离副本工作，原目录不变。"}
          {repo.dirty ? "未提交的改动不会进入独立工作树。" : ""}</span>}
    </>}
    {preview.warnings.map((msg,i) => <span key={i}>{msg}</span>)}
    <button type="button" className="btn subtle small-btn" onClick={retry}>重新检查</button>
  </div>;
}
