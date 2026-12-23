import { Answer, Sources } from "./Answer";
import { answerTurn, compactTitle, isEmptyPatch, reconcileAnswer, researchFollowup } from "./research";
import { createEventReader } from "../../lib/paging";
import { Time } from "../../components/Time";
import { useCallback, useEffect, useRef, useState } from "react";
import { confirmTaskStart } from "./taskPermissions";
import { confirm as confirmDialog } from "@tauri-apps/plugin-dialog";
import {
  AlertTriangle,
  BookOpen,
  Bot,
  Check,
  CheckCircle2,
  Clock3,
  CornerDownLeft,
  ExternalLink,
  Eye,
  FileCode2,
  FolderGit2,
  GitBranch,
  GitPullRequest,
  HelpCircle,
  History,
  Link2,
  ListOrdered,
  Loader2,
  MessageSquarePlus,
  PackageCheck,
  PanelRightClose,
  PanelRightOpen,
  Pause,
  Pencil,
  Play,
  RefreshCw,
  RotateCcw,
  Send,
  ShieldAlert,
  ShieldCheck,
  Square,
  Terminal,
  Trash2,
  Undo2,
  Wrench,
  X,
  XCircle,
} from "lucide-react";
import {
  api,
  errorMessage,
  TASK_STREAM_EVENT,
  TASKS_EVENT,
  type AgentProfile,
  type Approval,
  type Artifact,
  type DiffScopeKind,
  type InteractionMode,
  type LineAnnotation,
  type PermissionMode,
  type ProposedPlan,
  type Task,
  type TaskCheckpoint,
  type TaskDiffView,
  type TaskEventEnvelope,
  type TaskStatus,
  type TaskWorkbenchView,
  type UserQuestion,
  type ValidationResult,
} from "../../api";
import { ErrorBox, Modal, Skeleton } from "../../components/common";
import { toast } from "../../components/Toast";
import { openLink } from "../../lib/links";
import { useNav } from "../../state/nav";
import { useSettings } from "../../state/settings";
import { backlinkTarget } from "../workspace/Backlinks";
import { gitlabRefTarget } from "../workspace/todoMenu";
import {
  APPROVAL_SUBJECT_LABELS,
  ARTIFACT_KIND_LABELS,
  CHECKOUT_MODE_LABELS,
  INTERACTION_MODE_LABELS,
  isValidationFresh,
  isValidationPassed,
  NODE_ATTEMPT_STATUS_LABELS,
  PERMISSION_MODE_LABELS,
  ROLE_LABELS,
  STATUS_LABEL,
  TRACK_LABELS,
} from "./taskPresentation";
import { turnSource, unresolved } from "./workflowView";
import { ArtifactPreviewModal } from "./ArtifactsPage";
import { CoordinationPanel, NodeQuestions, PlanSummary } from "./CoordinationPanel";
import { TaskStatusPill } from "./TaskStatusPill";

type InspectorTab = "sources" | "flow" | "diff" | "validation" | "workspace" | "context";

const FINISHED = new Set<TaskStatus>(["DELIVERED", "FAILED", "CANCELLED"]);
const LINK_LABEL: Record<string, string> = {
  todo: "待办",
  doc: "文档",
  jira: "Jira",
  wiki: "Wiki",
  gitlab: "GitLab",
  task: "自主任务",
};
const INSPECTOR_OPEN_KEY = "seevon.workbench.inspectorOpen";

const STRUCTURAL_EVENTS = new Set([
  "workflow.changed",
  "task.created",
  "task.draft.updated",
  "task.state.changed",
  "context.captured",
  "plan.proposed",
  "plan.created",
  "approval.requested",
  "approval.decided",
  "agent.input.requested",
  "agent.input.provided",
  "turn.started",
  "turn.queued",
  "turn.queue.updated",
  "turn.interrupted",
  "turn.completed",
  "checkpoint.captured",
  "checkpoint.reverted",
  "mode.changed",
  "profile.switched",
  "agent.failed",
  "validation.completed",
  "delivery.confirmed",
]);

type TimelineEntry =
  | { kind: "turn"; source:ReturnType<typeof turnSource>; key: string; turnSeq: number; prompt: string; profileId: string | null; at: number }
  | { kind: "steer"; key: string; message: string; annotations: LineAnnotation[]; at: number }
  | { kind: "agent"; turnId:string; key: string; itemId: string; streamKind: string; text: string; at: number }
  | { kind: "tool"; key: string; toolName: string; summary: string; ok: boolean; at: number }
  | { kind: "checkpoint"; key: string; checkpoint: TaskCheckpoint; at: number }
  | { kind: "validation"; key: string; result: ValidationResult; at: number }
  | { kind: "delivery"; key: string; artifacts: Artifact[]; candidateHash: string; at: number }
  | { kind: "notice"; key: string; tone: "neutral" | "warn" | "ok" | "error"; text: string; detail?: string; at: number };

interface UsageTelemetry {
  model?: string; contextUsed?: number; contextSize?: number;
  inputTokens: number;
  outputTokens: number;
  costUsdMicros: number;
  costUnknown: boolean;
}

type Timeline = { items: TimelineEntry[]; usage: UsageTelemetry | null };

function foldTimeline(events: TaskEventEnvelope[], previous?: Timeline): Timeline {
  const items = previous?.items.slice() ?? [];
  const prior = previous?.usage;
  let hasUsage = !!prior;
  let {model,contextUsed,contextSize}=prior??{};
  let totalInputTokens = prior?.inputTokens ?? 0;
  let totalOutputTokens = prior?.outputTokens ?? 0;
  let totalCostUsdMicros = prior?.costUsdMicros ?? 0;
  let sawCostUnknown = prior?.costUnknown ?? false;

  for (const env of events) {
    const p = env.payload ?? {};
    switch (env.type) {
      case "turn.started": {
        items.push({
          kind: "turn",
          source:turnSource(p.turn_id),
          key: env.eventId,
          turnSeq: Number(p.turn_seq ?? 1),
          prompt: String(p.prompt ?? ""),
          profileId: typeof p.profile_id === "string" ? p.profile_id : null,
          at: env.timestamp,
        });
        break;
      }
      case "turn.steered": {
        const anns = Array.isArray(p.line_annotations) ? (p.line_annotations as LineAnnotation[]) : [];
        items.push({
          kind: "steer",
          key: env.eventId,
          message: String(p.message ?? ""),
          annotations: anns,
          at: env.timestamp,
        });
        break;
      }
      case "agent.message.delta": {
        const itemId = String(p.item_id ?? env.eventId);
        const turnId=String(p.turn_id??"");
        const streamKind = String(p.stream_kind ?? "assistant");
        const delta = String(p.delta ?? "");
        if (!delta || streamKind === "reasoning") break;
        const last = items[items.length - 1];
        if (last && last.kind === "agent" && last.turnId===turnId && (last.itemId === itemId || last.streamKind === streamKind)) {
          items[items.length - 1] = { ...last, text: last.text + delta, at: env.timestamp };
        } else {
          items.push({
            kind: "agent",
            turnId,
            key: env.eventId,
            itemId,
            streamKind,
            text: delta,
            at: env.timestamp,
          });
        }
        break;
      }
      case "agent.tool.completed": {
        items.push({
          kind: "tool",
          key: env.eventId,
          toolName: String(p.tool_name ?? "tool"),
          summary: String(p.summary ?? ""),
          ok: Boolean(p.ok ?? true),
          at: env.timestamp,
        });
        break;
      }
      case "turn.completed": {
        const summary = String(p.summary ?? "").trim();
        const streamed = reconcileAnswer(items, Number(p.turn_seq), String(p.turn_id ?? ""), summary);
        if (summary && !streamed) {
          items.push({
            kind: "agent",
            turnId: String(p.turn_id ?? ""),
            key: env.eventId,
            itemId: env.eventId,
            streamKind: "assistant",
            text: summary,
            at: env.timestamp,
          });
        }
        break;
      }
      case "checkpoint.captured": {
        if (p.checkpoint && typeof p.checkpoint === "object") {
          items.push({
            kind: "checkpoint",
            key: env.eventId,
            checkpoint: p.checkpoint as TaskCheckpoint,
            at: env.timestamp,
          });
        }
        break;
      }
      case "checkpoint.reverted": {
        items.push({
          kind: "notice",
          key: env.eventId,
          tone: "warn",
          text: `已将工作区原子回退至 Turn #${String(p.turn_seq ?? "")}`,
          detail: typeof p.tree_hash === "string" ? `Tree: ${p.tree_hash.slice(0, 10)}` : undefined,
          at: env.timestamp,
        });
        break;
      }
      case "validation.completed": {
        if (p.result && typeof p.result === "object") {
          items.push({
            kind: "validation",
            key: env.eventId,
            result: p.result as ValidationResult,
            at: env.timestamp,
          });
        }
        break;
      }
      case "delivery.confirmed": {
        const arts = Array.isArray(p.artifacts) ? (p.artifacts as Artifact[]) : [];
        items.push({
          kind: "delivery",
          key: env.eventId,
          artifacts: arts,
          candidateHash: String(p.candidate_hash ?? ""),
          at: env.timestamp,
        });
        break;
      }
      case "task.state.changed": {
        const to = String(p.to ?? "") as TaskStatus;
        const reason = typeof p.reason === "string" && p.reason ? p.reason : undefined;
        const last = items.at(-1);
        if (to === "FAILED" && last?.kind === "notice" && last.tone === "error" &&
            reason && last.detail === reason) break;
        if (to === "PAUSED" || to === "CANCELLED" || to === "FAILED" || reason) {
          items.push({
            kind: "notice",
            key: env.eventId,
            tone: to === "FAILED" ? "error" : to === "PAUSED" ? "warn" : "neutral",
            text: `状态变更为「${STATUS_LABEL[to] ?? to}」`,
            detail: reason,
            at: env.timestamp,
          });
        }
        break;
      }
      case "mode.changed": {
        const im = String(p.interaction_mode ?? "build") as InteractionMode;
        const pm = String(p.permission_mode ?? "auto_edit") as PermissionMode;
        items.push({
          kind: "notice",
          key: env.eventId,
          tone: "neutral",
          text: `已切换会话模式：${INTERACTION_MODE_LABELS[im] ?? im} · ${PERMISSION_MODE_LABELS[pm] ?? pm}`,
          at: env.timestamp,
        });
        break;
      }
      case "profile.switched": {
        items.push({
          kind: "notice",
          key: env.eventId,
          tone: "neutral",
          text: `已切换执行 Agent（${String(p.profile_id ?? "")}）`,
          detail: typeof p.handoff_summary === "string" ? p.handoff_summary : undefined,
          at: env.timestamp,
        });
        break;
      }
      case "turn.interrupted": {
        items.push({
          kind: "notice",
          key: env.eventId,
          tone: "warn",
          text: "已中断当前执行轮次",
          detail: typeof p.reason === "string" ? p.reason : undefined,
          at: env.timestamp,
        });
        break;
      }
      case "agent.failed": {
        items.push({
          kind: "notice",
          key: env.eventId,
          tone: "error",
          text: "执行异常终止",
          detail: String(p.error ?? ""),
          at: env.timestamp,
        });
        break;
      }
      case "agent.usage.updated": {
        hasUsage = true;
        if(typeof p.model==="string")model=p.model;
        if(typeof p.context_used==="number")contextUsed=p.context_used;
        if(typeof p.context_size==="number")contextSize=p.context_size;
        if (typeof p.input_tokens === "number") totalInputTokens += p.input_tokens;
        if (typeof p.output_tokens === "number") totalOutputTokens += p.output_tokens;
        if (typeof p.cost_usd_micros === "number") totalCostUsdMicros += p.cost_usd_micros;
        if (p.cost_unknown) sawCostUnknown = true;
        break;
      }
      default:
        break;
    }
  }

  const usage: UsageTelemetry | null = hasUsage
    ? {
        model,contextUsed,contextSize,
        inputTokens: totalInputTokens,
        outputTokens: totalOutputTokens,
        costUsdMicros: totalCostUsdMicros,
        costUnknown: sawCostUnknown,
      }
    : null;

  return { items, usage };
}

