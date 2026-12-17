import { useCallback, useEffect, useState } from "react";
import { ExternalLink, FolderGit2, Layers, Plus, RotateCcw, Trash2 } from "lucide-react";
import {
  api,
  errorMessage,
  type AgentProfile,
  type GroupRepoInput,
  type TaskGroupView,
} from "../../api";
import { ErrorBox, Modal } from "../../components/common";
import { toast } from "../../components/Toast";
import { TaskStatusPill } from "./TaskStatusPill";
import "./coordination.css";

interface PanelProps {
  onSelectTask: (taskId: string) => void;
  onChanged: () => void;
  onOpenCreate: () => void;
}

/** 多仓库任务组总览面板：逐仓展示状态、D-10 验收/CI、MR 链接与一键仅重试失败仓库。 */
export function TaskGroupsPanel({ onSelectTask, onChanged, onOpenCreate }: PanelProps) {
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
        <div className="flow-row" style={{ justifyContent: "space-between", marginBottom: 12 }}>
          <div className="flow-row">
            <Layers size={18} />
            <h2 style={{ margin: 0 }}>多仓库任务组</h2>
          </div>
          <button type="button" className="btn primary" onClick={onOpenCreate}>
            <Plus size={14} /> 新建多仓库任务组
          </button>
        </div>

        {error && <ErrorBox message={error} onRetry={load} />}
        {groups?.length === 0 && (
          <div className="flow-card">
            <p className="muted">
              暂无多仓库任务组。可将同一跨仓需求的多个本地仓库编为一组，逐仓追踪独立验收、MR 与失败恢复。
            </p>
          </div>
        )}

        {groups?.map((g) => (
          <div key={g.groupId} className="flow-card">
            <div className="flow-row" style={{ justifyContent: "space-between" }}>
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
                  <div className="flow-row" style={{ justifyContent: "space-between" }}>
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
                      <a href={m.mrUrl} target="_blank" rel="noreferrer" className="btn small-btn">
                        <ExternalLink size={11} /> 查看 MR
                      </a>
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
  onCreated: (firstTaskId: string) => void;
}

export function CreateTaskGroupDialog({ profiles, onClose, onCreated }: CreateProps) {
  const [groupTitle, setGroupTitle] = useState("");
  const [objective, setObjective] = useState("");
  const [workflowId, setWorkflowId] = useState("fast-thread-v1");
  const [profileId, setProfileId] = useState(profiles[0]?.id ?? "");
  const [submit, setSubmit] = useState(true);
  const [repos, setRepos] = useState<GroupRepoInput[]>([
    { workspacePath: "", repositoryRef: "", targetBranch: "main", objectiveNote: "" },
    { workspacePath: "", repositoryRef: "", targetBranch: "main", objectiveNote: "" },
  ]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const updateRepo = (idx: number, patch: Partial<GroupRepoInput>) => {
    setRepos((prev) => prev.map((r, i) => (i === idx ? { ...r, ...patch } : r)));
  };

  const handleSave = async () => {
    setBusy(true);
    setError(null);
    try {
      const validRepos = repos
        .filter((r) => r.workspacePath.trim())
        .map((r) => ({
          workspacePath: r.workspacePath.trim(),
          repositoryRef: r.repositoryRef?.trim() || undefined,
          targetBranch: r.targetBranch?.trim() || undefined,
          objectiveNote: r.objectiveNote?.trim() || undefined,
        }));
      const res = await api.taskGroupCreate({
        groupTitle: groupTitle.trim(),
        objective: objective.trim(),
        workflowId,
        track: workflowId === "fast-thread-v1" ? "fast_thread" : "governed_workflow",
        defaultProfileId: profileId || undefined,
        submit,
        repos: validRepos,
      });
      toast(`已创建多仓库任务组「${res.groupTitle}」（${res.tasks.length} 个仓库）`);
      onCreated(res.tasks[0]?.id ?? "");
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal title="新建多仓库任务组" onClose={onClose} wide>
      <div className="flow-panel">
        {error && <p className="flow-error">{error}</p>}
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
          <label className="wf-field" style={{ flex: 1 }}>
            <span>单仓工作流</span>
            <select value={workflowId} onChange={(e) => setWorkflowId(e.target.value)}>
              <option value="fast-thread-v1">交互快轨（Fast Thread）</option>
              <option value="parallel-fullstack-v1">多角色并行研发</option>
              <option value="dynamic-v1">按需动态分工</option>
              <option value="compare-candidates-v1">同题多方案比较</option>
            </select>
          </label>
          {profiles.length > 0 && (
            <label className="wf-field" style={{ flex: 1 }}>
              <span>默认 Agent</span>
              <select value={profileId} onChange={(e) => setProfileId(e.target.value)}>
                {profiles.map((p) => (
                  <option key={p.id} value={p.id}>
                    {p.name}
                  </option>
                ))}
              </select>
            </label>
          )}
        </div>

        <div className="flow-row" style={{ justifyContent: "space-between" }}>
          <b>仓库列表（1–8 个）</b>
          <button
            type="button"
            className="btn small-btn"
            disabled={repos.length >= 8}
            onClick={() =>
              setRepos((prev) => [
                ...prev,
                { workspacePath: "", repositoryRef: "", targetBranch: "main", objectiveNote: "" },
              ])
            }
          >
            <Plus size={12} /> 添加仓库
          </button>
        </div>

        {repos.map((r, idx) => (
          <div key={idx} className="flow-card">
            <div className="flow-row" style={{ justifyContent: "space-between" }}>
              <b>仓库 #{idx + 1}</b>
              {repos.length > 1 && (
                <button
                  type="button"
                  className="btn small-btn"
                  onClick={() => setRepos((prev) => prev.filter((_, i) => i !== idx))}
                >
                  <Trash2 size={12} /> 移除
                </button>
              )}
            </div>
            <div className="flow-row">
              <input
                style={{ flex: 2 }}
                value={r.workspacePath}
                onChange={(e) => updateRepo(idx, { workspacePath: e.target.value })}
                placeholder="本地 Git 仓库绝对路径（如 /Users/.../repo-api）"
              />
              <input
                style={{ flex: 1 }}
                value={r.repositoryRef ?? ""}
                onChange={(e) => updateRepo(idx, { repositoryRef: e.target.value })}
                placeholder="仓库简称（可选）"
              />
              <input
                style={{ width: 110 }}
                value={r.targetBranch ?? ""}
                onChange={(e) => updateRepo(idx, { targetBranch: e.target.value })}
                placeholder="目标分支"
              />
            </div>
            <input
              value={r.objectiveNote ?? ""}
              onChange={(e) => updateRepo(idx, { objectiveNote: e.target.value })}
              placeholder="该仓库专属改造要点（可选）"
            />
          </div>
        ))}

        <label className="flow-row">
          <input type="checkbox" checked={submit} onChange={(e) => setSubmit(e.target.checked)} />
          <span>创建后立即提交各仓库进入执行队列</span>
        </label>
      </div>

      <div className="modal-actions">
        <button type="button" className="btn" onClick={onClose}>
          取消
        </button>
        <button
          type="button"
          className="btn primary"
          disabled={
            busy ||
            !groupTitle.trim() ||
            !objective.trim() ||
            repos.every((r) => !r.workspacePath.trim())
          }
          onClick={() => void handleSave()}
        >
          {busy ? "创建中…" : "创建多仓库任务组"}
        </button>
      </div>
    </Modal>
  );
}
