import { confirmTaskStart, taskPermissions } from "./taskPermissions";
import { compactTitle, suggestsResearch } from "./research";
import { createPortal } from "react-dom";
import { useEffect, useRef, useState } from "react";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import {
  AtSign,
  Bot,
  FolderGit2,
  GitBranch,
  Loader2,
  Play,
  SlidersHorizontal,
  Sparkles,
  X,
} from "lucide-react";
import {
  api,
  errorMessage,
  type AgentProfile,
  type CheckoutMode,
  type DeliverableKind,
  type DocSummary,
  type ExecutionTrack,
  type InteractionMode,
  type IssueSummary,
  type PermissionMode,
  type Task,
  type Todo,
  type WorkspacePreview,
} from "../../api";
import type { DelegateSeed } from "../../components/DelegateTaskGate";
import { toast } from "../../components/Toast";
import { CreateTaskGroupDialog } from "./TaskGroupsPanel";
import { WorkspaceHint, requireWorkspace, useWorkspacePreview } from "./WorkspaceHint";
import { useSettings } from "../../state/settings";
import {
  CHECKOUT_MODE_LABELS,
  INTERACTION_MODE_LABELS,
  PERMISSION_MODE_LABELS,
  TRACK_LABELS,
} from "./taskPresentation";

interface ContextPickItem {
  ref: string;
  label: string;
  badge: string;
}

interface Props {
  onCreated: (task: Task) => void;
  onOpenAdvanced: (seed: DelegateSeed) => void;
  compact?: boolean;
}

/**
 * 极速会话快轨发起框（PRD §4.2 / §5.1 / §5.2）：
 * 单框输入目标、`⌘Enter` 秒级拉起隔离会话、支持 `@` 引用待办/笔记/知识库/Jira 上下文。
 */