function shortHash(hash: string | null | undefined): string {
  if (!hash) return "—";
  return hash.length > 10 ? hash.slice(0, 10) : hash;
}

interface Props {
  taskId: string;
  profiles: AgentProfile[];
  onEditDraft: (task: Task) => void;
  onDeleteTask: (task: Task) => void;
  onTaskMutated: () => void;
}

export function TaskWorkbench({ taskId, profiles, onEditDraft, onDeleteTask, onTaskMutated }: Props) {
  const { navigate } = useNav();
  const { baseUrl, isReady } = useSettings();
  const gitlabReady = isReady("gitlab");

  const [workbench, setWorkbench] = useState<TaskWorkbenchView | null>(null);
  const [{ items: timelineItems, usage }, setTimeline] = useState<Timeline>(() => foldTimeline([]));
  const [historyLimit, setHistoryLimit] = useState(150);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [acting, setActing] = useState(false);

  const [inspectorOpen, setInspectorOpen] = useState(() => {
    try {
      return localStorage.getItem(INSPECTOR_OPEN_KEY) !== "false";
    } catch {
      return true;
    }
  });
  const [selectedTab, setInspectorTab] = useState<InspectorTab>();
  const [sourceFocus,setSourceFocus]=useState("");
  const research=workbench?.task.spec.workflowId==="research-v1";
  const delivered=workbench?.task.status==="DELIVERED";
  const lastCheckpoint=workbench?.checkpoints.at(-1);
  // 三态 Diff 状态
  const [diffScope, setDiffScope] = useState<DiffScopeKind>("branch");
  const [diffTurnSeq, setDiffTurnSeq] = useState<number | null>(null);
  const [diffView, setDiffView] = useState<TaskDiffView | null>(null);
  const [diffLoading, setDiffLoading] = useState(false);
  const [diffError, setDiffError] = useState<string | null>(null);

  const [emptyCandidate, setEmptyCandidate] = useState<string>();
  const noChanges = research || (workbench?.task.spec.track === "fast_thread" && !!lastCheckpoint &&
    lastCheckpoint.treeHash === workbench.aggregate.candidateHash &&
    (emptyCandidate === lastCheckpoint.treeHash || workbench.artifacts.some(a =>
      a.candidateHash === lastCheckpoint.treeHash && (isEmptyPatch(a) || answerTurn(a) === lastCheckpoint.turnSeq))));
  const inspectorTab=selectedTab ?? (noChanges?"sources":"diff");
  const openReference=(label:string)=>{setSourceFocus(label);setInspectorOpen(true);setInspectorTab("sources")};

  // Diff 行级批注状态
  const [annotatingLine, setAnnotatingLine] = useState<{
    file: string;
    oldLine: number | null;
    newLine: number | null;
  } | null>(null);
  const [annotationDraft, setAnnotationDraft] = useState("");
  const [pendingAnnotations, setPendingAnnotations] = useState<LineAnnotation[]>([]);
  const [annotationHash,setAnnotationHash]=useState<string|null>(null);
  const [flowDraft,setFlowDraft]=useState("");
  const openFlow=()=>{setInspectorOpen(true);setInspectorTab("flow")};
  useEffect(()=>{ if(!pendingAnnotations.length)setAnnotationHash(null);
    else if(!annotationHash)setAnnotationHash(workbench?.aggregate.candidateHash ?? null);
  },[pendingAnnotations,annotationHash,workbench?.aggregate.candidateHash]);

  // 底部实时会话输入与排队追问编辑
  const [composerText, setComposerText] = useState("");
  const [editingFollowupId, setEditingFollowupId] = useState<string | null>(null);
  const [editingFollowupText, setEditingFollowupText] = useState("");

  // 内联待澄清问答 & 审批备注
  const [answers, setAnswers] = useState<Record<string, string>>({});
  const [approvalNotes, setApprovalNotes] = useState<Record<string, string>>({});

  // GitLab MR 交付弹窗与交付物回执预览弹窗
  const [mrModalOpen, setMrModalOpen] = useState(false);
  const [previewArtifact, setPreviewArtifact] = useState<Artifact | null>(null);

  const mutated = useRef(onTaskMutated);
  mutated.current = onTaskMutated;
  const viewRequest = useRef(0);
  const diffRequest = useRef(0);
  const refreshTimer = useRef<number | null>(null);
  const streamPaneRef = useRef<HTMLDivElement>(null);
  const stickToBottomRef = useRef(true);

  useEffect(() => {
    try {
      localStorage.setItem(INSPECTOR_OPEN_KEY, String(inspectorOpen));
    } catch {
      // ignore
    }
  }, [inspectorOpen]);

  const loadWorkbench = useCallback(async () => {
    const request = ++viewRequest.current;
    try {
      const view = await api.taskWorkbench(taskId);
      if (request !== viewRequest.current) return;
      setWorkbench(view);
      setError(null);
    } catch (e) {
      if (request === viewRequest.current) setError(errorMessage(e));
    }
  }, [taskId]);

  const loadDiff = useCallback(
    async (scope: DiffScopeKind = diffScope, turnSeq: number | null = diffTurnSeq) => {
      const request = ++diffRequest.current;
      setDiffLoading(true);
      setDiffError(null);
      try {
        const view = await api.taskDiff(taskId, scope, scope === "turn" ? turnSeq : null);
        if (request !== diffRequest.current) return;
        setDiffView(view);
        if (view.scope === "branch") {
          const hash = workbench?.aggregate.candidateHash;
          setEmptyCandidate(hash && view.fromRef === view.toRef && hash.startsWith(view.toRef) ? hash : undefined);
        }
      } catch (e) {
        if (request === diffRequest.current) setDiffError(errorMessage(e));
      } finally {
        if (request === diffRequest.current) setDiffLoading(false);
      }
    },
    [taskId, diffScope, diffTurnSeq, workbench?.aggregate.candidateHash],
  );

  // 切换任务时重置游标并拉取初始聚合视图 + 事件流
  useEffect(() => {
    let active = true;
    setHistoryLimit(150);
    stickToBottomRef.current = true;
    setLoading(true);
    setWorkbench(null);
    setTimeline(foldTimeline([]));
    setDiffView(null);
    setEmptyCandidate(undefined);
    setInspectorTab(undefined);
    setSourceFocus("");
    setDiffScope("branch");
    setDiffTurnSeq(null);
    setComposerText("");
    setPendingAnnotations([]);setFlowDraft("");setAnnotationHash(null);
    setAnnotatingLine(null);
    setAnswers({});

    void loadWorkbench().finally(() => { if (active) setLoading(false); });

    const reader = createEventReader(
      (after, size) => api.taskEvents(taskId, after, size),
      (page) => setTimeline(prev => foldTimeline(page, prev)),
    );
    let frame = 0;
    const refresh = () => {
      frame = 0;
      void reader.refresh().catch((e) => { if (active) setError(errorMessage(e)); });
    };
    const scheduleEvents = () => {
      if (!frame) frame = requestAnimationFrame(refresh);
    };
    const scheduleRefresh = () => {
      if (refreshTimer.current) window.clearTimeout(refreshTimer.current);
      refreshTimer.current = window.setTimeout(() => {
        refreshTimer.current = null;
        if (!active) return;
        void loadWorkbench();
        mutated.current();
      }, 120);
    };

    const unsubStream = api.subscribe<TaskEventEnvelope>(TASK_STREAM_EVENT, (env) => {
      if (!active || env?.taskId !== taskId) return;
      scheduleEvents();
      if (STRUCTURAL_EVENTS.has(env.type)) scheduleRefresh();
    });
    const unsubTasks = api.subscribe<string>(TASKS_EVENT, (changed) => {
      if (!active || (changed && changed !== taskId)) return;
      scheduleEvents();
      scheduleRefresh();
    });
    refresh();
    window.addEventListener("focus", scheduleEvents);
    const retry = window.setInterval(() => {
      if (!document.hidden) scheduleEvents();
    }, 15000);
    return () => {
      active = false;
      viewRequest.current++;
      diffRequest.current++;
      reader.close();
      window.clearInterval(retry);
      window.removeEventListener("focus", scheduleEvents);
      if (frame) cancelAnimationFrame(frame);
      if (refreshTimer.current) window.clearTimeout(refreshTimer.current);
      unsubStream();
      unsubTasks();
    };
  }, [taskId, loadWorkbench]);

  // 打开 Diff 标签页或检查点/状态变化时自动刷新 Diff
  const checkpointCount = workbench?.checkpoints.length ?? 0;
  const candidateHash = workbench?.aggregate.candidateHash ?? workbench?.latestRun?.candidateHash ?? null;
  const diffWorkspace = workbench?.latestRun?.worktreePath || workbench?.task.spec.execution.workspacePath;
  const revision = workbench?.task.revision;
  useEffect(() => {
    if (!inspectorOpen || inspectorTab !== "diff" || !diffWorkspace || research) return;
    void loadDiff(diffScope, diffTurnSeq);
    return () => { diffRequest.current++; };
  }, [inspectorOpen, inspectorTab, diffScope, diffTurnSeq, checkpointCount, candidateHash, revision, diffWorkspace, loadDiff, research]);

  // 贴底时跟随流式输出自动滚动
  useEffect(() => {
    const el = streamPaneRef.current;
    if (!el || !stickToBottomRef.current) return;
    if (delivered && noChanges) {
      const answers = el.querySelectorAll<HTMLElement>(".timeline-agent-msg");
      const last = answers[answers.length - 1];
      if (last && last.offsetHeight > el.clientHeight / 2) {
        el.scrollTop += last.getBoundingClientRect().top - el.getBoundingClientRect().top - 12;
        return;
      }
    }
    el.scrollTop = el.scrollHeight;
  }, [timelineItems, delivered, noChanges]);

  const actionPending = useRef(false);
  const runAction = async <T,>(fn: () => Promise<T>, successToast?: string): Promise<T | null> => {
    if (actionPending.current) return null;
    actionPending.current = true;
    setActing(true);
    setError(null);
    try {
      const res = await fn();
      if (successToast) toast(successToast);
      await loadWorkbench();
      onTaskMutated();
      return res;
    } catch (e) {
      await loadWorkbench();
      setError(errorMessage(e));
      return null;
    } finally {
      actionPending.current = false;
      setActing(false);
    }
  };

  const handleSteer = async (overrideMessage?: string, overrideAnnotations?: LineAnnotation[]) => {
    const msg = (overrideMessage ?? composerText).trim();
    if(delivered && workbench && msg) {
      const profile=workbench.latestRun?.activeProfileId || workbench.task.spec.defaultProfileId;
      if(!profile || !profiles.some(p=>p.id===profile && p.enabled)){
        setError("原 Agent 已停用，请新建任务选择可用的 Agent");return;
      }
      const next=await runAction(()=>api.taskCreate({title:compactTitle(msg),submit:true,
        spec:researchFollowup(workbench.task,msg,profile,workbench.latestRun?.baseCommit)}));
      if(next){setComposerText("");navigate({page:"tasks",taskId:next.id});}
      return;
    }
    if(workbench?.task.spec.track==="governed_workflow"){
      if(overrideAnnotations) {setPendingAnnotations(overrideAnnotations);setAnnotationHash(candidateHash ?? null);}
      setFlowDraft(msg);
      openFlow();
      return;
    }
    const anns = overrideAnnotations ?? pendingAnnotations;
    if (!msg && anns.length === 0) return;
    const outcome = await runAction(() =>
      api.taskSteer(taskId, msg || "请根据所附代码行批注修正实现", anns),
    );
    if (outcome) {
      if (overrideMessage === undefined) setComposerText("");
      if (overrideAnnotations === undefined) setPendingAnnotations([]);
      toast(outcome.mode === "steered" ? "已实时引导当前执行轮次" : "已加入下一轮执行队列");
    }
  };

  const handleQueueInput = async () => {
    if(workbench?.task.spec.track==="governed_workflow"){setFlowDraft(composerText);openFlow();return;}
    const msg = composerText.trim();
    if (!msg && pendingAnnotations.length === 0) return;
    const updated = await runAction(
      () => api.taskQueueInput(taskId, msg || "请根据所附代码行批注跟进修改", pendingAnnotations),
      "已加入排队追问",
    );
    if (updated) {
      setComposerText("");
      setPendingAnnotations([]);
    }
  };

  const handleRevertCheckpoint = async (cp: TaskCheckpoint) => {
    if (!workbench) return;
    const ok = await confirmDialog(
      `确定将隔离工作区原子回退到 Turn #${cp.turnSeq} 吗？之后产生的未提交文件修改将被清理，且旧验收结论会自动失效。`,
      { title: "回退工作区检查点", kind: "warning", okLabel: "确认回退", cancelLabel: "取消" },
    );
    if (!ok) return;
    await runAction(
      () => api.taskRevertCheckpoint(taskId, cp.turnSeq, workbench.task.revision),
      `已回退至 Turn #${cp.turnSeq}`,
    );
    if (inspectorOpen && inspectorTab === "diff") void loadDiff();
  };

  const openObjectLink = async (peerType: string, peerId: string) => {
    try {
      if (peerType === "doc") {
        const doc = await api.wsDoc(peerId);
        if (!doc) throw new Error("关联文档已删除或不可用");
        navigate(backlinkTarget({ itemType: "doc", id: doc.id, kind: doc.kind }));
      } else if (peerType === "todo") {
        navigate({ page: "todos", todoId: peerId });
      } else if (peerType === "jira") {
        navigate({ page: "jira", issueKey: peerId });
      } else if (peerType === "wiki") {
        navigate({ page: "wiki", wikiPage: peerId });
      } else if (peerType === "gitlab") {
        navigate(gitlabRefTarget(peerId));
      } else if (peerType === "task") {
        navigate({ page: "tasks", taskId: peerId });
      }
    } catch (e) {
      setError(errorMessage(e));
    }
  };

  if (loading && !workbench) {
    return (
      <section className="detail-pane">
        <div className="detail-body">
          <Skeleton lines={8} />
        </div>
      </section>
    );
  }

  if (!workbench) {
    return (
      <section className="detail-pane">
        <div className="detail-body">
          {error ? <ErrorBox message={error} onRetry={() => void loadWorkbench()} /> : <p className="muted">任务不存在</p>}
        </div>
      </section>
    );
  }

  const { task, aggregate, latestRun, nodeAttempts, checkpoints, queuedFollowups, approvals, latestValidation, artifacts, links, sessionLive } = workbench;
  const track = task.spec.track ?? "fast_thread";
  const interactionMode = task.spec.interactionMode ?? "build";
  const checkoutMode = latestRun?.checkoutMode ?? task.spec.checkoutMode ?? "isolated_worktree";
  const permissionMode = checkoutMode === "in_place_local" ? "supervised" : task.spec.permissionMode ?? "auto_edit";
  const activeProfileId = latestRun?.activeProfileId ?? task.spec.defaultProfileId ?? "";

  const verifiedFresh = isValidationFresh(latestValidation, candidateHash) && workbench.deliveryReady!==false;
  const openIssues=unresolved(aggregate.workflow??[]).length;
  const waitingForReview=!!openIssues||track==="governed_workflow" && isValidationFresh(latestValidation,candidateHash)&&!verifiedFresh;
  const validateBlocked=task.status==="DELIVERING" || track==="governed_workflow"&&(sessionLive||task.status!=="VERIFYING"||openIssues>0);
  const validationFailed = Boolean(latestValidation && !isValidationPassed(latestValidation));
  const pendingApprovals = approvals.filter((a) => a.status === "pending");
  const activeFollowups = queuedFollowups.filter((f) => f.status === "queued");
  const released=research && delivered && checkoutMode==="isolated_worktree" && !!latestRun && !latestRun.worktreePath;
  const hasWorkspace = !released && Boolean(latestRun?.worktreePath || task.spec.execution.workspacePath);
  const localArchive = track === "fast_thread" && !task.spec.deliverables.includes("merge_request");
  const planning = task.status === "PLANNING" || pendingApprovals.some(a => a.subjectType === "plan");
  const showDeliverableStrip = !planning && !(delivered && noChanges) && (!research || task.status === "DELIVERING" || (task.status === "VERIFYING" && !sessionLive)) && (Boolean(candidateHash) ||
    ["VERIFYING", "AWAITING_APPROVAL", "DELIVERING", "DELIVERED"].includes(task.status));
  const agentName=profiles.find(p=>p.id===activeProfileId)?.name;
  const elapsed=latestRun ? Math.max(0,Math.round((latestRun.updatedAt-latestRun.startedAt)/1000)) : 0;
  const safetyOnly=latestValidation?.checks.length===1 && latestValidation.checks[0].checkId==="symlink-safety";
  const compact=track==="fast_thread";
  const process=compact?timelineItems.filter(i=>i.kind==="tool" || (i.kind==="notice" && i.tone==="neutral")):[];
  const visible=timelineItems.filter(i=>!(i.kind==="agent" && i.streamKind==="reasoning") && (!compact ||
    !(i.kind==="tool" || (i.kind==="notice" && i.tone==="neutral") || (i.kind==="turn" && i.turnSeq===1) || (i.kind==="checkpoint" && noChanges))));
  const tools=process.filter(i=>i.kind==="tool");
  const failures=tools.filter(i=>!i.ok).length;
  const continueAnswer=delivered && !!lastCheckpoint?.summary && compact;
  const hasBlockingCard = pendingApprovals.length > 0 || aggregate.pendingQuestions.length > 0;
  const hasTopbarPrimary =
    task.status === "DRAFT" ||
    task.status === "PAUSED" ||
    task.status === "FAILED" ||
    task.status === "CANCELLED";
  const hasDeliverPrimary =
    showDeliverableStrip &&
    task.status !== "DELIVERED" &&
    !pendingApprovals.some((a) => a.subjectType === "delivery") &&
    verifiedFresh &&
    !hasBlockingCard;

  const execStageTone =
    task.status === "FAILED"
      ? "error"
      : task.status === "NEEDS_INPUT" || task.status === "AWAITING_APPROVAL"
        ? "warn"
        : task.status === "RUNNING" || task.status === "PLANNING" || task.status === "CONTEXTUALIZING"
          ? "active"
          : task.status === "DELIVERED" || task.status === "VERIFYING" || task.status === "DELIVERING" || Boolean(candidateHash)
            ? "done"
            : "";
  const execStageText =
    task.status === "DELIVERED" || task.status === "VERIFYING" || task.status === "DELIVERING"
      ? "执行已完成"
      : `执行：${STATUS_LABEL[task.status]}`;

  const verifyStageTone = latestValidation
    ? verifiedFresh
      ? safetyOnly
        ? "info"
        : "done"
      : validationFailed
        ? "error"
        : "warn"
    : task.status === "VERIFYING"
      ? "active"
      : candidateHash
        ? "info"
        : "";
  const verifyStageText = latestValidation
    ? verifiedFresh
      ? safetyOnly
        ? `仅安全检查（未测） · ${shortHash(candidateHash)}`
        : `验收通过 · ${shortHash(candidateHash)}`
      : validationFailed
        ? "验收未通过"
        : waitingForReview
          ? "审查待复核"
          : "候选待重验"
    : task.status === "VERIFYING"
      ? "验收中…"
      : candidateHash
        ? `待验收 · ${shortHash(candidateHash)}`
        : "未验收";

  const deliverStageTone =
    task.status === "DELIVERED"
      ? "done"
      : task.status === "DELIVERING"
        ? "active"
        : pendingApprovals.some((a) => a.subjectType === "delivery")
          ? "warn"
          : "";
  const deliverStageText =
    task.status === "DELIVERED"
      ? `已交付 · ${artifacts.length} 项`
      : task.status === "DELIVERING"
        ? "交付中…"
        : pendingApprovals.some((a) => a.subjectType === "delivery")
          ? "待确认交付"
          : "未交付";

  const applyPatchToLocal = async () => {
    const targetDir = task.spec.execution.workspacePath || "原本地仓库";
    const confirmed = await confirmDialog(
      `确定将当前已验真补丁应用到「${targetDir}」吗？\n改动会写入原工作区文件（可通过 git 还原）；请确认原仓库无冲突的未提交修改。`,
      { title: "应用补丁到本机仓库", kind: "warning", okLabel: "确认应用", cancelLabel: "取消" },
    );
    if (!confirmed) return;
    await runAction(() => api.taskApplyPatch(task.id), "已将验真补丁应用到本地仓库");
  };

  return (
    <section className="workbench-shell">
      {/* 顶部任务状态与三阶段进度条（执行 → 独立验收 → 交付归档） */}
      <header className="workbench-topbar">
        <div className="workbench-topbar-main">
          <div className="workbench-title-group">
            <h1 className="ellipsis" title={task.title}>{task.title}</h1>
            <TaskStatusPill status={task.status} />
            {sessionLive && (
              <span className="tone-chip ok" title="底层 Agent 有状态会话进程在线">
                ● 会话在线
              </span>
            )}
            <span className="pill small">{research ? "只读调研" : TRACK_LABELS[track]}</span>
            <span className="pill small">{released ? "副本已回收" : CHECKOUT_MODE_LABELS[checkoutMode]}</span>
            {!research && !delivered && (
              <button type="button" className="btn small-btn" onClick={openFlow}>
                <GitBranch size={13} />{track === "governed_workflow" ? "节点与分工" : "升级分工"}
              </button>
            )}
          </div>

          <div className="row-actions">
            {task.status === "DRAFT" && (
              <button type="button" className="btn primary small-btn" disabled={acting} onClick={() => onEditDraft(task)}>
                <Pencil size={13} /> 编辑草稿
              </button>
            )}

            {track === "fast_thread" && (task.status === "RUNNING" || task.status === "PLANNING") && (sessionLive || aggregate.activeTurnId) && (
              <button
                type="button"
                className="btn small-btn"
                disabled={acting}
                title="中断当前轮次但保留隔离工作区与会话状态"
                onClick={() => void runAction(() => api.taskInterrupt(task.id, "用户手动中断当前轮次"), "已中断当前轮次")}
              >
                <Square size={12} /> 中断本轮
              </button>
            )}

            {["RUNNING", "PLANNING", "CONTEXTUALIZING", "VERIFYING", "AWAITING_APPROVAL", "NEEDS_INPUT"].includes(task.status) && !pendingApprovals.length && sessionLive && (
              <button
                type="button"
                className="btn small-btn"
                disabled={acting}
                onClick={() => void runAction(() => api.taskPause(task.id, task.revision), "已暂停任务")}
              >
                <Pause size={13} /> 暂停
              </button>
            )}

            {task.status === "PAUSED" && (
              <button
                type="button"
                className={`btn${hasBlockingCard ? "" : " primary"} small-btn`}
                disabled={acting || sessionLive}
                onClick={() => void runAction(() => api.taskResume(task.id, task.revision), "已恢复执行")}
              >
                <Play size={13} /> 恢复执行
              </button>
            )}

            {(task.status === "FAILED" || task.status === "CANCELLED") && (
              <button
                type="button"
                className={`btn${hasBlockingCard ? "" : " primary"} small-btn`}
                disabled={acting}
                onClick={async () => {
                  if (await confirmTaskStart(checkoutMode, task.spec.execution.workspacePath)) {
                    void runAction(() => api.taskRetry(task.id, task.revision), "已重新启动任务");
                  }
                }}
              >
                <RotateCcw size={13} /> 重试
              </button>
            )}

            {!FINISHED.has(task.status) && task.status !== "CANCELLING" && task.status !== "DRAFT" && (
              <button
                type="button"
                className="btn subtle small-btn"
                disabled={acting}
                onClick={() => void runAction(() => api.taskCancel(task.id, task.revision), "正在取消任务")}
              >
                <XCircle size={13} /> 取消
              </button>
            )}

            {hasWorkspace && !research && (
              <button
                type="button"
                className="btn subtle icon"
                title="在系统终端中打开此隔离工作区进行人工接管"
                aria-label="在终端打开工作区"
                disabled={acting}
                onClick={() => void runAction(() => api.taskOpenTerminal(task.id), "已在系统终端打开工作区")}
              >
                <Terminal size={15} />
              </button>
            )}

            <button
              type="button"
              className="btn subtle icon"
              title={inspectorOpen ? "收起右侧检查器" : "展开右侧检查器（Diff / 独立验收 / 工作区）"}
              aria-label={inspectorOpen ? "收起右侧检查器" : "展开右侧检查器"}
              onClick={() => setInspectorOpen((v) => !v)}
            >
              {inspectorOpen ? <PanelRightClose size={15} /> : <PanelRightOpen size={15} />}
            </button>

            <button
              type="button"
              className="btn subtle icon"
              title="删除任务"
              aria-label="删除任务"
              disabled={acting}
              onClick={() => onDeleteTask(task)}
            >
              <Trash2 size={15} />
            </button>
          </div>
        </div>

        {/* 三阶段状态条：清晰区分执行结束、平台独立验收通过与交付归档 */}
        <div className="workbench-stage-bar" aria-label="任务阶段进度">
          <span className={`workbench-stage-step ${execStageTone}`}>1. {execStageText}</span>
          <span className="workbench-stage-sep" aria-hidden>→</span>
          <button
            type="button"
            className={`workbench-stage-step ${verifyStageTone}`}
            title={latestValidation ? `查看平台独立验收报告（候选 ${candidateHash ?? "—"}）` : "打开独立验收面板"}
            onClick={() => {
              setInspectorOpen(true);
              setInspectorTab("validation");
            }}
          >
            {verifyStageTone === "done" ? <ShieldCheck size={12} /> : verifyStageTone === "error" ? <ShieldAlert size={12} /> : <Clock3 size={12} />}
            2. {verifyStageText}
          </button>
          <span className="workbench-stage-sep" aria-hidden>→</span>
          <button
            type="button"
            className={`workbench-stage-step ${deliverStageTone}`}
            title="查看交付物与回执证据"
            onClick={() => {
              setInspectorOpen(true);
              setInspectorTab("context");
            }}
          >
            <PackageCheck size={12} />
            3. {deliverStageText}
          </button>
        </div>

        {/* 一键交付动作条（严格受平台独立验收门禁保护） */}
        {showDeliverableStrip && (
          <div className="workbench-deliver-bar">
            <span className="muted small">
              {openIssues ? (
                <button type="button" className="btn small-btn" onClick={openFlow}>{openIssues} 项意见待复核</button>
              ) : waitingForReview ? (
                "独立验收已通过，审查尚未放行"
              ) : verifiedFresh ? (
                noChanges
                  ? "无代码变更，可归档回答与验收报告"
                  : safetyOnly
                    ? "仅完成工作区安全检查，未运行构建或测试"
                    : "必检项通过，请核对变更与验收报告"
              ) : (
                "交付前须先通过针对当前候选版本的平台独立验收"
              )}
            </span>
            <span className="spacer" />
            <button
              type="button"
              className="btn small-btn"
              disabled={acting || !hasWorkspace || validateBlocked}
              onClick={() =>
                void runAction(async () => {
                  const res = await api.taskValidate(task.id);
                  setInspectorOpen(true);
                  setInspectorTab("validation");
                  return res;
                }, "已完成独立验收检查")
              }
            >
              <ShieldCheck size={13} /> 运行独立验收
            </button>
            {!noChanges && checkoutMode !== "scratch_workspace" && task.spec.execution.workspacePath && (
              <button
                type="button"
                className="btn small-btn"
                disabled={acting || !verifiedFresh}
                title={!verifiedFresh ? "需先通过平台独立验收" : "将已验真补丁安全应用回原仓库"}
                onClick={() => void applyPatchToLocal()}
              >
                <FileCode2 size={13} /> 应用补丁到本机
              </button>
            )}
            <button
              type="button"
              className="btn small-btn"
              disabled={acting || !verifiedFresh}
              title={!verifiedFresh ? "需先通过平台独立验收" : "将执行成果沉淀为本地知识库页面"}
              onClick={() =>
                void runAction(
                  () => api.taskLandDeliverables(task.id, { deliverables: ["document", "summary"], completeTask: false }),
                  "已生成并关联知识库文档",
                )
              }
            >
              <BookOpen size={13} /> 沉淀知识库
            </button>
            {!noChanges && gitlabReady && checkoutMode !== "scratch_workspace" && task.spec.execution.workspacePath && (
              <button
                type="button"
                className="btn small-btn"
                disabled={acting || !verifiedFresh}
                title={!verifiedFresh ? "需先通过平台独立验收" : "推送候选分支并幂等创建 GitLab Merge Request（禁止自动合并）"}
                onClick={() => setMrModalOpen(true)}
              >
                <GitPullRequest size={13} /> 创建 MR…
              </button>
            )}
            {task.status === "DELIVERING" && (
              <button
                type="button"
                className="btn small-btn"
                disabled={acting}
                title="仅在交付中断时使用。恢复后请核对目标状态和回执，不会自动重试"
                onClick={() =>
                  void runAction(() => api.taskRecoverDelivery(task.id), "已恢复为待核实，请核对交付回执")
                }
              >
                <RefreshCw size={13} /> 恢复到待核实
              </button>
            )}
            {task.status !== "DELIVERED" && !pendingApprovals.some((a) => a.subjectType === "delivery") && (
              <button
                type="button"
                className={`btn${hasDeliverPrimary ? " primary" : ""} small-btn`}
                disabled={acting || !verifiedFresh}
                title={!verifiedFresh ? "未通过当前候选版本的平台独立验收前不可标记交付" : "生成全部约定交付物并完成任务"}
                onClick={() =>
                  void runAction(
                    () => api.taskLandDeliverables(task.id, { completeTask: true, syncJiraComment: false }),
                    "已完成全部交付物归档",
                  )
                }
              >
                <PackageCheck size={13} /> 确认完成交付
              </button>
            )}
          </div>
        )}
      </header>

      {error && (
        <div className="workbench-error">
          <ErrorBox message={error} compact />
        </div>
      )}

      <div className={`workbench-columns${inspectorOpen ? " with-inspector" : ""}`}>
        {/* 中栏：流式执行时间线 + 内联卡片 + 底部实时引导输入器 */}
        <div className="workbench-center">
          <div
            ref={streamPaneRef}
            className="workbench-timeline"
            onScroll={(e) => {
              const el = e.currentTarget;
              stickToBottomRef.current = el.scrollHeight - el.scrollTop - el.clientHeight < 48;
            }}
          >
            {/* 任务初始目标卡片 */}
            <div className="timeline-objective-card">
              <div className="timeline-card-head">
                <span className="pill small">任务目标</span>
                <span className="muted small">
                  {agentName || "自动选择 Agent"} · 创建于 <Time value={task.createdAt} />
                </span>
              </div>
              <p className="pre-wrap timeline-objective-text">{task.objective}</p>
              <div className="answer-meta muted small">
                {(usage?.model || task.spec.model) && <span>{usage?.model || task.spec.model}</span>}
                {task.spec.reasoningEffort && <span>思考深度 {task.spec.reasoningEffort}</span>}
                {elapsed>0 && !sessionLive && <span>执行 {elapsed} 秒</span>}
                {usage?.contextUsed!=null && <span>上下文 {usage.contextUsed.toLocaleString()}{usage.contextSize ? " / "+usage.contextSize.toLocaleString() : ""} tokens</span>}
                {usage && usage.inputTokens+usage.outputTokens>0 && <span>用量 {(usage.inputTokens+usage.outputTokens).toLocaleString()} tokens</span>}
                {delivered && !usage?.inputTokens && !usage?.outputTokens && <span>未报告计费用量</span>}
                {delivered && !!usage?.costUsdMicros && <span>费用 ${(usage.costUsdMicros / 1_000_000).toFixed(4)}{usage.costUnknown && "（部分未知）"}</span>}
              </div>
              {task.spec.acceptanceCriteria.length > 0 && (
                <ul className="muted small task-bullets">
                  {task.spec.acceptanceCriteria.map((c, idx) => (
                    <li key={idx}>{c}</li>
                  ))}
                </ul>
              )}
            </div>

            {!!process.length && <details className="task-process small">
              <summary>执行过程{tools.length > 0 && <> · {tools.length} 次工具调用</>} {failures>0 && <span className="warn-text"> · {failures} 次失败</span>}</summary>
              {process.map(i=>i.kind==="tool" ? <div key={i.key} className={i.ok?"muted":"error-text"}>
                {i.ok?"完成":"失败"} · {i.toolName==="acp_tool"?"工具调用":i.summary || i.toolName}
              </div>:i.kind==="notice"?<div className="muted" key={i.key}>{i.detail||i.text}</div>:null)}
            </details>}
            {visible.length > historyLimit && (
              <button className="btn subtle small-btn" onClick={() => {
                const pane = streamPaneRef.current;
                const height = pane?.scrollHeight ?? 0;
                setHistoryLimit(limit => limit + 150);
                requestAnimationFrame(() => { if (pane) pane.scrollTop += pane.scrollHeight - height; });
              }}>加载更早记录（还有 {visible.length - historyLimit} 条）</button>
            )}
            {visible.slice(-historyLimit).map((item) => {
              switch (item.kind) {
                case "turn":
                  return (
                    <div key={item.key} className="timeline-turn">
                      <div className="timeline-turn-head">
                        <span className="tone-chip info" id={item.source?"node-turn-"+item.source.attempt:undefined}>{item.source?item.source.node+" · "+item.source.attempt.slice(0,8):"Turn #"+item.turnSeq}</span>
                        {item.profileId && <span className="muted small">{profiles.find(p=>p.id===item.profileId)?.name||"Agent"}</span>}
                        <span className="spacer" />
                        <span className="muted small"><Time value={item.at} /></span>
                      </div>
                      {item.prompt && <div className="timeline-user-prompt pre-wrap">{item.prompt}</div>}
                    </div>
                  );
                case "steer":
                  return (
                    <div key={item.key} className="timeline-steer">
                      <div className="timeline-turn-head">
                        <span className="tone-chip warn">实时引导 (Steer)</span>
                        <span className="spacer" />
                        <span className="muted small"><Time value={item.at} /></span>
                      </div>
                      <div className="pre-wrap">{item.message}</div>
                      {item.annotations.length > 0 && (
                        <div className="composer-chips">
                          {item.annotations.map((ann, idx) => (
                            <span key={idx} className="composer-chip">
                              <code>{ann.file}:{ann.newLine ?? ann.oldLine ?? 1}</code>
                              <span>{ann.comment}</span>
                            </span>
                          ))}
                        </div>
                      )}
                    </div>
                  );
                case "agent":
                  return (
                    <div key={item.key} className="timeline-agent-msg">
                      <div className="timeline-agent-avatar"><Bot size={14} /></div>
                      <div className="timeline-agent-body">{turnSource(item.turnId)&&<strong>{turnSource(item.turnId)?.node} · </strong>}
                        <Answer title={task.title} taskId={task.id} text={item.text} complete={!sessionLive} onReference={lastCheckpoint?.summary.trim()===item.text.trim()?openReference:undefined}/>
                      </div>
                    </div>
                  );
                case "tool":
                  return (
                    <div key={item.key} className={`timeline-tool${item.ok ? "" : " failed"}`}>
                      <Wrench size={12} className="muted" />
                      <code>{item.toolName}</code>
                      <span className="ellipsis grow muted small">{item.summary}</span>
                      <span className={`tone-chip ${item.ok ? "ok" : "error"}`}>{item.ok ? "完成" : "失败"}</span>
                    </div>
                  );
                case "checkpoint": {
                  const cp = item.checkpoint;
                  return (
                    <div key={item.key} className="timeline-checkpoint">
                      <History size={13} className="muted" />
                      <span className="small">
                        <strong>检查点 #{cp.turnSeq}</strong> · 改动 {cp.filesChanged} 个文件 · <code>{shortHash(cp.treeHash)}</code>
                      </span>
                      <span className="spacer" />
                      <button
                        type="button"
                        className="btn subtle small-btn"
                        disabled={acting}
                        onClick={() => {
                          setInspectorOpen(true);
                          setInspectorTab("diff");
                          setDiffScope("turn");
                          setDiffTurnSeq(cp.turnSeq);
                        }}
                      >
                        查看此轮 Diff
                      </button>
                      <button
                        type="button"
                        className="btn small-btn"
                        disabled={acting}
                        onClick={() => void handleRevertCheckpoint(cp)}
                      >
                        <Undo2 size={12} /> 回退到此轮
                      </button>
                    </div>
                  );
                }
                case "validation": {
                  const passed = isValidationPassed(item.result);
                  const passedCount = item.result.checks.filter((c) => c.passed).length;
                  return (
                    <div key={item.key} className={`timeline-validation ${passed ? "ok" : "error"}`}>
                      {passed ? <ShieldCheck size={15} /> : <ShieldAlert size={15} />}
                      <div className="grow">
                        <div>
                          <strong>{item.result.checks.length===1 && item.result.checks[0].checkId==="symlink-safety"?"工作区安全检查":"必检项"}{passed ? "通过" : "未通过"}</strong>{" "}
                          <span className="muted small">
                            （{passedCount}/{item.result.checks.length} 项通过 · 候选 <code>{shortHash(item.result.candidateHash)}</code>）
                          </span>
                        </div>
                      </div>
                      <button
                        type="button"
                        className="btn subtle small-btn"
                        onClick={() => {
                          setInspectorOpen(true);
                          setInspectorTab("validation");
                        }}
                      >
                        查看报告
                      </button>
                    </div>
                  );
                }
                case "delivery":
                  return (
                    <div key={item.key} className="timeline-validation ok">
                      <PackageCheck size={15} />
                      <div className="grow">
                        <strong>已归档 {item.artifacts.length} 项交付物</strong>{" "}
                        <span className="muted small">
                          {item.artifacts.map((a) => isEmptyPatch(a) ? "空补丁（历史）" : answerTurn(a) ? "分析报告" : ARTIFACT_KIND_LABELS[a.kind] ?? a.kind).join("、")}
                        </span>
                      </div>
                      <button
                        type="button"
                        className="btn subtle small-btn"
                        onClick={() => {
                          setInspectorOpen(true);
                          setInspectorTab("context");
                        }}
                      >
                        查看交付物
                      </button>
                    </div>
                  );
                case "notice":
                  return (
                    <div key={item.key} className={`timeline-notice tone-${item.tone}`}>
                      <span>{item.text}</span>
                      {item.detail && <span className="muted small pre-wrap">{item.detail}</span>}
                    </div>
                  );
              }
            })}

            {(task.status === "RUNNING" || task.status === "PLANNING" || task.status === "CONTEXTUALIZING" || task.status === "VERIFYING") && (
              <div className="timeline-live-indicator muted small">
                <Loader2 size={13} className="spin" />
                <span>
                  {task.status === "VERIFYING"
                    ? "正在独立核对工作区和验收条件…"
                    : task.status === "PLANNING" ? "正在生成方案，等待确认前不会实施改动。"
                    : checkoutMode === "in_place_local" ? "正在原目录执行，文件修改立即生效。"
                    : "Agent 正在隔离工作区执行中，你可以随时输入补充指令实时引导或排队追问…"}
                </span>
              </div>
            )}

            {track==="governed_workflow" && <PlanSummary view={workbench} openFlow={openFlow} />}
            {/* 内联：待人工审批卡片（方案 / 高危工具 / Worktree Hook / 交付确认） */}
            {pendingApprovals.map((approval) => (
              <InlineApprovalCard
                key={approval.id}
                approval={approval}
                plan={approval.subjectType === "plan" && compact ? aggregate.proposedPlan : null}
                localArchive={localArchive}
                canAllowSession={approval.subjectType === "tool_permission" && task.spec.permissionMode === "auto" && task.spec.checkoutMode !== "in_place_local"}
                note={approvalNotes[approval.id] ?? ""}
                onNoteChange={(val) => setApprovalNotes((prev) => ({ ...prev, [approval.id]: val }))}
                acting={acting}
                onDecide={(approved, allowForSession = false) =>
                  approved && localArchive && approval.subjectType==="delivery" ? void runAction(async()=>{
                    const note=approvalNotes[approval.id]?.trim();
                    await api.taskDecideApproval(task.id,approval.id,true,note || null,approval.subjectVersion,task.revision);
                    return api.taskLandDeliverables(task.id,{completeTask:true,syncJiraComment:false});
                  },"已确认并归档") : void runAction(
                    () =>
                      api.taskDecideApproval(
                        task.id,
                        approval.id,
                        approved,
                        approvalNotes[approval.id]?.trim() || null,
                        approval.subjectVersion,
                        approval.subjectType === "plan" ? task.revision : null,
                        allowForSession,
                      ),
                    approved ? (allowForSession ? "已在本会话自动放行此类命令" : "已批准并恢复执行") : "已驳回审批请求",
                  )
                }
              />
            ))}

            {/* 内联：NEEDS_INPUT 结构化澄清问答卡片 */}
            <NodeQuestions key={task.id} view={workbench} run={op=>runAction(()=>api.taskCoordinate(task.id,op))} busy={acting}/>
            {aggregate.pendingQuestions.length > 0 && (
              <InlineQuestionsCard
                questions={aggregate.pendingQuestions}
                answers={answers}
                onAnswerChange={(qid, val) => setAnswers((prev) => ({ ...prev, [qid]: val }))}
                acting={acting}
                onSubmit={() =>
                  void runAction(async () => {
                    const payload =
                      Object.keys(answers).length > 0 ? answers : { default: "请按稳妥默认方案继续执行" };
                    const res = await api.taskProvideInput(task.id, payload, task.revision);
                    setAnswers({});
                    return res;
                  }, "已提交澄清信息，任务继续执行")
                }
              />
            )}
          </div>

          {/* 底部常驻：排队追问托盘 + Diff 行批注托盘 + 实时引导/跨 Agent 切换输入栏 */}
          {((!FINISHED.has(task.status) && !["DRAFT","CANCELLING","DELIVERING"].includes(task.status) && !planning) || continueAnswer) && <footer className="workbench-composer">
            {continueAnswer && <div className="small muted">追问会将上轮问答带入新的只读任务，保留原交付记录。</div>}
            {activeFollowups.length > 0 && (
              <div className="followup-tray">
                <div className="followup-tray-title muted small">
                  <ListOrdered size={12} /> 排队中的下一轮追问（{activeFollowups.length}）
                </div>
                {activeFollowups.map((f) => (
                  <div key={f.id} className="followup-item">
                    <span className="pill small">#{f.seq}</span>
                    {editingFollowupId === f.id ? (
                      <>
                        <input
                          className="grow"
                          value={editingFollowupText}
                          onChange={(e) => setEditingFollowupText(e.target.value)}
                          onKeyDown={(e) => {
                            if (e.key === "Enter" && editingFollowupText.trim()) {
                              e.preventDefault();
                              void runAction(
                                () => api.taskQueueUpdate(task.id, f.id, editingFollowupText.trim(), f.lineAnnotations),
                                "已更新排队追问",
                              ).then(() => setEditingFollowupId(null));
                            } else if (e.key === "Escape") {
                              setEditingFollowupId(null);
                            }
                          }}
                        />
                        <button
                          type="button"
                          className="btn primary small-btn"
                          disabled={acting || !editingFollowupText.trim()}
                          onClick={() =>
                            void runAction(
                              () => api.taskQueueUpdate(task.id, f.id, editingFollowupText.trim(), f.lineAnnotations),
                              "已更新排队追问",
                            ).then(() => setEditingFollowupId(null))
                          }
                        >
                          保存
                        </button>
                        <button type="button" className="btn subtle small-btn" onClick={() => setEditingFollowupId(null)}>
                          取消
                        </button>
                      </>
                    ) : (
                      <>
                        <span className="ellipsis grow small">{f.message}</span>
                        {f.lineAnnotations.length > 0 && (
                          <span className="muted small">+{f.lineAnnotations.length} 处代码批注</span>
                        )}
                        <button
                          type="button"
                          className="btn subtle icon small-icon"
                          title="编辑此条排队追问"
                          aria-label="编辑此条排队追问"
                          onClick={() => {
                            setEditingFollowupId(f.id);
                            setEditingFollowupText(f.message);
                          }}
                        >
                          <Pencil size={12} />
                        </button>
                        <button
                          type="button"
                          className="btn subtle icon small-icon"
                          title="移除此条排队追问"
                          aria-label="移除此条排队追问"
                          onClick={() => void runAction(() => api.taskQueueRemove(task.id, f.id), "已移除排队追问")}
                        >
                          <X size={12} />
                        </button>
                      </>
                    )}
                  </div>
                ))}
              </div>
            )}

            {pendingAnnotations.length > 0 && (
              <div className="composer-chips">
                {pendingAnnotations.map((ann, idx) => (
                  <span key={`${ann.file}-${ann.newLine}-${idx}`} className="composer-chip">
                    <code>{ann.file}:L{ann.newLine ?? ann.oldLine ?? 1}</code>
                    <span className="ellipsis">{ann.comment}</span>
                    <button
                      type="button"
                      className="chip-remove"
                      onClick={() => setPendingAnnotations((prev) => prev.filter((_, i) => i !== idx))}
                      aria-label="移除批注"
                    >
                      <X size={11} />
                    </button>
                  </span>
                ))}
              </div>
            )}

            <textarea
              rows={2}
              className="workbench-composer-input"
              value={composerText}
              placeholder={continueAnswer?"继续追问…":"随时输入指令补充上下文、要求修改或让 Agent 修复报错（⌘Enter 实时引导当前轮，⇧⌘Enter 加入下一轮排队）…"}
              onChange={(e) => setComposerText(e.target.value)}
              onKeyDown={(e) => {
                if ((e.metaKey || e.ctrlKey) && e.key === "Enter" && !e.nativeEvent.isComposing) {
                  e.preventDefault();
                  if (e.shiftKey && !continueAnswer) void handleQueueInput();
                  else void handleSteer();
                }
              }}
            />

            <div className="workbench-composer-bar">
              {(research || continueAnswer) ? <span className="pill small">只读调研 · {permissionMode==="supervised"?"逐步审批":"自动读取"}</span> : <><button
                type="button"
                className={`composer-pill${interactionMode === "plan" ? " warn" : ""}`}
                disabled={acting || track==="governed_workflow"}
                title="在只读规划模式与代码构建模式间实时切换"
                onClick={() => {
                  const nextMode: InteractionMode = interactionMode === "build" ? "plan" : "build";
                  void runAction(
                    () => api.taskSwitchModes(task.id, nextMode, permissionMode, null),
                    `已切换为${INTERACTION_MODE_LABELS[nextMode]}`,
                  );
                }}
              >
                {INTERACTION_MODE_LABELS[interactionMode]}
              </button>

              <select
                className="composer-select"
                aria-label="运行中权限门禁"
                value={permissionMode}
                disabled={acting || track==="governed_workflow" || checkoutMode === "in_place_local"}
                onChange={(e) => {
                  const nextPerm = e.target.value as PermissionMode;
                  void runAction(
                    () => api.taskSwitchModes(task.id, interactionMode, nextPerm, null),
                    `已切换为${PERMISSION_MODE_LABELS[nextPerm]}`,
                  );
                }}
              >
                {(Object.keys(PERMISSION_MODE_LABELS) as PermissionMode[]).map((m) => (
                  <option key={m} value={m}>{PERMISSION_MODE_LABELS[m]}</option>
                ))}
              </select>

              </>}
              {!continueAnswer && profiles.length > 0 && (
                <label className="composer-profile-select" title="跨 Provider 热切换执行 Agent（自动注入进度摘要与工作区状态）">
                  <Bot size={12} className="muted" />
                  <select
                    aria-label="切换执行 Agent"
                    value={activeProfileId}
                    disabled={acting || track==="governed_workflow"}
                    onChange={(e) => {
                      const nextId = e.target.value;
                      if (!nextId) return;
                      void runAction(
                        () => api.taskSwitchProfile(task.id, nextId, null),
                        "已切换执行 Agent 并生成跨会话交接摘要",
                      );
                    }}
                  >
                    <option value="">默认可用 Agent</option>
                    {profiles.map((p) => (
                      <option key={p.id} value={p.id}>{p.name}</option>
                    ))}
                  </select>
                </label>
              )}

              {usage && !continueAnswer && (
                <span className="muted small nowrap" title="累计 Token 与费用遥测">
                  {usage.inputTokens + usage.outputTokens > 0
                    ? `${(usage.inputTokens + usage.outputTokens).toLocaleString()} tok`
                    : ""}
                  {usage.costUsdMicros > 0
                    ? ` · $${(usage.costUsdMicros / 1_000_000).toFixed(4)}` + (usage.costUnknown?"（部分费用未知）":"")
                    : usage.costUnknown
                      ? " · CLI 计费未知"
                      : ""}
                </span>
              )}

              <span className="spacer" />

              {!continueAnswer && <button
                type="button"
                className="btn small-btn"
                disabled={acting || (!composerText.trim() && pendingAnnotations.length === 0)}
                title="不打断当前轮次，排入下一轮自动执行（⇧⌘Enter）"
                onClick={() => void handleQueueInput()}
              >
                <ListOrdered size={13} /> 排队追问
              </button>}

              <button
                type="button"
                className={`btn${!hasBlockingCard && !hasTopbarPrimary && !hasDeliverPrimary ? " primary" : ""} small-btn`}
                disabled={acting || (!composerText.trim() && pendingAnnotations.length === 0)}
                title={continueAnswer ? "新建关联任务继续追问" : "立即引导当前会话或启动新一轮修改（⌘Enter）"}
                onClick={() => void handleSteer()}
              >
                <Send size={13} /> {continueAnswer ? "继续追问" : "实时引导"} ⌘↵
              </button>
            </div>
          </footer>}
        </div>

        {/* 右栏：四合一检查器（三态 Diff / D-10 独立验收 / 工作区与 DAG 拓扑 / 上下文与交付物） */}
        {inspectorOpen && (
          <aside className="workbench-inspector" aria-label="任务检查器">
            <div className="inspector-tabs" role="tablist">
              {compact && <button type="button" role="tab" aria-selected={inspectorTab==="sources"} className={inspectorTab==="sources"?"active":""} onClick={()=>openReference("")}>引用</button>}
              {!research && <button type="button" role="tab" aria-selected={inspectorTab==="flow"} className={inspectorTab==="flow"?"active":""} onClick={openFlow}>分工</button>}
              {!research && <button
                type="button"
                role="tab"
                aria-selected={inspectorTab === "diff"}
                className={inspectorTab === "diff" ? "active" : ""}
                onClick={() => setInspectorTab("diff")}
              >
                Diff {diffView && diffView.files.length > 0 ? <span className="seg-count">{diffView.files.length}</span> : null}
              </button>}
              <button
                type="button"
                role="tab"
                aria-selected={inspectorTab === "validation"}
                className={inspectorTab === "validation" ? "active" : ""}
                onClick={() => setInspectorTab("validation")}
              >
                验收 {latestValidation ? <span className="seg-count">{latestValidation.checks.length}</span> : null}
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={inspectorTab === "workspace"}
                className={inspectorTab === "workspace" ? "active" : ""}
                onClick={() => setInspectorTab("workspace")}
              >
                工作区 {checkpoints.length > 0 ? <span className="seg-count">{checkpoints.length}</span> : null}
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={inspectorTab === "context"}
                className={inspectorTab === "context" ? "active" : ""}
                onClick={() => setInspectorTab("context")}
              >
                上下文 {artifacts.length + links.length > 0 ? <span className="seg-count">{artifacts.length + links.length}</span> : null}
              </button>
            </div>

            <div className="inspector-body" role="tabpanel">
              {inspectorTab==="sources" && (lastCheckpoint ? <Sources id={task.id} version={lastCheckpoint.treeHash} focus={sourceFocus}/> : <p className="empty">回答完成后显示源码引用</p>)}
              {inspectorTab==="flow" && <CoordinationPanel key={task.id} view={workbench}
                run={op=>runAction(()=>api.taskCoordinate(task.id,op))} busy={acting} draft={flowDraft} setDraft={setFlowDraft}
                annotations={pendingAnnotations} annotationHash={annotationHash} clear={()=>{setPendingAnnotations([]);setFlowDraft("");setComposerText("")}}
                showDiff={()=>setInspectorTab("diff")} />}
              {inspectorTab === "diff" && (
                <div className="inspector-section">
                  <div className="inspector-toolbar">
                    <div className="segmented">
                      <button
                        type="button"
                        className={diffScope === "branch" ? "active" : ""}
                        onClick={() => setDiffScope("branch")}
                      >
                        整分支
                      </button>
                      <button
                        type="button"
                        className={diffScope === "unstaged" ? "active" : ""}
                        onClick={() => setDiffScope("unstaged")}
                      >
                        未暂存
                      </button>
                      <button
                        type="button"
                        className={diffScope === "turn" ? "active" : ""}
                        disabled={checkpoints.length === 0}
                        onClick={() => {
                          setDiffScope("turn");
                          if (diffTurnSeq === null && checkpoints.length > 0) {
                            setDiffTurnSeq(checkpoints[checkpoints.length - 1].turnSeq);
                          }
                        }}
                      >
                        按轮次
                      </button>
                    </div>
                    {diffScope === "turn" && checkpoints.length > 0 && (
                      <select
                        className="composer-select"
                        aria-label="选择检查点轮次"
                        value={diffTurnSeq ?? checkpoints[checkpoints.length - 1].turnSeq}
                        onChange={(e) => setDiffTurnSeq(Number(e.target.value))}
                      >
                        {checkpoints.map((cp) => (
                          <option key={cp.turnSeq} value={cp.turnSeq}>
                            Turn #{cp.turnSeq}
                          </option>
                        ))}
                      </select>
                    )}
                    <span className="spacer" />
                    <button
                      type="button"
                      className="btn subtle icon small-icon"
                      title="刷新 Diff"
                      aria-label="刷新 Diff"
                      disabled={diffLoading}
                      onClick={() => void loadDiff(diffScope, diffTurnSeq)}
                    >
                      <RefreshCw size={13} className={diffLoading ? "spin" : ""} />
                    </button>
                  </div>

                  {diffError && <ErrorBox message={diffError} compact onRetry={() => void loadDiff(diffScope, diffTurnSeq)} />}
                  {diffLoading && !diffView && <Skeleton lines={5} />}

                  {!hasWorkspace && (
                    <p className="muted small">任务尚未初始化本地或临时沙箱工作区，提交执行后将在此实时显示三态代码改动，并支持点击任意代码行添加批注修正。</p>
                  )}

                  {diffView && (
                    <>
                      <div className="diff-summary-bar muted small">
                        <span>{diffView.files.length} 个文件变动</span>
                        <span className="ok-text">+{diffView.totalAdditions}</span>
                        <span className="error-text">-{diffView.totalDeletions}</span>
                        <span className="spacer" />
                        <span>点击任意行可批注</span>
                      </div>
                      {diffView.files.length === 0 ? (
                        <p className="muted small">当前比较范围（{diffView.fromRef} → {diffView.toRef}）暂无文件差异。</p>
                      ) : (
                        <div className="wb-diff-files">
                          {diffView.files.map((file) => (
                            <details key={file.path} className="wb-diff-file" open>
                              <summary className="wb-diff-file-head">
                                <code className="ellipsis grow" title={file.path}>{file.path}</code>
                                <span className="ok-text small">+{file.additions}</span>
                                <span className="error-text small">-{file.deletions}</span>
                              </summary>
                              <div className="wb-diff-hunks">
                                {file.hunks.map((hunk, hi) => (
                                  <div key={hi} className="wb-diff-hunk">
                                    <div className="wb-diff-hunk-header">{hunk.header}</div>
                                    {hunk.lines.map((line, li) => {
                                      const isAnnotating =
                                        annotatingLine?.file === file.path &&
                                        annotatingLine?.oldLine === line.oldLine &&
                                        annotatingLine?.newLine === line.newLine;
                                      const prefix = line.kind === "add" ? "+" : line.kind === "del" ? "-" : " ";
                                      return (
                                        <div key={li}>
                                          <div
                                            className={`wb-diff-line kind-${line.kind}`}
                                            role="button"
                                            tabIndex={0}
                                            title="点击为此行添加评审批注"
                                            aria-label={`为 ${file.path} 第 ${line.newLine ?? line.oldLine ?? 1} 行添加评审批注`}
                                            onClick={() => {
                                              setAnnotatingLine({
                                                file: file.path,
                                                oldLine: line.oldLine,
                                                newLine: line.newLine,
                                              });
                                              setAnnotationDraft("");
                                            }}
                                            onKeyDown={(e) => {
                                              if (e.key === "Enter" || e.key === " ") {
                                                e.preventDefault();
                                                setAnnotatingLine({
                                                  file: file.path,
                                                  oldLine: line.oldLine,
                                                  newLine: line.newLine,
                                                });
                                                setAnnotationDraft("");
                                              }
                                            }}
                                          >
                                            <span className="wb-ln">{line.oldLine ?? ""}</span>
                                            <span className="wb-ln">{line.newLine ?? ""}</span>
                                            <span className="wb-prefix">{prefix}</span>
                                            <span className="wb-code">{line.content}</span>
                                            <span className="wb-ann-trigger" aria-hidden>
                                              <MessageSquarePlus size={11} />
                                            </span>
                                          </div>
                                          {isAnnotating && (
                                            <div className="wb-inline-annotator">
                                              <input
                                                autoFocus
                                                value={annotationDraft}
                                                placeholder={`针对 ${file.path}:L${line.newLine ?? line.oldLine ?? 1} 输入修改意见…`}
                                                onChange={(e) => setAnnotationDraft(e.target.value)}
                                                onKeyDown={(e) => {
                                                  if (e.key === "Escape") {
                                                    setAnnotatingLine(null);
                                                  } else if (e.key === "Enter" && annotationDraft.trim()) {
                                                    e.preventDefault();
                                                    const ann: LineAnnotation = {
                                                      file: file.path,
                                                      oldLine: line.oldLine,
                                                      newLine: line.newLine,
                                                      comment: annotationDraft.trim(),
                                                    };
                                                    setPendingAnnotations((prev) => [...prev, ann]);
                                                    setAnnotatingLine(null);
                                                    setAnnotationDraft("");
                                                  }
                                                }}
                                              />
                                              <div className="row-actions">
                                                <button
                                                  type="button"
                                                  className="btn subtle small-btn"
                                                  onClick={() => setAnnotatingLine(null)}
                                                >
                                                  取消
                                                </button>
                                                <button
                                                  type="button"
                                                  className="btn small-btn"
                                                  disabled={!annotationDraft.trim()}
                                                  onClick={() => {
                                                    const ann: LineAnnotation = {
                                                      file: file.path,
                                                      oldLine: line.oldLine,
                                                      newLine: line.newLine,
                                                      comment: annotationDraft.trim(),
                                                    };
                                                    setPendingAnnotations((prev) => [...prev, ann]);
                                                    setAnnotatingLine(null);
                                                    setAnnotationDraft("");
                                                  }}
                                                >
                                                  加入待发托盘
                                                </button>
                                                <button
                                                  type="button"
                                                  className="btn primary small-btn"
                                                  disabled={acting || !annotationDraft.trim()}
                                                  onClick={() => {
                                                    const ann: LineAnnotation = {
                                                      file: file.path,
                                                      oldLine: line.oldLine,
                                                      newLine: line.newLine,
                                                      comment: annotationDraft.trim(),
                                                    };
                                                    setAnnotatingLine(null);
                                                    setAnnotationDraft("");
                                                    void handleSteer("请根据代码行级批注修正实现并确保测试通过。", [ann]);
                                                  }}
                                                >
                                                  <CornerDownLeft size={12} /> 立即发给 Agent 修正
                                                </button>
                                              </div>
                                            </div>
                                          )}
                                        </div>
                                      );
                                    })}
                                  </div>
                                ))}
                              </div>
                            </details>
                          ))}
                        </div>
                      )}
                    </>
                  )}
                </div>
              )}

              {inspectorTab === "validation" && (
                <div className="inspector-section">
                  <div className="inspector-toolbar">
                    <strong>平台独立验收</strong>
                    <span className="spacer" />
                    <button
                      type="button"
                      className="btn small-btn"
                      disabled={acting || !hasWorkspace || validateBlocked || (research && (sessionLive || delivered))}
                      onClick={() => void runAction(() => api.taskValidate(task.id), "已完成独立验收检查")}
                    >
                      <ShieldCheck size={13} /> 重新运行验收
                    </button>
                  </div>

                  <p className="muted small">
                    平台独立核对候选版本 <code>{shortHash(candidateHash)}</code>。
                    {research ? "引用只核对文件和行号，业务结论需人工复核。" : safetyOnly ? "仅检查符号链接边界，未执行构建或测试。" : "版本变化后需要重新验收。"}
                  </p>

                  {!latestValidation ? (
                    <p className="muted small">尚未生成独立验收记录。任务执行轮次完成后将自动运行，也可点击上方按钮手动触发。</p>
                  ) : (
                    <div className="validation-report">
                      <div className="validation-meta small">
                        <div>候选哈希：<code>{shortHash(latestValidation.candidateHash)}</code></div>
                        <div>证据哈希：<code>{shortHash(latestValidation.evidenceHash)}</code></div>
                        <div>时间：<Time value={latestValidation.validatedAt} /></div>
                      </div>

                      {validationFailed && !research && !FINISHED.has(task.status) && (
                        <button
                          type="button"
                          className="btn small-btn"
                          disabled={acting}
                          onClick={() => {
                            const failedLogs = latestValidation.checks
                              .filter((c) => !c.passed)
                              .map((c) => `[${c.checkId}] ${c.command ?? ""}\n${c.outputExcerpt}`)
                              .join("\n\n");
                            void handleSteer(`独立验收未通过，请分析以下客观检查失败输出并修复：\n\n${failedLogs}`);
                          }}
                        >
                          <Send size={12} /> 将失败日志发给 Agent 自动修复
                        </button>
                      )}

                      <ul className="validation-check-list">
                        {latestValidation.checks.map((chk) => (
                          <li key={chk.checkId} className="validation-check-item">
                            <div className="validation-check-head">
                              {chk.passed ? <CheckCircle2 size={14} className="ok-text" /> : chk.required ? <XCircle size={14} className="error-text" /> : <AlertTriangle size={14} className="warn-text" />}
                              <strong className="ellipsis">{chk.checkId}</strong>
                              <span className="pill small">{chk.required ? "必选" : "可选"}</span>
                              <span className="spacer" />
                              <span className="muted small">{chk.durationMs}ms</span>
                            </div>
                            <div className="muted small">{chk.summary}</div>
                            {chk.command && <code className="path-code">{chk.command}</code>}
                            {chk.outputExcerpt && (
                              <pre className="validation-excerpt">{chk.outputExcerpt}</pre>
                            )}
                          </li>
                        ))}
                      </ul>
                    </div>
                  )}
                </div>
              )}

              {inspectorTab === "workspace" && (
                <div className="inspector-section">
                  <div className="inspector-toolbar">
                    <strong>隔离工作区与人工接管</strong>
                    <span className="spacer" />
                    {hasWorkspace && (
                      <button
                        type="button"
                        className="btn small-btn"
                        disabled={acting}
                        onClick={() => void runAction(() => api.taskOpenTerminal(task.id), "已在系统终端打开工作区")}
                      >
                        <Terminal size={13} /> 在终端接管
                      </button>
                    )}
                  </div>

                  <div className="workspace-kv-list small">
                    <div><span className="muted">检出模式：</span>{CHECKOUT_MODE_LABELS[checkoutMode]}</div>
                    {research && delivered && checkoutMode==="isolated_worktree" && <p>{released ? "干净副本已回收，引用仍可从原仓库读取。" : "副本仍保留，未确认安全回收。"}</p>}
                    <div><span className="muted">源仓库：</span><code>{task.spec.execution.workspacePath || "未绑定（临时沙箱）"}</code></div>
                    {latestRun?.worktreePath && (
                      <div><span className="muted">隔离路径：</span><code className="path-code">{latestRun.worktreePath}</code></div>
                    )}
                    {latestRun?.branchName && (
                      <div><span className="muted">任务分支：</span><code>{latestRun.branchName}</code></div>
                    )}
                    {latestRun?.baseCommit && (
                      <div><span className="muted">基线 Commit：</span><code>{shortHash(latestRun.baseCommit)}</code></div>
                    )}
                    {latestRun && (
                      <div><span className="muted">租约令牌：</span>Fencing #{latestRun.fencingToken}</div>
                    )}
                  </div>

                  {/* 多角色治理 DAG 节点拓扑状态 */}
                  {(task.plan || nodeAttempts.length > 0) && (
                    <div className="inspector-subblock">
                      <h4><GitBranch size={13} /> 治理 DAG 节点拓扑</h4>
                      <ul className="dag-node-list">
                        {(task.plan?.nodes ?? []).map((node) => {
                          const attempt = [...nodeAttempts]
                            .reverse()
                            .find((a) => a.nodeId === node.id);
                          return (
                            <li key={node.id} className="dag-node-item">
                              <div className="dag-node-head">
                                <strong>{node.title}</strong>
                                <span className="pill small">{ROLE_LABELS[node.role] ?? node.role}</span>
                                <span className="spacer" />
                                <span className={`tone-chip ${attempt?.status === "succeeded" ? "ok" : attempt?.status === "failed" ? "error" : attempt ? "info" : ""}`}>
                                  {attempt ? (NODE_ATTEMPT_STATUS_LABELS[attempt.status] ?? attempt.status) : "待调度"}
                                </span>
                              </div>
                              {node.dependsOn.length > 0 && (
                                <div className="muted small">依赖：{node.dependsOn.join("、")}</div>
                              )}
                              {attempt?.branchName && (
                                <div className="muted small">分支：<code>{attempt.branchName}</code></div>
                              )}
                              {attempt?.summary && (
                                <div className="muted small ellipsis">{attempt.summary}</div>
                              )}
                            </li>
                          );
                        })}
                      </ul>
                    </div>
                  )}

                  {/* 每轮 Git 检查点历史 */}
                  <div className="inspector-subblock">
                    <h4><History size={13} /> 每轮检查点历史（{checkpoints.length}）</h4>
                    {checkpoints.length === 0 ? (
                      <p className="muted small">每轮对话结束后会自动在 refs/seevon/checkpoints 下生成无损快照，不污染业务分支历史。</p>
                    ) : (
                      <ul className="checkpoint-list">
                        {[...checkpoints].reverse().map((cp) => (
                          <li key={cp.turnSeq} className="checkpoint-item">
                            <div className="grow">
                              <div>
                                <strong>Turn #{cp.turnSeq}</strong>{" "}
                                <span className="muted small">· {cp.filesChanged} 个文件 · <code>{shortHash(cp.treeHash)}</code></span>
                              </div>
                              <div className="muted small"><Time value={cp.createdAt} /></div>
                            </div>
                            {!research && <button
                              type="button"
                              className="btn subtle small-btn"
                              disabled={acting}
                              onClick={() => void handleRevertCheckpoint(cp)}
                            >
                              <Undo2 size={12} /> 回退
                            </button>}
                          </li>
                        ))}
                      </ul>
                    )}
                  </div>
                </div>
              )}

              {inspectorTab === "context" && (
                <div className="inspector-section">
                  {/* 已产出的交付物 */}
                  <div className="inspector-subblock">
                    <h4><PackageCheck size={13} /> 任务交付物（{artifacts.length}）</h4>
                    {artifacts.length === 0 ? (
                      <p className="muted small">验收通过并执行交付后，补丁、测试报告、知识库文档与 MR 会归档在此。</p>
                    ) : (
                      <ul className="checkpoint-list">
                        {artifacts.map((a) => (
                          <li key={a.id} className="checkpoint-item">
                            <div className="grow ellipsis">
                              <div>
                                <strong>{a.title}</strong>{" "}
                                <span className="pill small">{ARTIFACT_KIND_LABELS[a.kind] ?? a.kind}</span>
                              </div>
                              {a.summary && <div className="muted small ellipsis">{a.summary}</div>}
                            </div>
                            <button
                              type="button"
                              className="btn subtle icon small-icon"
                              title="预览交付物与回执"
                              aria-label={`预览 ${a.title} 与回执`}
                              onClick={() => setPreviewArtifact(a)}
                            >
                              <Eye size={13} />
                            </button>
                            {a.externalUrl && (
                              <button
                                type="button"
                                className="btn subtle icon small-icon"
                                title="打开交付链接"
                                aria-label={`打开 ${a.title} 交付链接`}
                                onClick={() => {
                                  if (a.externalUrl!.startsWith("ws://doc/")) {
                                    navigate({ page: "kb", docId: a.externalUrl!.slice("ws://doc/".length) });
                                  } else {
                                    void openLink(a.externalUrl!, baseUrl, navigate);
                                  }
                                }}
                              >
                                <ExternalLink size={13} />
                              </button>
                            )}
                          </li>
                        ))}
                      </ul>
                    )}
                  </div>

                  {/* 关联工作对象 */}
                  <div className="inspector-subblock">
                    <h4><Link2 size={13} /> 关联工作对象（{links.length}）</h4>
                    {links.length === 0 ? (
                      <p className="muted small">暂无跨系统关联对象。</p>
                    ) : (
                      <ul className="links">
                        {links.map((l) => {
                          const isSource = l.sourceType === "task" && l.sourceId === task.id;
                          const peerType = isSource ? l.targetType : l.sourceType;
                          const peerId = isSource ? l.targetId : l.sourceId;
                          const title = task.spec.source.refId === peerId ? task.spec.source.refTitle || peerId : peerId;
                          return (
                            <li key={`${l.sourceType}:${l.sourceId}:${l.targetType}:${l.targetId}:${l.relation}`}>
                              <span className="pill small">{LINK_LABEL[peerType] ?? peerType}</span>
                              <button className="link grow ellipsis" onClick={() => void openObjectLink(peerType, peerId)}>
                                {title}
                              </button>
                            </li>
                          );
                        })}
                      </ul>
                    )}
                  </div>

                  {/* 冻结上下文快照（不可信外部数据隔离边界） */}
                  {aggregate.contextSnapshot && (
                    <div className="inspector-subblock">
                      <h4><FolderGit2 size={13} /> 冻结上下文快照</h4>
                      <div className="muted small">
                        快照哈希：<code>{shortHash(aggregate.contextSnapshot.contentHash)}</code>
                      </div>
                      <ul className="checkpoint-list">
                        {aggregate.contextSnapshot.items.map((item) => (
                          <li key={`${item.kind}:${item.id}`} className="checkpoint-item">
                            <div className="grow ellipsis">
                              <div>
                                <span className="pill small">{LINK_LABEL[item.kind] ?? item.kind}</span>{" "}
                                <span className="small">{item.title}</span>
                              </div>
                              <div className="muted small">版本/SHA: <code>{shortHash(item.versionOrSha)}</code></div>
                            </div>
                            {item.untrustedExternal && (
                              <span className="tone-chip warn" title="来自外部评论或网页内容，已作为只读不可信数据隔离封装">
                                外部数据隔离
                              </span>
                            )}
                          </li>
                        ))}
                      </ul>
                    </div>
                  )}
                </div>
              )}
            </div>
          </aside>
        )}
      </div>

      {mrModalOpen && (
        <CreateTaskMrModal
          task={task}
          onClose={() => setMrModalOpen(false)}
          onDelivered={async () => {
            setMrModalOpen(false);
            await loadWorkbench();
            onTaskMutated();
          }}
        />
      )}

      {previewArtifact && (
        <ArtifactPreviewModal artifact={previewArtifact} onClose={() => setPreviewArtifact(null)} />
      )}
    </section>
  );
}

