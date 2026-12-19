import { confirm as confirmDialog, open as openDialog } from "@tauri-apps/plugin-dialog";
import type { DelegateSeed } from "../../components/DelegateTaskGate";
import { addReferenceDrafts, memberFromPreview, repoName, sharedReferences, suggestedGuides, type ReferenceDraft } from "./workspacePreview";
import { repoStatus } from "./WorkspaceHint";
import { useCallback, useEffect, useState } from "react";
import { ExternalLink, FolderGit2, Layers, Plus, RotateCcw, Trash2 } from "lucide-react";
import {
  api,
  errorMessage,
  type AgentProfile,
  type GroupRepoInput,
  type Task,
  type WorkspacePreview,
  type TaskGroupView,
} from "../../api";
import { ErrorBox, Modal, Skeleton } from "../../components/common";
import { toast } from "../../components/Toast";
import { openLink } from "../../lib/links";
import { useNav } from "../../state/nav";
import { useSettings } from "../../state/settings";
import { TaskStatusPill } from "./TaskStatusPill";
import "./intelligence.css";

interface PanelProps {
  onSelectTask: (taskId: string) => void;
  onChanged: () => void;
  onOpenCreate: () => void;
}

/** 多仓库任务组总览面板：逐仓展示状态、平台独立验收/CI、MR 链接与一键仅重试失败仓库。 */
export function TaskGroupsPanel({ onSelectTask, onChanged, onOpenCreate }: PanelProps) {
  const { navigate } = useNav();
  const { baseUrl } = useSettings();
  const [groups, setGroups] = useState<TaskGroupView[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [retrying, setRetrying] = useState<string | null>(null);

  const load = useCallback(async () => {
    try {
      const list = await api.taskGroupList();
      setGroups(list);
      setError(null);
    } catch (e) {
      setError(errorMessage(e));
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  const handleRetryFailed = async (groupId: string) => {
    setRetrying(groupId);
    try {
      const res = await api.taskGroupRetryFailed(groupId);
      toast(
        res.retriedTaskIds.length > 0
          ? `已重新调度 ${res.retriedTaskIds.length} 个失败仓库`
          : "该任务组当前没有失败或已取消的仓库",
      );
      await load();
      onChanged();
    } catch (e) {
      toast(errorMessage(e), true);
    } finally {
      setRetrying(null);
    }
  };

  return (
    <section className="detail-pane">
      <div className="detail-body">
        <div className="flow-row flow-between flow-header-row">
          <div className="flow-row">
            <Layers size={18} />
            <h2>多仓库任务组</h2>
          </div>
          <button type="button" className="btn primary" onClick={onOpenCreate}>
            <Plus size={14} /> 新建多仓库任务组
          </button>
        </div>

        {error && <ErrorBox message={error} onRetry={load} />}
        {!groups && !error && <Skeleton lines={4} />}
        {groups?.length === 0 && (
          <div className="empty">
            <Layers size={28} />
            <h3>暂无多仓库任务组</h3>
            <p className="muted small">
              可将同一跨仓需求的多个本地仓库编为一组，逐仓追踪独立验收、MR 与失败恢复。
            </p>
            <button type="button" className="btn" onClick={onOpenCreate}>
              <Plus size={14} /> 新建多仓库任务组
            </button>
          </div>
        )}

        {groups?.map((g) => (
          <div key={g.groupId} className="flow-card">
            <div className="flow-row flow-between">
              <div>
                <b>{g.groupTitle}</b>
                <small>
                  共 {g.total} 个仓库 · 已交付 {g.delivered} · 运行中 {g.running} · 待处理{" "}
                  {g.needsAttention} · 失败 {g.failed}
                </small>
              </div>
              {g.failed > 0 && (
                <button
                  type="button"
                  className="btn small-btn"
                  disabled={retrying === g.groupId}
                  onClick={() => void handleRetryFailed(g.groupId)}
                >
                  <RotateCcw size={12} /> 仅重试失败仓库（{g.failed}）
                </button>
              )}
            </div>

            <div className="group-members">
              {g.members.map((m) => (
                <div key={m.taskId} className="flow-spec">
                  <div className="flow-row flow-between">
                    <div className="flow-row">
                      <FolderGit2 size={14} className="muted" />
                      <b>{m.repositoryLabel}</b>
                      {m.targetBranch && <span className="pill small">{m.targetBranch}</span>}
                      <TaskStatusPill status={m.status} small />
                    </div>
                    <button
                      type="button"
                      className="btn small-btn"
                      onClick={() => onSelectTask(m.taskId)}
                    >
                      打开工作台
                    </button>
                  </div>
                  <div className="flow-row">
                    <span
                      className={`tone-chip ${
                        m.validationPassed === true
                          ? "ok"
                          : m.validationPassed === false
                            ? "error"
                            : "info"
                      }`}
                    >
                      验收/CI：
                      {m.validationPassed === true
                        ? "已通过"
                        : m.validationPassed === false
                          ? "未通过"
                          : "待验证"}
                    </span>
                    {m.deliveryReady && <span className="tone-chip ok">可交付</span>}
                    {m.mrUrl && (
                      <button
                        type="button"
                        className="btn small-btn"
                        onClick={() => void openLink(m.mrUrl!, baseUrl, navigate)}
                      >
                        <ExternalLink size={11} /> 查看 MR
                      </button>
                    )}
                  </div>
                  {m.workspacePath && <small>{m.workspacePath}</small>}
                  {m.latestError && <small className="flow-error">{m.latestError}</small>}
                </div>
              ))}
            </div>
          </div>
        ))}
      </div>
    </section>
  );
}

interface CreateProps {
  profiles: AgentProfile[];
  onClose: () => void;
  seed?: DelegateSeed;
  preview?: WorkspacePreview;
  onCreated: (firstTask: Task) => void;
}

export function CreateTaskGroupDialog({ profiles, onClose, onCreated, preview, seed }: CreateProps) {
  const initialTitle = seed?.title || seed?.objective?.trim().slice(0, 48) || "";
  const initialObjective = seed?.objective ?? "";
  const [groupTitle, setGroupTitle] = useState(initialTitle);
  const [objective, setObjective] = useState(initialObjective);
  const [workflowId, setWorkflowId] = useState(seed?.track === "governed_workflow" ? "software-delivery-v1" : "fast-thread-v1");
  const [profileId, setProfileId] = useState(seed?.defaultProfileId ?? "");
  const [submit, setSubmit] = useState(false);
  const [found, setFound] = useState(preview);
  const [repos, setRepos] = useState<GroupRepoInput[]>([]);
  const [files, setFiles] = useState<ReferenceDraft[]>([]);
  const [referenceError, setReferenceError] = useState<string | null>(null);
  const guides = suggestedGuides(found, groupTitle + " " + objective);
  const references = sharedReferences(files);
  const sharedCount = Object.keys(references).length;
  const validRepoCount = repos.filter((r) => r.workspacePath.trim()).length;
  const [reading, setReading] = useState(false);
  const [scanning, setScanning] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const modalBusy = busy || scanning || reading;
  const dirty =
    files.length > 0 ||
    repos.length > 0 ||
    groupTitle !== initialTitle ||
    objective !== initialObjective;

  const updateRepo = (idx: number, patch: Partial<GroupRepoInput>) => {
    setRepos((prev) => prev.map((r, i) => (i === idx ? { ...r, ...patch } : r)));
  };

  const requestClose = async () => {
    if (modalBusy) return;
    if (
      !dirty ||
      (await confirmDialog("要放弃尚未保存的多仓库任务组配置吗？", {
        title: "放弃修改",
        kind: "warning",
        okLabel: "放弃",
        cancelLabel: "继续编辑",
      }))
    ) {
      onClose();
    }
  };

  const discover = async () => {
    setScanning(true);
    setError(null);
    try {
      const path = await openDialog({ directory: true, multiple: false, title: "选择项目目录或单个 Git 仓库" });
      if (typeof path !== "string") return;
      const result = await api.taskWorkspacePreview(path);
      if (!result.container && result.repositories.length && result.repositories[0].root !== result.path) {
        setError("多仓库任务组仅接受仓库根目录。要限制在子目录执行，请创建单仓任务。");
        return;
      }
      setFound(result);
      if (!result.repositories.length) setError("未发现仓库，请选择项目目录或手动添加仓库。");
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setScanning(false);
    }
  };

  const addReferences = async (selection: File[]) => {
    setReferenceError(null);
    setReading(true);
    try {
      setFiles(await addReferenceDrafts(files, selection));
    } catch (e) {
      setReferenceError(errorMessage(e));
    } finally {
      setReading(false);
    }
  };

  const handleSave = async () => {
    setBusy(true);
    setError(null);
    try {
      const validRepos = repos
        .filter((r) => r.workspacePath.trim())
        .map((r) => ({
          workspacePath: r.workspacePath.trim(),
          expectedHead: r.expectedHead,
          repositoryRef: r.repositoryRef?.trim() || undefined,
          targetBranch: r.targetBranch?.trim() || undefined,
          objectiveNote: r.objectiveNote?.trim() || undefined,
        }));
      const res = await api.taskGroupCreate({
        groupTitle: groupTitle.trim(),
        contextRefs: seed?.contextRefs,
        referenceFiles: references,
        interactionMode: seed?.interactionMode,
        permissionMode: seed?.permissionMode,
        objective: objective.trim(),
        workflowId,
        track: workflowId === "fast-thread-v1" ? "fast_thread" : "governed_workflow",
        defaultProfileId: profileId || undefined,
        submit,
        repos: validRepos,
      });
      toast(`已创建多仓库任务组「${res.groupTitle}」（${res.tasks.length} 个仓库）`);
      onCreated(res.tasks[0]);
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal
      title="新建多仓库任务组"
      onClose={onClose}
      busy={modalBusy}
      dirty={dirty}
      wide
      notice={error && <ErrorBox message={error} />}
      footer={
        <>
          <button type="button" className="btn subtle" disabled={modalBusy} onClick={() => void requestClose()}>
            取消
          </button>
          <button
            type="button"
            className="btn primary"
            disabled={
              modalBusy ||
              !groupTitle.trim() ||
              !objective.trim() ||
              !repos.length ||
              repos.some((r) => !r.workspacePath.trim())
            }
            onClick={() => void handleSave()}
          >
            {busy ? "创建中…" : submit ? "创建并启动任务组" : "保存任务组草稿"}
          </button>
        </>
      }
    >
      <div className="flow-panel">
        <label className="wf-field">
          <span>任务组标题</span>
          <input
            value={groupTitle}
            onChange={(e) => setGroupTitle(e.target.value)}
            placeholder="例如：统一导出接口 v2 跨仓改造"
          />
        </label>
        <label className="wf-field">
          <span>总目标</span>
          <textarea
            rows={3}
            value={objective}
            onChange={(e) => setObjective(e.target.value)}
            placeholder="说明跨仓库统一协议、兼容要求与验收标准"
          />
        </label>
        <div className="flow-row">
          <label className="wf-field flow-flex-1">
            <span>单仓工作流</span>
            <select value={workflowId} onChange={(e) => setWorkflowId(e.target.value)}>
              <option value="fast-thread-v1">交互快轨（Fast Thread）</option>
              <option value="software-delivery-v1">软件交付</option>
              <option value="parallel-fullstack-v1">多角色并行研发</option>
              <option value="dynamic-v1">按需动态分工</option>
              <option value="compare-candidates-v1">同题多方案比较</option>
            </select>
          </label>
          {profiles.length > 0 && (
            <label className="wf-field flow-flex-1">
              <span>默认 Agent</span>
              <select value={profileId} onChange={(e) => setProfileId(e.target.value)}>
                <option value="">自动选择可用 Agent</option>
                {profiles.map((p) => (
                  <option key={p.id} value={p.id}>
                    {p.name}
                  </option>
                ))}
              </select>
            </label>
          )}
        </div>

        <div className="flow-row flow-between">
          <b>执行仓库 · 已选 {repos.length} / 8</b>
          <div className="flow-row">
            <button className="btn small-btn" type="button" disabled={busy || scanning} onClick={() => void discover()}>
              <FolderGit2 size={14} />{scanning ? "正在检查…" : "选择项目目录"}
            </button>
            <button
              type="button"
              className="btn small-btn"
              disabled={repos.length >= 8}
              onClick={() =>
                setRepos((prev) => [
                  ...prev,
                  { workspacePath: "" },
                ])
              }
            >
              <Plus size={12} /> 添加仓库
            </button>
          </div>
        </div>

        {found && (
          <div className="flow-card">
            <strong>{found.path}</strong>
            <small>勾选的仓库各建一个独立 Worktree。未提交内容、父目录说明和未选仓库不会自动导入。</small>
            {found.repositories.map((repo) => {
              const selected = repos.find((r) => r.workspacePath === repo.root);
              return (
                <div key={repo.root}>
                  <label className="checkbox small" title={repo.root}>
                    <input
                      type="checkbox"
                      checked={!!selected}
                      disabled={busy || (!selected && (!repo.head || repos.length >= 8))}
                      onChange={(e) =>
                        setRepos(
                          e.target.checked
                            ? [...repos, memberFromPreview(repo)]
                            : repos.filter((r) => r !== selected),
                        )
                      }
                    />
                    <span>{repoName(repo.root)} · {repoStatus(repo)}</span>
                  </label>
                  {repo.defaultBranch && <small className="indent">本地记录的远端默认分支 · {repo.defaultBranch}</small>}
                  {selected?.expectedHead && selected.expectedHead !== repo.head && (
                    <small className="indent flow-error">提交已变化，请取消勾选后重选。</small>
                  )}
                </div>
              );
            })}
            {found.warnings.map((msg, i) => <small key={i}>{msg}</small>)}
          </div>
        )}
        <small>任务从各仓当前提交开始。MR 目标分支仅用于交付，未探测到时留空，创建 MR 前再确认。</small>
        {repos.map((r, idx) => (
          <div key={idx} className="flow-card">
            <div className="flow-row flow-between">
              <b>仓库 #{idx + 1} {r.workspacePath && repoName(r.workspacePath)}</b>
              <button
                type="button"
                className="btn subtle small-btn"
                onClick={() => setRepos((prev) => prev.filter((_, i) => i !== idx))}
              >
                <Trash2 size={12} /> 移除
              </button>
            </div>
            <div className="flow-row">
              <input
                className="flow-flex-2"
                aria-label={`仓库 ${idx + 1} 的本地路径`}
                value={r.workspacePath}
                readOnly={!!r.expectedHead}
                onChange={(e) => updateRepo(idx, { workspacePath: e.target.value })}
                placeholder="本地 Git 仓库绝对路径（如 /path/to/repo-api）"
              />
              <input
                className="flow-flex-1"
                aria-label={`仓库 ${idx + 1} 的 GitLab 项目路径`}
                value={r.repositoryRef ?? ""}
                onChange={(e) => updateRepo(idx, { repositoryRef: e.target.value })}
                placeholder="GitLab 项目路径（可选）"
              />
              <input
                className="flow-branch-input"
                value={r.targetBranch ?? ""}
                onChange={(e) => updateRepo(idx, { targetBranch: e.target.value })}
                aria-label={`仓库 ${idx + 1} 的 MR 目标分支`}
                placeholder="MR 目标分支"
              />
            </div>
            <input
              aria-label={`仓库 ${idx + 1} 的专属改造要点`}
              value={r.objectiveNote ?? ""}
              onChange={(e) => updateRepo(idx, { objectiveNote: e.target.value })}
              placeholder="该仓库专属改造要点（可选）"
            />
          </div>
        ))}

        <div className="flow-card">
          <strong>共享只读参考（可选）</strong>
          {found && guides.length > 0 && (
            <div className="guide-hint">
              <span>建议参考 · {guides.join("、")}</span>
              <small>仅检查了 {found.path} 下的文件名。请自行选择要预览的文件。</small>
            </div>
          )}
          <label className="flow-row reference-picker">
            <span>从本机添加</span>
            <input
              type="file"
              multiple
              disabled={busy || reading}
              accept=".md,.txt,.java,.ts,.tsx,.js,.jsx,.sql,.rs,.py,.go,.vue,.csv"
              onChange={(e) => {
                const chosen = Array.from(e.target.files ?? []);
                e.target.value = "";
                void addReferences(chosen);
              }}
            />
          </label>
          {reading && <small role="status">正在读取所选文件…</small>}
          {referenceError && <p className="flow-error" role="alert">{referenceError} 本次选择未添加。</p>}
          <small>最多预览 8 份 UTF-8 文本，共 32 KiB。只有勾选的副本会保存到组内每个任务，并在执行时发送给对应 Agent。请勿包含凭据。</small>
          {files.map(({ name, body, share }) => (
            <div className="flow-spec" key={name}>
              <div className="flow-row flow-between">
                <label className="checkbox small">
                  <input
                    type="checkbox"
                    checked={share}
                    disabled={busy || reading}
                    onChange={(e) => {
                      const checked = e.target.checked;
                      setFiles((prev) => prev.map((d) => (d.name === name ? { ...d, share: checked } : d)));
                    }}
                  />
                  <span>共享 {name}</span>
                </label>
                <button
                  type="button"
                  className="btn subtle small-btn"
                  disabled={busy || reading}
                  aria-label={`移除 ${name}`}
                  onClick={() => setFiles((prev) => prev.filter((d) => d.name !== name))}
                >
                  移除
                </button>
              </div>
              <details>
                <summary>预览 {name}</summary>
                <pre>{body}</pre>
              </details>
            </div>
          ))}
          {files.length > 0 && (
            <small role="status">
              {!sharedCount
                ? "未勾选文件，创建时不会附加参考。"
                : validRepoCount
                  ? `将向组内全部 ${validRepoCount} 个仓库共享 ${sharedCount} 份参考。`
                  : `已勾选 ${sharedCount} 份参考，请至少选择一个执行仓库。`}
            </small>
          )}
        </div>

        <label className="checkbox">
          <input type="checkbox" checked={submit} onChange={(e) => setSubmit(e.target.checked)} />
          <span>创建后立即提交各仓库进入执行队列</span>
        </label>
      </div>
    </Modal>
  );
}
