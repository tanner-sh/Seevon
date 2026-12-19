import "./intelligence.css";
import { useEffect, useId, useRef, useState } from "react";
import { confirm as confirmDialog, open as openDialog } from "@tauri-apps/plugin-dialog";
import { ArrowRight, ChevronDown, Link2, Loader2, Plus, SlidersHorizontal, Sparkles, X } from "lucide-react";
import {
  api,
  errorMessage,
  type AgentProfile,
  type CheckoutMode,
  type CreateTaskInput,
  type DeliverableKind,
  type ExecutionTrack,
  type InteractionMode,
  type PermissionMode,
  type WorkflowTemplate,
} from "../../api";
import { ErrorBox, Modal } from "../../components/common";
import type { DelegateSeed, DelegateTaskDialogProps } from "../../components/DelegateTaskGate";
import { toast } from "../../components/Toast";
import { WorkspaceHint, requireWorkspace, useWorkspacePreview } from "./WorkspaceHint";
import { availableDeliverables } from "./workspacePreview";
import { useNav } from "../../state/nav";
import {
  CHECKOUT_MODE_LABELS,
  DELIVERABLE_LABELS,
  INTERACTION_MODE_LABELS,
  PERMISSION_MODE_LABELS,
  TASK_QUEUE_HINT,
  TRACK_LABELS,
} from "./taskPresentation";

import { confirmTaskStart, taskPermissions } from "./taskPermissions";

export type { DelegateSeed };

const OBJECTIVE_ERROR = "请填写任务目标";
const DEFAULT_FAST_WORKFLOW = "fast-thread-v1";
const DEFAULT_GOVERNED_WORKFLOW = "software-delivery-v1";

function parseCommandLines(text: string): string[][] {
  return text
    .split("\n")
    .map((line) => line.trim())
    .filter(Boolean)
    .map((line) => line.split(/\s+/).filter(Boolean))
    .filter((parts) => parts.length > 0);
}