export function FastThreadComposer({ onCreated, onOpenAdvanced, compact }: Props) {
  const { isReady } = useSettings();
  const jiraReady = isReady("jira");
  const textareaRef = useRef<HTMLTextAreaElement>(null);

  const [objective, setObjective] = useState("");
  const [track, setTrack] = useState<ExecutionTrack>("fast_thread");
  const [intent, setIntent] = useState<"auto" | "research" | InteractionMode>("auto");
  const research = track === "fast_thread" && (intent === "research" || (intent === "auto" && suggestsResearch(objective)));
  const interactionMode: InteractionMode = intent === "plan" ? "plan" : "build";
  const [configuredMode, setConfiguredMode] = useState<PermissionMode>("supervised");
  const [selectedMode, setSelectedMode] = useState<PermissionMode>();
  const [savingMode, setSavingMode] = useState(false);
  const [checkoutMode, setCheckoutMode] = useState<CheckoutMode>("isolated_worktree");
  const [workspacePath, setWorkspacePath] = useState("");
  const workspace = useWorkspacePreview(workspacePath);
  const effectiveCheckout = !workspacePath.trim() ? "scratch_workspace"
    : research && checkoutMode === "in_place_local" ? "isolated_worktree" : checkoutMode;
  const scratch = effectiveCheckout === "scratch_workspace";
  const workflowId = research ? "research-v1" : track === "governed_workflow" ? "software-delivery-v1" : "fast-thread-v1";
  const deliverables: DeliverableKind[] = research
    ? ["summary", "test_report"]
    : scratch ? ["summary"] : ["patch", "test_report"];
  const { permissionMode, autoArchive } = taskPermissions(
    selectedMode ?? configuredMode, effectiveCheckout, deliverables, workflowId,
  );
  const [group, setGroup] = useState<WorkspacePreview>();
  const [profileId, setProfileId] = useState("");
  const [profiles, setProfiles] = useState<AgentProfile[]>([]);
  const [contextRefs, setContextRefs] = useState<ContextPickItem[]>([]);

  const [pickerOpen, setPickerOpen] = useState(false);
  const [pickerQuery, setPickerQuery] = useState("");
  const [pickerItems, setPickerItems] = useState<ContextPickItem[]>([]);
  const [pickerLoading, setPickerLoading] = useState(false);

  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let active = true;
    Promise.all([api.intelligenceGetSettings(), api.agentProfiles().catch((): AgentProfile[] => [])]).then(
      ([settings, profs]) => {
        if (!active) return;
        setProfiles(profs.filter((p) => p.enabled));
        if (settings.config.defaultWorkspacePath) {
          setWorkspacePath((prev) => prev || settings.config.defaultWorkspacePath);
        }
        const cfgCheckout = settings.config.defaultCheckoutMode;
        if (cfgCheckout === "isolated_worktree" || cfgCheckout === "in_place_local" || cfgCheckout === "scratch_workspace") {
          setCheckoutMode(cfgCheckout);
        }
        const cfgPerm = settings.config.defaultPermissionMode;
        if (cfgPerm === "auto_edit" || cfgPerm === "supervised" || cfgPerm === "auto") {
          setConfiguredMode(cfgPerm);
        }
      },
      () => {},
    );
    return () => {
      active = false;
    };
  }, []);

  useEffect(() => {
    if (!pickerOpen) return;
    let active = true;
    setPickerLoading(true);
    const q = pickerQuery.trim().toLowerCase();
    Promise.all([
      api.wsTodos().catch((): Todo[] => []),
      api.wsDocs("note").catch((): DocSummary[] => []),
      api.wsDocs("page").catch((): DocSummary[] => []),
      jiraReady && q.length >= 2 ? api.jiraPickIssues(q, null, false).catch((): IssueSummary[] => []) : Promise.resolve([] as IssueSummary[]),
    ])
      .then(([todos, notes, pages, issues]) => {
        if (!active) return;
        const results: ContextPickItem[] = [];
        for (const t of todos.filter((x) => !x.done)) {
          if (!q || t.title.toLowerCase().includes(q)) {
            results.push({ ref: `todo:${t.id}`, label: t.title || "无标题待办", badge: "待办" });
          }
          if (results.length >= 16) break;
        }
        for (const d of notes) {
          if (!q || `${d.title} ${d.excerpt}`.toLowerCase().includes(q)) {
            results.push({ ref: `doc:${d.id}`, label: d.title || "无标题笔记", badge: "笔记" });
          }
          if (results.length >= 26) break;
        }
        for (const d of pages) {
          if (!q || `${d.title} ${d.excerpt}`.toLowerCase().includes(q)) {
            results.push({ ref: `doc:${d.id}`, label: d.title || "无标题文档", badge: "知识库" });
          }
          if (results.length >= 36) break;
        }
        for (const iss of issues) {
          results.push({ ref: `jira:${iss.key}`, label: `${iss.key} · ${iss.summary}`, badge: "Jira" });
        }
        setPickerItems(results.slice(0, 24));
      })
      .finally(() => {
        if (active) setPickerLoading(false);
      });
    return () => {
      active = false;
    };
  }, [pickerOpen, pickerQuery, jiraReady]);

  const addContextRef = (item: ContextPickItem) => {
    setContextRefs((prev) => (prev.some((x) => x.ref === item.ref) ? prev : [...prev, item]));
    setPickerOpen(false);
    setPickerQuery("");
    textareaRef.current?.focus();
  };

  const removeContextRef = (ref: string) => {
    setContextRefs((prev) => prev.filter((x) => x.ref !== ref));
  };

  const pickDirectory = async () => {
    try {
      const dir = await openDialog({ directory: true, multiple: false, title: "选择执行工作区目录" });
      if (typeof dir === "string" && dir) {
        setWorkspacePath(dir);
        if (checkoutMode === "scratch_workspace") setCheckoutMode("isolated_worktree");
      }
    } catch (e) {
      setError(errorMessage(e));
    }
  };

  const saveDefaultMode = async () => {
    setSavingMode(true);
    setError(null);
    try {
      const { config } = await api.intelligenceGetSettings();
      await api.intelligenceSaveSettings({ ...config, defaultPermissionMode: permissionMode });
      setConfiguredMode(permissionMode);
      toast(`新任务默认使用「${PERMISSION_MODE_LABELS[permissionMode]}」`);
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setSavingMode(false);
    }
  };

  const submitFast = async () => {
    const text = objective.trim();
    if (!text || submitting) return;
    setSubmitting(true);
    setError(null);
    try {
      const isGoverned = track === "governed_workflow";
      requireWorkspace(workspace, effectiveCheckout);
      if (!(await confirmTaskStart(effectiveCheckout))) return;
      const task = await api.taskCreate({
        title: compactTitle(text),
        submit: true,
        spec: {
          schemaVersion: 2,
          source: { kind: "manual" },
          objective: text,
          track,
          interactionMode,
          permissionMode,
          checkoutMode: effectiveCheckout,
          workflowId,
          defaultProfileId: profileId || null,
          roleProfiles: {},
          acceptanceCriteria: [],
          contextRefs: contextRefs.map((c) => c.ref),
          approval: {
            planRequired: isGoverned || interactionMode === "plan",
            deliveryRequired: !autoArchive,
          },
          execution: {
            runtime: "local_daemon",
            workspacePath: scratch ? null : workspacePath.trim(),
            baseCommit: scratch ? null : workspace.preview?.repositories[0]?.head,
            repositoryRef: null,
            targetBranch: null,
            maxParallelNodes: isGoverned ? 2 : 1,
            maxDurationSeconds: 3600,
            maxRepairAttempts: research ? 0 : 2,
          },
          deliverables,
        },
      });
      setObjective("");
      setIntent("auto");
      setContextRefs([]);
      toast(research ? "已开始只读调研" : isGoverned ? "已启动多角色治理工作流" : "已启动快轨会话");
      onCreated(task);
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setSubmitting(false);
    }
  };

  const folderBasename = workspacePath.trim()
    ? workspacePath.replace(/[/\\]+$/, "").split(/[/\\]/).pop() || workspacePath
    : "临时沙箱";

  return (
    <div className={`fast-composer${compact ? " compact" : ""}`}>
      {contextRefs.length > 0 && (
        <div className="composer-chips">
          {contextRefs.map((item) => (
            <span key={item.ref} className="composer-chip" title={item.ref}>
              <span className="pill small">{item.badge}</span>
              <span className="ellipsis">{item.label}</span>
              <button
                type="button"
                className="chip-remove"
                aria-label={`移除引用 ${item.label}`}
                onClick={() => removeContextRef(item.ref)}
              >
                <X size={11} />
              </button>
            </span>
          ))}
        </div>
      )}

      <textarea
        ref={textareaRef}
        rows={compact ? 2 : 3}
        className="fast-composer-input"
        value={objective}
        placeholder="输入开发、审查或调研目标，按 ⌘Enter 立即在隔离工作区启动执行（输入 @ 引用待办、文档或 Jira）…"
        onChange={(e) => {
          const val = e.target.value;
          setObjective(val);
          if (val.endsWith("@") && !pickerOpen) {
            setPickerOpen(true);
            setObjective(val.slice(0, -1));
          }
          if (error) setError(null);
        }}
        onKeyDown={(e) => {
          if ((e.metaKey || e.ctrlKey) && e.key === "Enter" && !e.nativeEvent.isComposing) {
            e.preventDefault();
            void submitFast();
          }
        }}
      />

      {pickerOpen && (
        <div className="composer-picker" role="listbox" aria-label="选择上下文引用">
          <div className="composer-picker-head">
            <AtSign size={13} className="muted" />
            <input
              autoFocus
              value={pickerQuery}
              placeholder={jiraReady ? "搜索待办、笔记、知识库或 Jira 问题…" : "搜索待办、笔记或知识库文档…"}
              onChange={(e) => setPickerQuery(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Escape") {
                  e.stopPropagation();
                  setPickerOpen(false);
                } else if (e.key === "Enter" && pickerItems[0]) {
                  e.preventDefault();
                  addContextRef(pickerItems[0]);
                }
              }}
            />
            <button type="button" className="btn subtle icon" onClick={() => setPickerOpen(false)} aria-label="关闭引用选择">
              <X size={13} />
            </button>
          </div>
          <ul className="composer-picker-list">
            {pickerLoading && <li className="muted small composer-picker-empty">加载中…</li>}
            {!pickerLoading && pickerItems.length === 0 && <li className="muted small composer-picker-empty">未找到匹配的工作对象</li>}
            {pickerItems.map((item) => (
              <li key={item.ref}>
                <button type="button" className="composer-picker-row" onClick={() => addContextRef(item)}>
                  <span className="pill small">{item.badge}</span>
                  <span className="ellipsis grow">{item.label}</span>
                  <code className="muted small">{item.ref}</code>
                </button>
              </li>
            ))}
          </ul>
        </div>
      )}

      <div className="fast-composer-bar">
        <button
          type="button"
          className={`composer-pill${track === "governed_workflow" ? " active" : ""}`}
          title="切换极速会话快轨或多角色治理 DAG 工作流"
          onClick={() => {setTrack((t) => (t === "fast_thread" ? "governed_workflow" : "fast_thread"));setIntent("auto")}}
        >
          {track === "fast_thread" ? <Sparkles size={12} /> : <GitBranch size={12} />}
          {TRACK_LABELS[track]}
        </button>

        <select className="composer-select" aria-label="任务意图" value={intent}
          onChange={e=>setIntent(e.target.value as typeof intent)}>
          <option value="auto">自动 · {research?"只读调研":"构建"}</option>
          {track==="fast_thread" && <option value="research">只读调研</option>}
          <option value="build">{INTERACTION_MODE_LABELS.build}</option>
          <option value="plan">{INTERACTION_MODE_LABELS.plan}</option>
        </select>

        <select
          className="composer-select"
          aria-label="权限模式"
          title={effectiveCheckout === "in_place_local" ? "原目录仅支持逐步审批" : autoArchive ? "验收通过后自动归档，不会自动应用补丁或发布" : "交付前需确认"}
          disabled={effectiveCheckout === "in_place_local"}
          value={permissionMode}
          onChange={(e) => setSelectedMode(e.target.value as PermissionMode)}
        >
          {(Object.keys(PERMISSION_MODE_LABELS) as PermissionMode[]).map((mode) => (
            <option key={mode} value={mode}>
              {research && mode !== "supervised" ? (mode === "auto" ? "只读自动" : "自动读取") : PERMISSION_MODE_LABELS[mode]}
            </option>
          ))}
        </select>

        {!research && selectedMode && permissionMode !== configuredMode && effectiveCheckout !== "in_place_local" && (
          <button
            type="button"
            className="btn subtle small-btn"
            disabled={savingMode}
            title={`新建自主任务默认使用「${PERMISSION_MODE_LABELS[permissionMode]}」`}
            onClick={() => void saveDefaultMode()}
          >
            {savingMode ? "保存中…" : "设为默认权限"}
          </button>
        )}

        {workspacePath.trim() && (
          <select
            className="composer-select"
            aria-label="工作区隔离策略"
            value={research && checkoutMode==="in_place_local"?"isolated_worktree":checkoutMode}
            onChange={(e) => setCheckoutMode(e.target.value as CheckoutMode)}
          >
            {(Object.keys(CHECKOUT_MODE_LABELS) as CheckoutMode[]).filter(mode=>!research || mode!=="in_place_local").map((mode) => (
              <option key={mode} value={mode}>
                {CHECKOUT_MODE_LABELS[mode]}
              </option>
            ))}
          </select>
        )}

        {profiles.length > 0 && (
          <label className="composer-profile-select" title="选择执行 Agent Profile">
            <Bot size={12} className="muted" />
            <select value={profileId} aria-label="选择 Agent" onChange={(e) => setProfileId(e.target.value)}>
              <option value="">自动选择可用 Agent</option>
              {profiles.map((p) => (
                <option key={p.id} value={p.id}>
                  {p.name}
                </option>
              ))}
            </select>
          </label>
        )}

        <button
          type="button"
          className="composer-pill"
          title={workspacePath || "选择项目目录、Git 仓库或仓库子目录（未选则使用临时沙箱）"}
          onClick={() => void pickDirectory()}
        >
          <FolderGit2 size={12} />
          <span className="ellipsis" style={{ maxWidth: 110 }}>{folderBasename}</span>
        </button>

        {workspacePath && (
          <button
            type="button"
            className="btn subtle icon small-icon"
            title="清除绑定目录（改用临时沙箱）"
            aria-label="清除绑定目录"
            onClick={() => setWorkspacePath("")}
          >
            <X size={12} />
          </button>
        )}

        <button
          type="button"
          className="composer-pill"
          title="引用待办、笔记、知识库文档或 Jira 问题"
          onClick={() => setPickerOpen((v) => !v)}
        >
          <AtSign size={12} />
          引用
        </button>

        <span className="spacer" />

        <button
          type="button"
          className="btn subtle small-btn"
          title={research ? "打开构建配置，调研请直接启动" : "打开完整委托配置弹窗"}
          onClick={() =>
            onOpenAdvanced({
              objective,
              track,
              interactionMode,
              permissionMode,
              checkoutMode: effectiveCheckout,
              workspacePath,
              defaultProfileId: profileId || null,
              contextRefs: contextRefs.map((c) => c.ref),
            })
          }
        >
          <SlidersHorizontal size={13} />
          {research ? "高级构建" : "高级"}
        </button>

        <button
          type="button"
          className="btn primary small-btn"
          disabled={!objective.trim() || submitting}
          onClick={() => void submitFast()}
        >
          {submitting ? <Loader2 size={13} className="spin" /> : <Play size={13} />}
          {submitting ? "启动中…" : "启动 ⌘↵"}
        </button>
      </div>

      {!research && autoArchive && <small className="muted">可自动运行已批准的常用构建和测试。验收通过后自动归档，写回原目录和发布需确认。</small>}
      {effectiveCheckout === "in_place_local" && <small className="muted">将直接修改原目录，使用逐步审批并保留交付确认。</small>}
      {research && <small className="muted">只读调研 · {workspacePath && checkoutMode!=="scratch_workspace"?"读取已提交版本，归档后尝试回收干净副本":"空沙箱，不读取项目文件"}。自动保存回答，不生成补丁。</small>}
      <WorkspaceHint state={workspace} mode={research && checkoutMode==="in_place_local"?"isolated_worktree":checkoutMode}
        onSelect={repo => { setWorkspacePath(repo.root); setCheckoutMode("isolated_worktree"); setError(null); }}
        onGroup={setGroup} />
      {group && createPortal(<CreateTaskGroupDialog profiles={profiles} preview={group}
        seed={{ objective, track, interactionMode, permissionMode, defaultProfileId: profileId, contextRefs: contextRefs.map(c => c.ref) }}
        onClose={() => setGroup(undefined)}
        onCreated={first => {
          setGroup(undefined);
          setObjective("");
          setContextRefs([]);
          setError(null);
          onCreated(first);
        }} />, document.body)}
      {error && <div className="error-text small">{error}</div>}
    </div>
  );
}
