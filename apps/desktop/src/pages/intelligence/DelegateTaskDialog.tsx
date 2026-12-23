import "./intelligence.css";
import { useEffect, useId, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { ArrowRight, Link2, Loader2, ShieldCheck, Sparkles } from "lucide-react";
import { api, errorMessage, type AgentProfile, type IntelligenceConfig, type Task, type WorkflowTemplate, type WorkspacePreview } from "../../api";
import { ErrorBox, Modal } from "../../components/common";
import type { DelegateSeed, DelegateTaskDialogProps } from "../../components/DelegateTaskGate";
import { toast } from "../../components/Toast";
import { isAmbiguousWriteError } from "../../lib/useExternalMutation";
import { useNav, usePageActive } from "../../state/nav";
import { FastThreadComposer } from "./FastThreadComposer";
import { CreateTaskGroupDialog } from "./TaskGroupsPanel";
import { TaskLaunchOptions } from "./TaskLaunchOptions";
import { WorkspaceHint, useWorkspacePreview } from "./WorkspaceHint";
import {
  changeDirectory, chooseIntent, FAST, initialLaunch, INTENTS, resolveLaunch, REVIEW,
  unavailableAgent, type Intent, type LaunchForm,
} from "./taskLaunch";
import { confirmTaskStart } from "./taskPermissions";
import { DELIVERABLE_LABELS, PERMISSION_MODE_LABELS } from "./taskPresentation";
import { formatEffortLabel, resolveEffectiveProfile } from "./modelOptions";
import {
  ModelCombobox,
  ReasoningEffortSelect,
  useProviderModelCatalog,
} from "./ModelOptionPicker";

export type { DelegateSeed };

interface InlineTarget {
  element: HTMLDivElement | null;
  compact: boolean;
  expanded: boolean;
  expand: () => void;
}

interface Defaults {
  config: IntelligenceConfig;
  templates: WorkflowTemplate[];
}

export function DelegateTaskDialog({ seed, draft, onClose, onSaved, inline }: DelegateTaskDialogProps & { inline?: InlineTarget }) {
  const { navigate } = useNav();
  const id = useId();
  const active = usePageActive();
  // A single owner survives moves between the empty pane, list and enlarged editor.
  const [initial] = useState({ seed, draft });
  const [defaults, setDefaults] = useState<Defaults>();
  const [profiles, setProfiles] = useState<AgentProfile[]>([]);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [profileError, setProfileError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [changes, setChanges] = useState<Partial<LaunchForm>>({});
  const [advanced, setAdvanced] = useState(false);
  const [group, setGroup] = useState<WorkspacePreview>();
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState<"draft" | "start" | "directory" | "check">();
  const [uncertain, setUncertain] = useState<{ objective: string; time: number }>();
  const lock = useRef(false);
  const [candidate, setCandidate] = useState<Task>();
  const [refreshing, setRefreshing] = useState(true);
  const busy = !!saving;
  const modal = !inline || inline.expanded;
  const compact = !modal && !!inline?.compact;
  const { config, templates = [] } = defaults ?? {};
  const base = initialLaunch(initial.seed, initial.draft, config);
  const form = { ...base, ...changes };
  const workspace = useWorkspacePreview(form.path);
  const launch = resolveLaunch(form, templates, workspace.preview, initial.draft, initial.seed);
  const { input, problem, access, checkout, workflowId, outputs, intent, local, team, research, approval } = launch;
  const { spec } = input;
  const source = spec.source;
  const agentError = profileError || unavailableAgent(spec, profiles);
  const blocked = refreshing || busy || !config || !!loadError || !!uncertain || !spec.objective || !!problem;
  const startBlocked = blocked || !!agentError || launch.workspaceBlocked;
  const dirty = JSON.stringify(base) !== JSON.stringify(form);

  useEffect(() => {
    if (!active) return;
    let current = true;
    setRefreshing(true);
    setLoadError(null);
    setProfileError(null);
    Promise.all([api.intelligenceGetSettings(), api.workflowTemplates(), api.agentProfiles().catch(e => {
      if (current) setProfileError(errorMessage(e));
      return [];
    })]).then(([settings, list, agents]) => {
      if (!current) return;
      setDefaults({ config: settings.config, templates: list });
      setRefreshing(false);
      setProfiles(agents.filter(p => p.enabled));
    }, e => { if (current) { setLoadError(errorMessage(e)); setRefreshing(false); } });
    return () => { current = false; };
  }, [active, attempt]);

  useEffect(() => {
    if (active && !modal && !compact && document.activeElement === document.body) {
      inline?.element?.querySelector("textarea")?.focus();
    }
  }, [active, modal, compact, inline?.element]);

  function update(patch: Partial<LaunchForm>) {
    if (lock.current || uncertain) return;
    setChanges(prev => ({ ...prev, ...patch }));
    setError(null);
  }

  async function pickDirectory() {
    if (lock.current) return;
    lock.current = true;
    setSaving("directory");
    try {
      const dir = await openDialog({ directory: true, multiple: false, title: "选择项目目录" });
      if (typeof dir === "string" && dir && dir !== form.path) {
        setChanges(prev => ({ ...prev, ...changeDirectory(dir) }));
        setError(null);
      }
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      lock.current = false;
      setSaving(undefined);
    }
  }

  function finish(task: Task) {
    setChanges({});
    setAdvanced(false);
    setGroup(undefined);
    setUncertain(undefined);
    setCandidate(undefined);
    setError(null);
    onSaved?.(task);
    onClose();
    if (!inline) navigate({ page: "tasks", taskId: task.id });
  }

  async function save(submit: boolean) {
    if (lock.current || (submit ? startBlocked : blocked)) return;
    lock.current = true;
    setSaving(submit ? "start" : "draft");
    setError(null);
    let submittedAt: number | undefined;
    try {
      if (submit && !await confirmTaskStart(checkout, spec.execution.workspacePath)) return;
      const payload = { ...input, submit };
      submittedAt = Date.now();
      const task = await (draft ? api.taskUpdateDraft(draft.id, payload, draft.revision) : api.taskCreate(payload));
      toast(submit ? "任务已提交" : "已保存任务草稿");
      finish(task);
    } catch (e) {
      const message = errorMessage(e);
      if (submittedAt && isAmbiguousWriteError(message)) {
        setUncertain({ objective: spec.objective, time: submittedAt });
      }
      setError(message);
    } finally {
      lock.current = false;
      setSaving(undefined);
    }
  }

  async function verifySubmission() {
    if (lock.current || !uncertain) return;
    lock.current = true;
    setSaving("check");
    setCandidate(undefined);
    try {
      const matches = (await api.taskList()).filter(t => draft ? t.id === draft.id && t.revision !== draft.revision
        : t.createdAt >= uncertain.time && t.objective === uncertain.objective);
      if (matches.length) {
        setError("发现可能已保存的任务。请打开任务核对，避免重复提交。");
        setCandidate(matches[0]);
      } else {
        setUncertain(undefined);
        setError("任务列表中暂未发现本次变更。请确认任务状态后再手动提交。");
      }
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      lock.current = false;
      setSaving(undefined);
    }
  }

  const actions = <div className="delegate-actions">
    {inline?.expanded && <button type="button" className="btn subtle footer-start" disabled={busy} onClick={onClose}>收起</button>}
    <button type="button" className="btn subtle" disabled={blocked} onClick={() => void save(false)}>
      {saving === "draft" ? "保存中…" : draft ? "保存草稿" : "存为草稿"}
    </button>
    <button type="button" className="btn primary" disabled={startBlocked} aria-describedby={id} onClick={() => void save(true)}>
      {saving === "start" ? <><Loader2 size={14} className="spin" />提交中…</> : <>{launch.action} <kbd>{navigator.userAgent.includes("Mac") ? "⌘" : "Ctrl"} ↵</kbd></>}
    </button>
  </div>;

  const profile = profiles.find(p => p.id === form.profile);
  const effectiveProfile = resolveEffectiveProfile(profiles, form.profile);
  const modelCatalog = useProviderModelCatalog(
    effectiveProfile
      ? { profileId: effectiveProfile.id, providerType: effectiveProfile.providerType }
      : null,
    active && !compact && !!effectiveProfile,
  );
  const special = workflowId !== FAST && !research;
  const refs = form.refs.map(item => item.ref);
  const settings = advanced && !compact;
  const idle = compact && !dirty && !local && !agentError && !problem && !launch.workspaceBlocked;
  const mode = config && launch.missing ? "missing" : workflowId === REVIEW ? REVIEW : form.intent;
  const activeModelLabel = form.model.trim() || effectiveProfile?.model || "";
  const activeEffortLabel = formatEffortLabel(
    form.reasoningEffort.trim() || effectiveProfile?.reasoningEffort,
    modelCatalog.catalog?.reasoningEfforts,
  );
  const body = <div className={"delegate-form launch-form" + (compact ? " compact" : "") + (idle ? " idle" : "")} aria-busy={busy}>
    <fieldset className="launch-fields" disabled={busy || !!uncertain}>
      {source.kind !== "manual" && <div className="delegate-source" title={source.refTitle || source.refId || ""}>
        <Link2 size={14} />
        <span className="ellipsis">来源 · {(source.kind === "jira" || source.kind === "gitlab") && source.refId && source.refTitle && source.refId + " · "}
          {source.refTitle || source.refId || source.kind}</span>
      </div>}
      {source.kind === "todo_delegation" && <small className="muted">关联待办的备注也可能被读取。</small>}
      {source.kind === "doc_delegation" && <small className="muted">即使只选择了片段，也可能读取关联文档的其他内容。</small>}
      <FastThreadComposer form={form} update={update} compact={compact} advanced={settings}
        onStart={() => void save(true)} onDirectory={() => void pickDirectory()}
        onSettings={() => {
          if (compact) inline?.expand();
          setAdvanced(!settings);
        }} />
      <div className="launch-summary" id={id} aria-live="polite">
        <div className="flow-row">
          <label className="launch-mode">
            <ArrowRight size={14} />
            <select aria-label="执行方式" value={mode} disabled={launch.custom}
              onChange={event => update(chooseIntent(event.target.value as Intent))}>
              {config && launch.missing && <option disabled value="missing">模板不可用</option>}
              {workflowId === REVIEW && <option disabled value={REVIEW}>只读审查</option>}
              {(Object.keys(INTENTS) as Intent[]).map(key => <option key={key} value={key}>
                {key === "auto" ? (form.intent === "auto" ? "自动 · " + INTENTS[intent] : INTENTS.auto)
                  : INTENTS[key]}
              </option>)}
            </select>
          </label>
          <span className="muted small ellipsis">
            {form.profile ? profile?.name ?? "原 Agent 不可用" : effectiveProfile ? `自动 · ${effectiveProfile.name}` : "自动选择 Agent"}
            {compact && activeModelLabel ? ` · ${activeModelLabel}` : ""}
            {compact && activeEffortLabel ? ` · 思考 ${activeEffortLabel}` : ""}
          </span>
        </div>
        {!compact && !settings && effectiveProfile && (
          <div className="launch-model-bar">
            {profiles.length > 1 && (
              <label className="launch-model-item">
                <span className="muted small">Agent</span>
                <select
                  aria-label="执行 Agent"
                  value={form.profile}
                  onChange={e => update({ profile: e.target.value, model: "", reasoningEffort: "" })}
                >
                  <option value="">自动（{effectiveProfile.name}）</option>
                  {profiles.map(p => <option key={p.id} value={p.id}>{p.name}</option>)}
                </select>
              </label>
            )}
            <div className="launch-model-item launch-model-grow">
              <span className="muted small">模型</span>
              <ModelCombobox
                compact
                value={form.model}
                onChange={v => update({ model: v })}
                catalog={modelCatalog.catalog}
                loading={modelCatalog.loading}
                error={modelCatalog.error}
                onRefresh={() => void modelCatalog.refresh()}
                emptyOptionLabel={
                  effectiveProfile.model
                    ? `继承默认（${effectiveProfile.model}）`
                    : "跟随 Agent 默认"
                }
                placeholder={effectiveProfile.model || modelCatalog.catalog?.currentModel || "跟随默认"}
                ariaLabel="指定本次任务模型"
              />
            </div>
            <label className="launch-model-item">
              <span className="muted small">思考深度</span>
              <ReasoningEffortSelect
                value={form.reasoningEffort}
                onChange={v => update({ reasoningEffort: v })}
                catalog={modelCatalog.catalog}
                selectedModel={form.model || effectiveProfile.model}
                emptyOptionLabel={
                  effectiveProfile.reasoningEffort
                    ? `默认（${formatEffortLabel(effectiveProfile.reasoningEffort)}）`
                    : "默认"
                }
                ariaLabel="指定本次任务思考深度"
              />
            </label>
          </div>
        )}
        {!config && !loadError && <small className="muted">正在读取执行设置…</small>}
        {config && <>
          {special && <div>{launch.template?.name ?? workflowId}
            {team && " · 最多 " + form.parallel + " 个并发节点"}
            {launch.custom && " · 自定义 " + spec.customNodes?.length + " 个节点"}
            {team && launch.template?.steps.some(s => s.role === "reviewer") && " · 需审查"}
          </div>}
          {launch.scratch ? <span>空沙箱不读取项目文件，仅使用目标和关联资料。</span> :
            <WorkspaceHint state={workspace} mode={checkout}
              onSelect={repo => update({ ...changeDirectory(repo.root), branch: repo.defaultBranch ?? "" })}
              onGroup={inline && !research && !special ? setGroup : undefined} />}
          {local && <div role="status" className="notice warn small">
            写入立即生效，停止任务不会撤销修改。
            <button type="button" className="btn small-btn" onClick={() => update({ checkout: "isolated_worktree" })}>改用隔离副本</button>
          </div>}
          <div className="launch-policy">
            <ShieldCheck size={14} /><span>
              {research ? "只读，不生成补丁 · " : launch.needsPlan ? "批准方案后才执行 · " : ""}
              {PERMISSION_MODE_LABELS[access.permissionMode]} · {approval.deliveryRequired ? "验收后确认交付" : "验收后自动归档"}
              {" · "}{outputs.map(k => DELIVERABLE_LABELS[k]).join("、")}
            </span>
          </div>
          {launch.mr && <span className="warn-text">MR 需另行确认 · {form.project || "项目待指定"} → {form.branch || "目标分支待确认"}</span>}
          {(!!form.allowed || !!form.commands || !!form.criteria || Object.keys(spec.roleProfiles).length > 0) &&
            <span>{[form.allowed && "限制写入路径", form.commands && "指定验证命令", form.criteria && "自定义验收标准",
              Object.keys(spec.roleProfiles).length > 0 && "已指定角色"].filter(Boolean).join(" · ")}</span>}
          {problem && <div role="alert" className="notice error small">
            {problem}
            {launch.baselineChanged && <button type="button" className="btn" onClick={() => update({ baseline: launch.currentHead })}>
              采用当前提交 {launch.currentHead?.slice(0, 8)}
            </button>}
          </div>}
        </>}
      </div>
      {loadError && <ErrorBox message={loadError} compact onRetry={() => setAttempt(n => n + 1)} />}
      {config && agentError && <ErrorBox message={agentError} compact onRetry={() => setAttempt(n => n + 1)} />}
      {settings && <TaskLaunchOptions form={form} launch={launch} update={update}
        profiles={profiles} effectiveProfile={effectiveProfile} modelCatalog={modelCatalog}
        templates={templates} defaultPermission={config?.defaultPermissionMode}
        onDefault={permission => setDefaults(prev => prev && ({ ...prev, config: { ...prev.config, defaultPermissionMode: permission } }))} />}
    </fieldset>
    {error && <ErrorBox message={error} compact />}
    {uncertain && <div className="notice warn small">提交结果不明，请先核对任务列表。
      <button type="button" className="btn" disabled={busy} onClick={() => void verifySubmission()}>核对任务</button>
      {candidate && <>
        <span>《{candidate.title}》</span>
        <button type="button" className="btn" disabled={busy} onClick={() => finish(candidate)}>确认是本次任务并打开</button>
        {!draft && <button type="button" className="btn" disabled={busy} onClick={() => {
          setUncertain(undefined);
          setCandidate(undefined);
          setError(null);
        }}>是其他任务，继续编辑</button>}
      </>}
    </div>}
  </div>;

  if (group) return createPortal(<CreateTaskGroupDialog
    profiles={profiles} preview={group}
    seed={{ objective: form.objective, track: spec.track, interactionMode: spec.interactionMode,
      permissionMode: spec.permissionMode, defaultProfileId: spec.defaultProfileId, contextRefs: refs }}
    onClose={() => setGroup(undefined)} onCreated={finish} />, document.body);

  if (!modal) return inline.element && createPortal(<>{body}{actions}</>, inline.element);
  return createPortal(
    <Modal className="delegate-dialog" title={draft ? "编辑任务草稿" : "交给 Seevon 执行"}
      icon={<Sparkles size={19} strokeWidth={1.75} />} onClose={onClose} dirty={!inline && dirty}
      busy={busy} footer={actions}>
      {body}
    </Modal>, document.body,
  );
}