function ProposedPlanDetails({ plan }: { plan: ProposedPlan }) {
  return <>
    <p className="small pre-wrap">{plan.summary}</p>
    {!!plan.steps.length && <ol className="small task-bullets">
      {plan.steps.map((step, i) => <li key={i}>{step}</li>)}
    </ol>}
    <div className="small">预计改动 · {plan.affectedPaths.join("、") || "未列出具体路径，可退回补充"}</div>
    <div className="small">验收 · {plan.acceptanceCriteria.join("、") || "按项目规则独立验收"}</div>
  </>;
}

function parseToolApprovalDetails(payloadJson?: string | null): { description?: string; command?: string; path?: string } | null {
  if (!payloadJson) return null;
  try {
    const parsed = JSON.parse(payloadJson) as Record<string, unknown>;
    const tc = (parsed.toolCall && typeof parsed.toolCall === "object" ? parsed.toolCall : parsed) as Record<string, unknown>;
    const raw = (tc.rawInput && typeof tc.rawInput === "object" ? tc.rawInput : tc) as Record<string, unknown>;
    const description = typeof raw.description === "string" ? raw.description : typeof parsed.reason === "string" ? parsed.reason : undefined;
    const command = typeof raw.command === "string"
      ? raw.command
      : Array.isArray(raw.command) && raw.command.every((x) => typeof x === "string")
        ? raw.command.join(" ")
        : undefined;
    const path = [raw.file_path, raw.filePath, raw.path, raw.target_file, raw.targetFile]
      .find((x): x is string => typeof x === "string" && x.trim().length > 0);
    if (!description && !command && !path) return null;
    return { description, command, path };
  } catch {
    return null;
  }
}

