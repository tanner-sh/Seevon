import { useEffect, useId, useRef, useState } from "react";
import { confirm as confirmDialog, open as openDialog } from "@tauri-apps/plugin-dialog";
import { ArrowRight, ChevronDown, Link2, Loader2, SlidersHorizontal, Sparkles } from "lucide-react";
import {
  api,
  errorMessage,
  type CreateTaskInput,
  type DeliverableKind,
  type Task,
  type TaskSource,
  type WorkflowTemplate,
} from "../../api";
import { ErrorBox, Modal } from "../../components/common";
import { toast } from "../../components/Toast";
import { useNav } from "../../state/nav";
import { TASK_QUEUE_HINT } from "./taskPresentation";

export interface DelegateSeed {
  title?: string;
  objective?: string;
  source?: TaskSource;
  workflowId?: string;
  contextRefs?: string[];
}

const DELIVERABLE_LABELS: Record<DeliverableKind, string> = {
  patch: "本地补丁 / 分支",
  test_report: "独立测试报告",
  merge_request: "GitLab MR",
  document: "知识库文档",
  summary: "执行摘要",
};
const OBJECTIVE_ERROR = "请填写任务目标";
const DEFAULT_WORKFLOW = "software-delivery-v1";

/** 统一“交给 Seevon 执行”委托弹窗（PRD §5.2 / TK-01：无需配置 Jira 即可创建自主任务）。 */
export function DelegateTaskDialog({
  seed,
  draft,
  onClose,
  onSaved,
}: {
  seed?: DelegateSeed;
  draft?: Task;
  onClose: () => void;
  onSaved?: (task: Task) => void;
}) {
  const { navigate } = useNav();
  const id = useId();
  const objectiveInput = useRef<HTMLTextAreaElement>(null);
  const initial = useRef({
    objective: draft?.objective ?? seed?.objective ?? "",
    title: draft?.title ?? seed?.title ?? "",
    workflowId: draft?.spec.workflowId ?? seed?.workflowId ?? DEFAULT_WORKFLOW,
    workspacePath: draft?.spec.execution.workspacePath ?? "",
    criteriaText: draft?.spec.acceptanceCriteria.join("\n") ?? "",
    planRequired: draft?.spec.approval.planRequired ?? true,
    deliveryRequired: draft?.spec.approval.deliveryRequired ?? true,
    deliverables: draft?.spec.deliverables ?? (["patch", "test_report"] as DeliverableKind[]),
  });
  const deliverablesTouched = useRef(false);
  const [templates, setTemplates] = useState<WorkflowTemplate[] | null>(null);
  const [templatesError, setTemplatesError] = useState<string | null>(null);
  const [templateAttempt, setTemplateAttempt] = useState(0);
  const [objective, setObjective] = useState(initial.current.objective);
  const [title, setTitle] = useState(initial.current.title);
  const [workflowId, setWorkflowId] = useState(initial.current.workflowId);
  const [workspacePath, setWorkspacePath] = useState(initial.current.workspacePath);
  const [criteriaText, setCriteriaText] = useState(initial.current.criteriaText);
  const [showAdvanced, setShowAdvanced] = useState(false);
  const [planRequired, setPlanRequired] = useState(initial.current.planRequired);
  const [deliveryRequired, setDeliveryRequired] = useState(initial.current.deliveryRequired);
  const [deliverables, setDeliverables] = useState(initial.current.deliverables);
  const [submitting, setSubmitting] = useState<"draft" | "queue" | null>(null);
  const [error, setError] = useState<string | null>(null);
  const objectiveInvalid = error === OBJECTIVE_ERROR;
  const source = draft?.spec.source ?? seed?.source;
  const missingTemplate = Boolean(templates?.length && !templates.some((template) => template.id === workflowId));
  const dirty =
    objective !== initial.current.objective ||
    title !== initial.current.title ||
    workflowId !== initial.current.workflowId ||
    workspacePath !== initial.current.workspacePath ||
    criteriaText !== initial.current.criteriaText ||
    planRequired !== initial.current.planRequired ||
    deliveryRequired !== initial.current.deliveryRequired ||
    deliverables.length !== initial.current.deliverables.length ||
    deliverables.some((kind) => !initial.current.deliverables.includes(kind));

  useEffect(() => {
    let active = true;
    setTemplatesError(null);
    api.workflowTemplates().then(
      (list) => {
        if (!active) return;
        setTemplates(list);
        if (draft) return;
        const selected = list.find((t) => t.id === (seed?.workflowId ?? DEFAULT_WORKFLOW)) ?? list[0];
        if (selected) {
          initial.current.workflowId = selected.id;
          initial.current.deliverables = selected.defaultDeliverables;
          setWorkflowId(selected.id);
          if (!deliverablesTouched.current) setDeliverables(selected.defaultDeliverables);
        }
      },
      (e) => { if (active) setTemplatesError(errorMessage(e)); },
    );
    return () => { active = false; };
  }, [draft, seed?.workflowId, templateAttempt]);

  const toggleDeliverable = (kind: DeliverableKind) => {
    deliverablesTouched.current = true;
    setDeliverables((prev) => (prev.includes(kind) ? prev.filter((k) => k !== kind) : [...prev, kind]));
  };

  const close = async () => {
    if (submitting) return;
    try {
      if (!dirty || await confirmDialog("要放弃尚未保存的任务修改吗？", { title: "放弃修改", kind: "warning", okLabel: "放弃", cancelLabel: "继续编辑" })) {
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
      const input: CreateTaskInput = {
        title: title.trim() || null,
        submit,
        spec: {
          schemaVersion: draft?.spec.schemaVersion ?? 1,
          source: source ?? { kind: "manual" },
          objective: objective.trim(),
          projectId: draft?.spec.projectId ?? null,
          workflowId,
          roleProfiles: draft?.spec.roleProfiles ?? {},
          acceptanceCriteria: criteriaText
            .split("\n")
            .map((l) => l.trim())
            .filter(Boolean),
          contextRefs: draft?.spec.contextRefs ?? seed?.contextRefs ?? [],
          approval: { planRequired, deliveryRequired },
          execution: {
            runtime: "local",
            repositoryRef: null,
            targetBranch: null,
            maxParallelNodes: 2,
            maxDurationSeconds: 3600,
            maxRepairAttempts: 2,
            ...draft?.spec.execution,
            workspacePath: workspacePath.trim() || null,
          },
          deliverables,
        },
      };
      const task = draft ? await api.taskUpdateDraft(draft.id, input, draft.revision) : await api.taskCreate(input);
      toast(submit ? "任务已加入待处理队列" : "已保存草稿");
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
              {submitting === "queue" ? "提交中…" : "加入待处理队列"}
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
            <span>标题 <small className="muted">可选</small></span>
            <input value={title} placeholder="留空则根据任务目标生成" onChange={(e) => setTitle(e.target.value)} />
          </label>
          <label className="form-field">
            <span>工作流模板</span>
            <select value={templates?.length ? workflowId : ""} disabled={!templates?.length} onChange={(e) => {
              const selected = templates?.find((template) => template.id === e.target.value);
              if (selected) {
                setWorkflowId(selected.id);
                setDeliverables(selected.defaultDeliverables);
              }
            }}>
              {!templates?.length && <option value="">{templatesError ? "模板读取失败" : templates ? "暂无可用模板" : "正在加载模板…"}</option>}
              {missingTemplate && <option value={workflowId}>{workflowId}（原模板）</option>}
              {templates?.map((template) => <option key={template.id} value={template.id}>{template.name}</option>)}
            </select>
          </label>
        </div>
        {templatesError && <ErrorBox message={templatesError} onRetry={() => setTemplateAttempt((n) => n + 1)} />}

        <section className="delegate-options">
          <button type="button" className="delegate-disclosure" aria-expanded={showAdvanced} aria-controls={`${id}-advanced`} onClick={() => setShowAdvanced((v) => !v)}>
            <span className="delegate-disclosure-icon"><SlidersHorizontal size={15} /></span>
            <span className="delegate-disclosure-label">
              <strong>高级配置</strong>
              <small>工作区、验收标准、审批与交付物</small>
            </span>
            <ChevronDown size={16} className="delegate-chevron" />
          </button>

          <div id={`${id}-advanced`} className="delegate-advanced" hidden={!showAdvanced}>
            <div className="form-field">
              <label htmlFor={`${id}-workspace`}>授权工作区 <small className="muted">本地目录</small></label>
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
                      if (typeof dir === "string" && dir) setWorkspacePath(dir);
                    } catch (e) {
                      setError(errorMessage(e));
                    }
                  }}
                >
                  选择目录…
                </button>
              </div>
            </div>
            <label className="form-field">
              <span>验收标准 <small className="muted">每行一条</small></span>
              <textarea rows={3} value={criteriaText} placeholder="例如：所有单元测试通过" onChange={(e) => setCriteriaText(e.target.value)} />
            </label>
            <fieldset className="delegate-choice-group">
              <legend>审批</legend>
              <div className="delegate-checks">
                <label className="checkbox small">
                  <input type="checkbox" checked={planRequired} onChange={(e) => setPlanRequired(e.target.checked)} />
                  执行前审批技术方案
                </label>
                <label className="checkbox small">
                  <input type="checkbox" checked={deliveryRequired} onChange={(e) => setDeliveryRequired(e.target.checked)} />
                  交付前人工审批（默认禁止自动合并保护分支）
                </label>
              </div>
            </fieldset>
            <fieldset className="delegate-choice-group">
              <legend>交付物</legend>
              <div className="delegate-checks">
                {(Object.keys(DELIVERABLE_LABELS) as DeliverableKind[]).map((kind) => (
                  <label key={kind} className="checkbox small">
                    <input type="checkbox" checked={deliverables.includes(kind)} onChange={() => toggleDeliverable(kind)} />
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