/** 统一“交给 Seevon 执行”委托弹窗（PRD §5.2 / TK-01：覆盖极速快轨与多角色治理工作流）。 */
export function DelegateTaskDialog({
  seed,
  draft,
  onClose,
  onSaved,
}: DelegateTaskDialogProps) {
  const { navigate } = useNav();
  const id = useId();
  const objectiveInput = useRef<HTMLTextAreaElement>(null);

  const initialTrack: ExecutionTrack =
    draft?.spec.track ??
    seed?.track ??
    (seed?.workflowId && seed.workflowId !== DEFAULT_FAST_WORKFLOW && seed.workflowId !== "code-review-v1"
      ? "governed_workflow"
      : "fast_thread");

  const initialWorkflow =
    draft?.spec.workflowId ??
    seed?.workflowId ??
    (initialTrack === "governed_workflow" ? DEFAULT_GOVERNED_WORKFLOW : DEFAULT_FAST_WORKFLOW);

  const initial = useRef({
    objective: draft?.objective ?? seed?.objective ?? "",
    title: draft?.title ?? seed?.title ?? "",
    track: initialTrack,
    interactionMode: (draft?.spec.interactionMode ?? seed?.interactionMode ?? "build") as InteractionMode,
    permissionMode: (draft?.spec.permissionMode ?? seed?.permissionMode ?? "supervised") as PermissionMode,
    checkoutMode: (draft?.spec.checkoutMode ?? seed?.checkoutMode ?? "isolated_worktree") as CheckoutMode,
    workflowId: initialWorkflow,
    defaultProfileId: draft?.spec.defaultProfileId ?? seed?.defaultProfileId ?? "",
    workspacePath: draft?.spec.execution.workspacePath ?? seed?.workspacePath ?? "",
    repositoryRef: draft?.spec.execution.repositoryRef ?? "",
    targetBranch: draft?.spec.execution.targetBranch ?? "",
    validationText: (draft?.spec.execution.validationCommands ?? []).map((cmd) => cmd.join(" ")).join("\n"),
    criteriaText: draft?.spec.acceptanceCriteria.join("\n") ?? "",
    contextRefs: draft?.spec.contextRefs ?? seed?.contextRefs ?? [],
    planRequired: draft?.spec.approval.planRequired ?? initialTrack === "governed_workflow",
    deliveryRequired: draft?.spec.approval.deliveryRequired,
    deliverables: draft?.spec.deliverables ?? (["patch", "test_report"] as DeliverableKind[]),
  });

  const deliverablesTouched = useRef(Boolean(draft));
  const planTouched = useRef(Boolean(draft));
  const permissionTouched = useRef(Boolean(draft || seed?.permissionMode));

  const [templates, setTemplates] = useState<WorkflowTemplate[] | null>(null);
  const [profiles, setProfiles] = useState<AgentProfile[]>([]);
  const [templatesError, setTemplatesError] = useState<string | null>(null);
  const [templateAttempt, setTemplateAttempt] = useState(0);

  const [objective, setObjective] = useState(initial.current.objective);
  const [title, setTitle] = useState(initial.current.title);
  const [track, setTrack] = useState<ExecutionTrack>(initial.current.track);
  const [interactionMode, setInteractionMode] = useState<InteractionMode>(initial.current.interactionMode);
  const [permissionMode, setPermissionMode] = useState<PermissionMode>(initial.current.permissionMode);
  const [checkoutMode, setCheckoutMode] = useState<CheckoutMode>(initial.current.checkoutMode);
  const [workflowId, setWorkflowId] = useState(initial.current.workflowId);
  const [defaultProfileId, setDefaultProfileId] = useState(initial.current.defaultProfileId ?? "");
  const [workspacePath, setWorkspacePath] = useState(initial.current.workspacePath);
  const workspace = useWorkspacePreview(workspacePath);
  const scratch = !workspacePath.trim() || checkoutMode === "scratch_workspace";
  const [repositoryRef, setRepositoryRef] = useState(initial.current.repositoryRef);
  const [targetBranch, setTargetBranch] = useState(initial.current.targetBranch);
  const [mapping, setMapping] = useState<Record<string,string>>(draft?.spec.roleProfiles ?? {});
  const [parallel,setParallel]=useState(draft?.spec.execution.maxParallelNodes ?? 2);
  const [allowed,setAllowed]=useState(draft?.spec.execution.allowedPaths?.join("\n") ?? "");
  const [validationText, setValidationText] = useState(initial.current.validationText);
  const [criteriaText, setCriteriaText] = useState(initial.current.criteriaText);
  const [contextRefs, setContextRefs] = useState<string[]>(initial.current.contextRefs);
  const [newContextRef, setNewContextRef] = useState("");
  const [showAdvanced, setShowAdvanced] = useState(false);
  const [planRequired, setPlanRequired] = useState(initial.current.planRequired);
  const [deliveryPreference, setDeliveryRequired] = useState(initial.current.deliveryRequired);
  const [deliverables, setDeliverables] = useState(initial.current.deliverables);
  const effectiveCheckout = scratch ? "scratch_workspace" : checkoutMode;
  const effectiveDeliverables = availableDeliverables(deliverables, scratch);
  const access = taskPermissions(permissionMode, effectiveCheckout, effectiveDeliverables, workflowId);
  const deliveryRequired = access.mustConfirm || (deliveryPreference ?? (!access.autoArchive || !!seed?.source));
  const [submitting, setSubmitting] = useState<"draft" | "queue" | null>(null);
  const [error, setError] = useState<string | null>(null);

  const objectiveInvalid = error === OBJECTIVE_ERROR;
  const source = draft?.spec.source ?? seed?.source;
  const missingTemplate = Boolean(templates?.length && !templates.some((template) => template.id === workflowId));

  const dirty =
    objective !== initial.current.objective ||
    title !== initial.current.title ||
    track !== initial.current.track ||
    interactionMode !== initial.current.interactionMode ||
    permissionMode !== initial.current.permissionMode ||
    checkoutMode !== initial.current.checkoutMode ||
    workflowId !== initial.current.workflowId ||
    defaultProfileId !== (initial.current.defaultProfileId ?? "") ||
    workspacePath !== initial.current.workspacePath ||
    repositoryRef !== initial.current.repositoryRef ||
    targetBranch !== initial.current.targetBranch ||
    validationText !== initial.current.validationText ||
    criteriaText !== initial.current.criteriaText ||
    contextRefs.join(",") !== initial.current.contextRefs.join(",") ||
    allowed !== (draft?.spec.execution.allowedPaths?.join("\n") ?? "") ||
    parallel !== (draft?.spec.execution.maxParallelNodes ?? 2) ||
    JSON.stringify(mapping)!==JSON.stringify(draft?.spec.roleProfiles ?? {}) ||
    planRequired !== initial.current.planRequired ||
    deliveryPreference !== initial.current.deliveryRequired ||
    deliverables.length !== initial.current.deliverables.length ||
    deliverables.some((kind) => !initial.current.deliverables.includes(kind));

  useEffect(() => {
    let active = true;
    setTemplatesError(null);
    Promise.all([
      api.workflowTemplates(),
      api.agentProfiles().catch((): AgentProfile[] => []),
      draft ? Promise.resolve(null) : api.intelligenceGetSettings().catch(() => null),
    ]).then(
      ([list, profs, settingsView]) => {
        if (!active) return;
        setTemplates(list);
        setProfiles(profs.filter((p) => p.enabled));
        if (settingsView && !draft) {
          const cfg = settingsView.config;
          if (seed?.workspacePath === undefined && !initial.current.workspacePath && cfg.defaultWorkspacePath) {
            initial.current.workspacePath = cfg.defaultWorkspacePath;
            setWorkspacePath(cfg.defaultWorkspacePath);
          }
          if (!seed?.checkoutMode && (cfg.defaultCheckoutMode === "isolated_worktree" || cfg.defaultCheckoutMode === "in_place_local" || cfg.defaultCheckoutMode === "scratch_workspace")) {
            initial.current.checkoutMode = cfg.defaultCheckoutMode;
            setCheckoutMode(cfg.defaultCheckoutMode);
          }
          if (!permissionTouched.current && (cfg.defaultPermissionMode === "auto_edit" || cfg.defaultPermissionMode === "supervised" || cfg.defaultPermissionMode === "auto")) {
            initial.current.permissionMode = cfg.defaultPermissionMode;
            setPermissionMode(cfg.defaultPermissionMode);
          }
        }
        if (draft) return;
        const selected = list.find((t) => t.id === initial.current.workflowId) ?? list[0];
        if (selected) {
          const tplTrack = selected.track ?? "fast_thread";
          initial.current.workflowId = selected.id;
          initial.current.track = tplTrack;
          initial.current.deliverables = selected.defaultDeliverables;
          initial.current.planRequired = tplTrack === "governed_workflow";
          setWorkflowId(selected.id);
          setTrack(tplTrack);
          if (!deliverablesTouched.current) setDeliverables(selected.defaultDeliverables);
          if (!planTouched.current) setPlanRequired(tplTrack === "governed_workflow");
        }
      },
      (e) => {
        if (active) setTemplatesError(errorMessage(e));
      },
    );
    return () => {
      active = false;
    };
  }, [draft, seed?.workspacePath, seed?.checkoutMode, seed?.permissionMode, templateAttempt]);

  const toggleDeliverable = (kind: DeliverableKind) => {
    deliverablesTouched.current = true;
    setDeliverables((prev) => (prev.includes(kind) ? prev.filter((k) => k !== kind) : [...prev, kind]));
  };

  const handleSelectWorkflow = (nextId: string) => {
    const selected = templates?.find((t) => t.id === nextId);
    if (!selected) return;
    setWorkflowId(selected.id);
    const nextTrack = selected.track ?? (selected.id === DEFAULT_FAST_WORKFLOW ? "fast_thread" : "governed_workflow");
    setTrack(nextTrack);
    setDeliverables(selected.defaultDeliverables);
    if (!planTouched.current) {
      setPlanRequired(nextTrack === "governed_workflow");
    }
  };

  const handleSelectTrack = (nextTrack: ExecutionTrack) => {
    setTrack(nextTrack);
    if (!planTouched.current) {
      setPlanRequired(nextTrack === "governed_workflow");
    }
    if (templates?.length) {
      const currentTpl = templates.find((t) => t.id === workflowId);
      if (currentTpl && (currentTpl.track ?? "fast_thread") !== nextTrack) {
        const match = templates.find((t) => (t.track ?? "fast_thread") === nextTrack);
        if (match) {
          setWorkflowId(match.id);
          if (!deliverablesTouched.current) setDeliverables(match.defaultDeliverables);
        }
      }
    }
  };

  const close = async () => {
    if (submitting) return;
    try {
      if (
        !dirty ||
        (await confirmDialog("要放弃尚未保存的任务修改吗？", {
          title: "放弃修改",
          kind: "warning",
          okLabel: "放弃",
          cancelLabel: "继续编辑",
        }))
      ) {
        onClose();
      }
    } catch (e) {
      setError(errorMessage(e));
    }
  };

  const save = async (submit: boolean) => {
    if (submitting) return;
    if (!objective.trim()) {
      setError(OBJECTIVE_ERROR);
      objectiveInput.current?.focus();
      return;
    }
    setSubmitting(submit ? "queue" : "draft");
    setError(null);
    try {
      const trimmedWorkspace = workspacePath.trim();
      if ((workflowId === "dynamic-v1" || workflowId === "compare-candidates-v1") && (!trimmedWorkspace || checkoutMode !== "isolated_worktree"))
        throw new Error("按需分工与同题多方案比较需要绑定本地仓库，并使用隔离工作区。");
      if (submit) requireWorkspace(workspace, effectiveCheckout);
      if (submit && !(await confirmTaskStart(effectiveCheckout))) return;
      const validationCommands = parseCommandLines(validationText);
      const input: CreateTaskInput = {
        title: title.trim() || null,
        submit,
        spec: {
          schemaVersion: 2,
          source: source ?? { kind: "manual" },
          objective: objective.trim(),
          track,
          interactionMode,
          permissionMode: access.permissionMode,
          checkoutMode: effectiveCheckout,
          projectId: draft?.spec.projectId ?? null,
          workflowId,
          defaultProfileId: defaultProfileId || null,
          roleProfiles: Object.fromEntries(Object.entries(mapping).filter(([,id])=>id)),
          acceptanceCriteria: criteriaText
            .split("\n")
            .map((l) => l.trim())
            .filter(Boolean),
          contextRefs,
          approval: {
            planRequired: workflowId === "dynamic-v1" || planRequired,
            deliveryRequired,
          },
          execution: {
            runtime: "local_daemon",

            maxDurationSeconds: 3600,
            maxRepairAttempts: 2,
            idleHibernateSeconds: 900,
            ...draft?.spec.execution,
            allowedPaths:allowed.split("\n").map(s=>s.trim()).filter(Boolean),
            maxParallelNodes:track==="governed_workflow"?parallel:1,
            workspacePath: scratch ? null : trimmedWorkspace,
            baseCommit: scratch || workspace.preview?.container ? null : workspace.preview?.repositories[0]?.head ?? null,
            repositoryRef: scratch ? null : repositoryRef.trim() || null,
            targetBranch: scratch ? null : targetBranch.trim() || null,
            validationCommands: validationCommands.length > 0 ? validationCommands : draft?.spec.execution.validationCommands,
          },
          deliverables: effectiveDeliverables,
          groupId: draft?.spec.groupId ?? null,
          groupTitle: draft?.spec.groupTitle ?? null,
          customNodes: draft?.spec.customNodes?.length ? draft.spec.customNodes : seed?.customNodes,
        },
      };
      const task = draft ? await api.taskUpdateDraft(draft.id, input, draft.revision) : await api.taskCreate(input);
      toast(submit ? "任务已提交并开始自主执行" : "已保存任务草稿");
      onSaved?.(task);
      onClose();
      navigate({ page: "tasks", taskId: task.id });
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setSubmitting(null);
    }
  };

  return (
    <Modal
      className="delegate-dialog"
      wide
      title={draft ? "编辑任务草稿" : "交给 Seevon 执行"}
      icon={<Sparkles size={19} strokeWidth={1.75} />}
      onClose={() => void close()}
      dirty={dirty}
      busy={Boolean(submitting)}
      notice={error && !objectiveInvalid && <ErrorBox message={error} />}
      footer={
        <div className="delegate-footer">
          <p id={`${id}-queue-hint`} className="muted small">{TASK_QUEUE_HINT}</p>
          <div className="delegate-actions">
            <button type="button" className="btn subtle footer-start" disabled={Boolean(submitting)} onClick={() => void close()}>
              取消
            </button>
            <button type="button" className="btn" disabled={Boolean(submitting)} onClick={() => void save(false)}>
              {submitting === "draft" && <Loader2 className="spin" size={14} />}
              {submitting === "draft" ? "保存中…" : draft ? "保存草稿" : "存为草稿"}
            </button>
            <button type="submit" className="btn primary" form={id} disabled={Boolean(submitting)} aria-describedby={`${id}-queue-hint`}>
              {submitting === "queue" ? "启动中…" : "立即启动执行"}
              {submitting === "queue" ? <Loader2 className="spin" size={14} /> : <ArrowRight size={15} />}
            </button>
          </div>
        </div>
      }
    >
      <form id={id} className="delegate-form" noValidate onSubmit={(e) => { e.preventDefault(); void save(true); }}>
        {source?.refTitle && (
          <div className="delegate-source" title={source.refTitle}>
            <Link2 size={15} />
            <span className="muted">关联来源</span>
            <strong className="ellipsis">{source.refTitle}</strong>
          </div>
        )}

        <div className="form-field delegate-objective">
          <label htmlFor={`${id}-objective`}>任务目标<em className="required" aria-hidden>*</em></label>
          <textarea
            ref={objectiveInput}
            id={`${id}-objective`}
            rows={4}
            required
            value={objective}
            placeholder="例如：给登录接口加上限流，并补充单元测试"
            aria-invalid={objectiveInvalid || undefined}
            aria-describedby={objectiveInvalid ? `${id}-objective-error` : undefined}
            onChange={(e) => {
              setObjective(e.target.value);
              if (objectiveInvalid) setError(null);
            }}
          />
          {objectiveInvalid && <span id={`${id}-objective-error`} className="error-text" role="alert">{error}</span>}
        </div>

        <div className="delegate-field-grid">
          <label className="form-field">
            <span>执行轨道</span>
            <select value={track} onChange={(e) => handleSelectTrack(e.target.value as ExecutionTrack)}>
              {(Object.keys(TRACK_LABELS) as ExecutionTrack[]).map((k) => (
                <option key={k} value={k}>
                  {TRACK_LABELS[k]}
                </option>
              ))}
            </select>
          </label>
          <label className="form-field">
            <span>工作流模板</span>
            <select
              value={templates?.length ? workflowId : ""}
              disabled={!templates?.length}
              onChange={(e) => handleSelectWorkflow(e.target.value)}
            >
              {!templates?.length && <option value="">{templatesError ? "模板读取失败" : templates ? "暂无可用模板" : "正在加载模板…"}</option>}
              {missingTemplate && <option value={workflowId}>{workflowId}（原模板）</option>}
              {templates?.map((template) => (
                <option key={template.id} value={template.id}>
                  {template.name}
                </option>
              ))}
            </select>
          </label>
        </div>

        <div className="delegate-field-grid">
          <label className="form-field">
            <span>标题 <small className="muted">可选</small></span>
            <input value={title} placeholder="留空则根据任务目标自动生成" onChange={(e) => setTitle(e.target.value)} />
          </label>
          <label className="form-field">
            <span>执行 Agent <small className="muted">可选</small></span>
            <select value={defaultProfileId} onChange={(e) => setDefaultProfileId(e.target.value)}>
              <option value="">自动选择本机可用 Agent</option>
              {profiles.map((p) => (
                <option key={p.id} value={p.id}>
                  {p.name}（{p.providerType}）
                </option>
              ))}
            </select>
          </label>
        </div>

        {track === "governed_workflow" && (
          <details className="delegate-details" open={workflowId === "dynamic-v1"}>
            <summary>分工与范围 · 最多 {parallel} 个并行节点</summary>
            {workflowId === "dynamic-v1" && <p className="muted small">只读规划后确认方案。限单个隔离仓库，交付前需审查及人工确认。</p>}
            <div className="delegate-field-grid">
              {Object.entries({ planner: "规划", developer: "开发", qa: "补测", reviewer: "审查" }).map(([role, label]) => (
                <label key={role} className="form-field">
                  <span>{label}</span>
                  <select value={mapping[role] ?? ""} onChange={(e) => setMapping({ ...mapping, [role]: e.target.value })}>
                    <option value="">使用默认 Agent</option>
                    {profiles.filter((p) => p.enabled).map((p) => (
                      <option key={p.id} value={p.id}>{p.name}</option>
                    ))}
                  </select>
                </label>
              ))}
              <label className="form-field">
                <span>并发上限</span>
                <select value={parallel} onChange={(e) => setParallel(Number(e.target.value))}>
                  <option value={1}>1 · 串行</option>
                  <option value={2}>2 · 并行</option>
                </select>
              </label>
              <label className="form-field">
                <span>允许写入的相对路径</span>
                <textarea rows={2} value={allowed} placeholder="每行一个目录或文件，留空沿用工作区范围" onChange={(e) => setAllowed(e.target.value)} />
              </label>
            </div>
          </details>
        )}
        <div className="form-field">
          <label htmlFor={`${id}-workspace`}>授权工作区 <small className="muted">留空则在临时隔离沙箱运行</small></label>
          <div className="row-actions">
            <input
              id={`${id}-workspace`}
              className="grow"
              value={workspacePath}
              placeholder="/path/to/repo"
              onChange={(e) => setWorkspacePath(e.target.value)}
            />
            <button
              type="button"
              className="btn"
              disabled={Boolean(submitting)}
              onClick={async () => {
                try {
                  const dir = await openDialog({ directory: true, multiple: false, title: "选择授权工作区目录" });
                  if (typeof dir === "string" && dir) {
                    setWorkspacePath(dir);
                    if (checkoutMode === "scratch_workspace") setCheckoutMode("isolated_worktree");
                  }
                } catch (e) {
                  setError(errorMessage(e));
                }
              }}
            >
              选择目录…
            </button>
          </div>
        </div>

        <WorkspaceHint state={workspace} mode={checkoutMode} onSelect={repo => {
          setWorkspacePath(repo.root);
          setCheckoutMode("isolated_worktree");
          setTargetBranch(repo.defaultBranch ?? "");
          setError(null);
        }} />

        {templatesError && <ErrorBox message={templatesError} onRetry={() => setTemplateAttempt((n) => n + 1)} />}

        <section className="delegate-options">
          <button
            type="button"
            className="delegate-disclosure"
            aria-expanded={showAdvanced}
            aria-controls={`${id}-advanced`}
            onClick={() => setShowAdvanced((v) => !v)}
          >
            <span className="delegate-disclosure-icon"><SlidersHorizontal size={15} /></span>
            <span className="delegate-disclosure-label">
              <strong>高级隔离、验收与交付策略</strong>
              <small>检出模式、权限门禁、上下文引用、GitLab 目标分支与独立验证命令</small>
            </span>
            <ChevronDown size={16} className="delegate-chevron" />
          </button>

          <div id={`${id}-advanced`} className="delegate-advanced" hidden={!showAdvanced}>
            <div className="delegate-field-grid">
              <label className="form-field">
                <span>交互模式</span>
                <select value={interactionMode} onChange={(e) => setInteractionMode(e.target.value as InteractionMode)}>
                  {(Object.keys(INTERACTION_MODE_LABELS) as InteractionMode[]).map((k) => (
                    <option key={k} value={k}>{INTERACTION_MODE_LABELS[k]}</option>
                  ))}
                </select>
              </label>
              <label className="form-field">
                <span>权限门禁</span>
                <select
                  disabled={effectiveCheckout === "in_place_local"}
                  value={access.permissionMode}
                  onChange={(e) => {
                    permissionTouched.current = true;
                    setPermissionMode(e.target.value as PermissionMode);
                  }}
                >
                  {(Object.keys(PERMISSION_MODE_LABELS) as PermissionMode[]).map((k) => (
                    <option key={k} value={k}>{PERMISSION_MODE_LABELS[k]}</option>
                  ))}
                </select>
              </label>
            </div>

            <div className="delegate-field-grid">
              <label className="form-field">
                <span>工作区检出策略</span>
                <select value={checkoutMode} onChange={(e) => setCheckoutMode(e.target.value as CheckoutMode)}>
                  {(Object.keys(CHECKOUT_MODE_LABELS) as CheckoutMode[]).map((k) => (
                    <option key={k} value={k}>{CHECKOUT_MODE_LABELS[k]}</option>
                  ))}
                </select>
              </label>
              <label className="form-field">
                <span>GitLab 项目路径 <small className="muted">用于创建 MR</small></span>
                <input
                  value={repositoryRef}
                  placeholder="例如：group/project"
                  onChange={(e) => setRepositoryRef(e.target.value)}
                />
              </label>
            </div>

            <label className="form-field">
              <span>MR 目标基线分支 <small className="muted">创建 MR 时需确认</small></span>
              <input
                value={targetBranch}
                placeholder="例如：main 或 develop"
                onChange={(e) => setTargetBranch(e.target.value)}
              />
            </label>

            <div className="form-field">
              <span>显式上下文引用 <small className="muted">例如 todo:id、doc:id、jira:KEY-1、wiki:12345</small></span>
              {contextRefs.length > 0 && (
                <div className="composer-chips">
                  {contextRefs.map((ref) => (
                    <span key={ref} className="composer-chip">
                      <code>{ref}</code>
                      <button
                        type="button"
                        className="chip-remove"
                        onClick={() => setContextRefs((prev) => prev.filter((r) => r !== ref))}
                        aria-label={`移除 ${ref}`}
                      >
                        <X size={11} />
                      </button>
                    </span>
                  ))}
                </div>
              )}
              <div className="row-actions">
                <input
                  className="grow"
                  value={newContextRef}
                  placeholder="输入引用标识后点击添加，例如 jira:PROJ-123"
                  onChange={(e) => setNewContextRef(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" && newContextRef.trim()) {
                      e.preventDefault();
                      const v = newContextRef.trim();
                      setContextRefs((prev) => (prev.includes(v) ? prev : [...prev, v]));
                      setNewContextRef("");
                    }
                  }}
                />
                <button
                  type="button"
                  className="btn"
                  disabled={!newContextRef.trim()}
                  onClick={() => {
                    const v = newContextRef.trim();
                    if (!v) return;
                    setContextRefs((prev) => (prev.includes(v) ? prev : [...prev, v]));
                    setNewContextRef("");
                  }}
                >
                  <Plus size={14} /> 添加
                </button>
              </div>
            </div>

            <label className="form-field">
              <span>独立验收命令 <small className="muted">每行一条，留空则按项目类型自动探测编译与测试命令</small></span>
              <textarea
                rows={2}
                value={validationText}
                placeholder="例如：cargo test --workspace"
                onChange={(e) => setValidationText(e.target.value)}
              />
            </label>

            <label className="form-field">
              <span>验收标准 <small className="muted">每行一条</small></span>
              <textarea rows={3} value={criteriaText} placeholder="例如：所有单元测试通过，且不改动公开接口" onChange={(e) => setCriteriaText(e.target.value)} />
            </label>

            <fieldset className="delegate-choice-group">
              <legend>审批门禁</legend>
              <div className="delegate-checks">
                <label className="checkbox small">
                  <input
                    type="checkbox"
                    disabled={workflowId==="dynamic-v1"} checked={workflowId==="dynamic-v1"||planRequired}
                    onChange={(e) => {
                      planTouched.current = true;
                      setPlanRequired(e.target.checked);
                    }}
                  />
                  执行前审批技术方案（快轨默认关闭，治理工作流默认开启）
                </label>
                <label className="checkbox small">
                  <input type="checkbox" disabled={access.mustConfirm} checked={deliveryRequired} onChange={(e) => setDeliveryRequired(e.target.checked)} />
                  交付前人工确认（关闭后自动归档本地成果，不自动应用补丁）
                </label>
              </div>
            </fieldset>

            <fieldset className="delegate-choice-group">
              <legend>期望交付物</legend>
              <div className="delegate-checks">
                {availableDeliverables(Object.keys(DELIVERABLE_LABELS) as DeliverableKind[], scratch).map((kind) => (
                  <label key={kind} className="checkbox small">
                    <input type="checkbox" checked={effectiveDeliverables.includes(kind)} onChange={() => toggleDeliverable(kind)} />
                    {DELIVERABLE_LABELS[kind]}
                  </label>
                ))}
              </div>
            </fieldset>
          </div>
        </section>
      </form>
    </Modal>
  );
}