function InlineApprovalCard({
  localArchive,
  canAllowSession,
  plan,
  approval,
  note,
  onNoteChange,
  acting,
  onDecide,
}: {
  localArchive: boolean;
  canAllowSession?: boolean;
  plan?: ProposedPlan | null;
  approval: Approval;
  note: string;
  onNoteChange: (val: string) => void;
  acting: boolean;
  onDecide: (approved: boolean, allowForSession?: boolean) => void;
}) {
  const toolDetails = approval.subjectType === "tool_permission" ? parseToolApprovalDetails(approval.payloadJson) : null;
  return (
    <div className="inline-action-card approval-card">
      <div className="inline-card-header">
        <AlertTriangle size={15} className="warn-text" />
        <strong>{APPROVAL_SUBJECT_LABELS[approval.subjectType] ?? approval.subjectType}</strong>
        <span className="pill small">v{approval.subjectVersion}</span>
      </div>
      {plan && plan.version === approval.subjectVersion ? <ProposedPlanDetails plan={plan} /> : <>
        <p className="small pre-wrap">{approval.requestedAction}</p>
        {toolDetails ? <>
          {toolDetails.description && <p className="small muted pre-wrap">{toolDetails.description}</p>}
          {toolDetails.command && <pre className="validation-excerpt">{toolDetails.command}</pre>}
          {toolDetails.path && <pre className="validation-excerpt">{toolDetails.path}</pre>}
          {approval.payloadJson && (
            <details className="small muted">
              <summary>查看原始请求参数</summary>
              <pre className="validation-excerpt">{approval.payloadJson}</pre>
            </details>
          )}
        </> : (
          approval.payloadJson && <pre className="validation-excerpt">{approval.payloadJson}</pre>
        )}
      </>}
      {approval.subjectType === "plan" && <small className="muted">本次只批准执行此版方案。交付按任务设置处理，外部写入另行确认。</small>}
      <div className="row-actions">
        <input
          className="grow"
          value={note}
          aria-label="审批意见"
          placeholder={approval.subjectType === "plan" ? "填写需要修改的地方…" : "审批意见（可选）…"}
          onChange={(e) => onNoteChange(e.target.value)}
        />
        <button type="button" className="btn small-btn" disabled={acting} onClick={() => onDecide(false)}>
          {approval.subjectType === "plan" ? "退回修改" : "驳回"}
        </button>
        {canAllowSession && (
          <button
            type="button"
            className="btn small-btn"
            disabled={acting}
            title="在当前隔离工作区会话内自动放行此类命令（仍拦截外联、凭据和越界写入）"
            onClick={() => onDecide(true, true)}
          >
            本会话自动放行
          </button>
        )}
        <button type="button" className="btn primary small-btn" disabled={acting || (!!plan && plan.version !== approval.subjectVersion)} onClick={() => onDecide(true)}>
          <Check size={13} /> {approval.subjectType === "plan" ? "批准方案并执行"
            : localArchive && approval.subjectType === "delivery" ? "确认并归档" : "批准继续"}
        </button>
      </div>
    </div>
  );
}

function InlineQuestionsCard({
  questions,
  answers,
  onAnswerChange,
  acting,
  onSubmit,
}: {
  questions: UserQuestion[];
  answers: Record<string, string>;
  onAnswerChange: (id: string, val: string) => void;
  acting: boolean;
  onSubmit: () => void;
}) {
  const effectiveQuestions: UserQuestion[] =
    questions.length > 0
      ? questions
      : [
          {
            id: "default",
            header: "补充信息",
            question: "Agent 请求补充业务约束或澄清细节后继续执行：",
            options: [],
            multiSelect: false,
          },
        ];

  return (
    <div className="inline-action-card question-card">
      <div className="inline-card-header">
        <HelpCircle size={15} className="warn-text" />
        <strong>待你澄清关键问题</strong>
      </div>
      {effectiveQuestions.map((q) => (
        <div key={q.id} className="question-block">
          <div className="small flow-row">
            {q.header && <span className="pill small">{q.header}</span>}
            <strong>{q.question}</strong>
          </div>
          {q.options.length > 0 && (
            <div className="composer-chips">
              {q.options.map((opt) => {
                const current = answers[q.id] ?? "";
                const selected = q.multiSelect
                  ? current.split("；").filter(Boolean).includes(opt.label)
                  : current === opt.label;
                return (
                  <button
                    key={opt.label}
                    type="button"
                    className={`composer-pill${selected ? " active" : ""}`}
                    title={opt.description ?? undefined}
                    onClick={() => {
                      if (q.multiSelect) {
                        const parts = current.split("；").filter(Boolean);
                        const next = parts.includes(opt.label)
                          ? parts.filter((x) => x !== opt.label)
                          : [...parts, opt.label];
                        onAnswerChange(q.id, next.join("；"));
                      } else {
                        onAnswerChange(q.id, opt.label);
                      }
                    }}
                  >
                    {opt.label}
                  </button>
                );
              })}
            </div>
          )}
          <input
            value={answers[q.id] ?? ""}
            placeholder="点击上方选项，或直接输入补充回答…"
            onChange={(e) => onAnswerChange(q.id, e.target.value)}
          />
        </div>
      ))}
      <div className="actions">
        <span className="spacer" />
        <button type="button" className="btn primary small-btn" disabled={acting} onClick={onSubmit}>
          <Send size={13} /> 提交回答并继续
        </button>
      </div>
    </div>
  );
}

function CreateTaskMrModal({
  task,
  onClose,
  onDelivered,
}: {
  task: Task;
  onClose: () => void;
  onDelivered: () => Promise<void>;
}) {
  const initialProject = task.spec.execution.repositoryRef ?? "";
  const initialBranch = task.spec.execution.targetBranch ?? "";
  const [gitlabProject, setGitlabProject] = useState(initialProject);
  const [targetBranch, setTargetBranch] = useState(initialBranch);
  const [mrTitle, setMrTitle] = useState(task.title);
  const [mrDescription, setMrDescription] = useState(task.objective);
  const [syncJira, setSyncJira] = useState(true);
  const [completeTask, setCompleteTask] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const dirty =
    gitlabProject !== initialProject ||
    targetBranch !== initialBranch ||
    mrTitle !== task.title ||
    mrDescription !== task.objective ||
    !syncJira ||
    !completeTask;

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!gitlabProject.trim() || !targetBranch.trim() || busy) return;
    setBusy(true);
    setError(null);
    try {
      await api.taskLandDeliverables(task.id, {
        deliverables: ["patch", "test_report", "merge_request"],
        gitlabProject: gitlabProject.trim(),
        targetBranch: targetBranch.trim(),
        mrTitle: mrTitle.trim() || task.title,
        mrDescription: mrDescription.trim() || null,
        syncJiraComment: syncJira,
        completeTask,
      });
      toast("已推送分支并幂等创建 GitLab Merge Request");
      await onDelivered();
    } catch (err) {
      setError(errorMessage(err));
      setBusy(false);
    }
  };

  return (
    <Modal
      title="创建 GitLab Merge Request"
      icon={<GitPullRequest size={18} />}
      onClose={onClose}
      dirty={dirty}
      busy={busy}
      notice={error && <ErrorBox message={error} />}
      footer={
        <>
          <button type="button" className="btn subtle" disabled={busy} onClick={onClose}>取消</button>
          <button type="submit" form="create-task-mr-form" className="btn primary" disabled={busy || !gitlabProject.trim() || !targetBranch.trim()}>
            {busy ? <Loader2 size={14} className="spin" /> : <GitPullRequest size={14} />}
            {busy ? "正在推送与创建…" : "推送候选分支并创建 MR"}
          </button>
        </>
      }
    >
      <form id="create-task-mr-form" className="delegate-form" onSubmit={submit}>
        <p className="muted small">
          平台使用一次性临时凭据推送独立任务分支并幂等创建 MR，<strong>绝不修改你的 .git/config，也绝不自动调用合并接口</strong>。
        </p>
        <div className="delegate-field-grid">
          <label className="form-field">
            <span>GitLab 项目路径或 ID *</span>
            <input
              required
              value={gitlabProject}
              placeholder="例如：group/project"
              onChange={(e) => setGitlabProject(e.target.value)}
            />
          </label>
          <label className="form-field">
            <span>目标分支 *</span>
            <input
              required
              value={targetBranch}
              placeholder="例如：main"
              onChange={(e) => setTargetBranch(e.target.value)}
            />
          </label>
        </div>
        <label className="form-field">
          <span>MR 标题</span>
          <input value={mrTitle} onChange={(e) => setMrTitle(e.target.value)} />
        </label>
        <label className="form-field">
          <span>MR 说明</span>
          <textarea rows={3} value={mrDescription} onChange={(e) => setMrDescription(e.target.value)} />
        </label>
        <label className="checkbox small">
          <input type="checkbox" checked={syncJira} onChange={(e) => setSyncJira(e.target.checked)} />
          若任务关联了 Jira 问题，幂等同步一条交付链接评论
        </label>
        <label className="checkbox small">
          <input type="checkbox" checked={completeTask} onChange={(e) => setCompleteTask(e.target.checked)} />
          MR 创建成功后将任务标记为「已交付」
        </label>
      </form>
    </Modal>
  );
}
