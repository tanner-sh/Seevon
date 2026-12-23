import type {
  AgentProfile, CheckoutMode, CreateTaskInput, DeliverableKind, IntelligenceConfig,
  InteractionMode, PermissionMode, Task, TaskSpec, WorkflowTemplate, WorkspacePreview,
} from "../../api";
import type { DelegateSeed } from "../../components/DelegateTaskGate";
import { compactTitle, suggestsResearch } from "./research.ts";
import { taskPermissions } from "./taskPermissions.ts";
import { availableDeliverables, workspaceIssue } from "./workspacePreview.ts";

export const FAST = "fast-thread-v1";
export const RESEARCH = "research-v1";
export const REVIEW = "code-review-v1";
export const TEAM = "dynamic-v1";

export const INTENTS = {
  auto: "自动判断", research: "只读调研", build: "直接执行", plan: "先出方案", team: "多角色协作",
};
export type Intent = keyof typeof INTENTS;
export type Reference = { ref: string; label: string; badge?: string };

export interface LaunchForm {
  objective: string;
  title: string;
  intent: Intent;
  interaction: InteractionMode;
  workflow: string;
  useTemplateOutputs: boolean;
  permission: PermissionMode;
  checkout: CheckoutMode;
  path: string;
  baseline?: string | null;
  profile: string;
  model: string;
  reasoningEffort: string;
  roles: Record<string, string>;
  parallel: number;
  allowed: string;
  refs: Reference[];
  criteria: string;
  commands: string;
  plan: boolean;
  delivery?: boolean;
  outputs?: DeliverableKind[];
  project: string;
  branch: string;
}

function lines(text: string) {
  return text.split("\n").map(line => line.trim()).filter(Boolean);
}

// Commands are argument vectors. Preserve spaces, empty arguments and backslashes in old drafts.
function formatCommand(command: string[]) {
  return command.some(arg => !arg || /\s/.test(arg)) || command[0]?.startsWith("[")
    ? JSON.stringify(command) : command.join(" ");
}

export function parseCommands(text: string): string[][] {
  return lines(text).map(line => {
    if (!line.startsWith("[")) return line.split(/\s+/);
    const args: unknown = JSON.parse(line);
    if (!Array.isArray(args) || !args.length || args.some(arg => typeof arg !== "string")) {
      throw new Error("需要字符串数组");
    }
    return args;
  });
}

export function initialLaunch(seed?: DelegateSeed, draft?: Task, config?: IntelligenceConfig): LaunchForm {
  const spec = draft?.spec;
  const exec = spec?.execution;
  const workflow = spec?.workflowId ?? seed?.workflowId ?? (seed?.track === "governed_workflow" ? "software-delivery-v1" : FAST);
  const track = spec?.track ?? seed?.track;
  const team = track === "governed_workflow" || workflow === TEAM || (!track && ![FAST, RESEARCH, REVIEW].includes(workflow));
  const interaction = spec?.interactionMode ?? seed?.interactionMode ?? "build";
  const plan = spec?.approval.planRequired ?? (team || interaction === "plan");
  const intent = workflow === RESEARCH ? "research" : team ? "team"
    : plan || interaction === "plan" ? "plan"
    : draft || seed?.workflowId || seed?.interactionMode || seed?.track ? "build" : "auto";
  const mode = draft ? spec?.checkoutMode : seed?.checkoutMode ?? (seed?.workspacePath !== undefined ? "isolated_worktree" : config?.defaultCheckoutMode);
  const permission = draft ? spec?.permissionMode : seed?.permissionMode ?? config?.defaultPermissionMode;
  const path = draft ? exec?.workspacePath : seed?.workspacePath ?? config?.defaultWorkspacePath;
  return {
    objective: draft?.objective ?? seed?.objective ?? "",
    title: draft?.title ?? seed?.title ?? "",
    intent, workflow, interaction, plan,
    useTemplateOutputs: !!seed?.workflowId && !draft,
    permission: permission === "auto" || permission === "auto_edit" ? permission : "supervised",
    checkout: !path || mode === "scratch_workspace" ? "scratch_workspace"
      : mode === "in_place_local" ? mode : "isolated_worktree",
    path: mode === "scratch_workspace" ? "" : path ?? "",
    baseline: exec?.baseCommit,
    profile: spec?.defaultProfileId ?? seed?.defaultProfileId ?? "",
    model: spec?.model ?? seed?.model ?? "",
    reasoningEffort: spec?.reasoningEffort ?? seed?.reasoningEffort ?? "",
    roles: spec?.roleProfiles ?? {},
    parallel: exec?.maxParallelNodes ?? (team ? 2 : 1),
    allowed: exec?.allowedPaths?.join("\n") ?? "",
    refs: (spec?.contextRefs ?? seed?.contextRefs ?? []).map(ref => ({ ref, label: ref })),
    criteria: spec?.acceptanceCriteria.join("\n") ?? "",
    commands: exec?.validationCommands?.map(formatCommand).join("\n") ?? "",
    delivery: spec?.approval.deliveryRequired,
    outputs: spec?.deliverables,
    project: exec?.repositoryRef ?? "",
    branch: exec?.targetBranch ?? "",
  };
}

export function chooseIntent(intent: Intent, template?: WorkflowTemplate): Partial<LaunchForm> {
  const team = intent === "team";
  return {
    intent,
    workflow: template?.id ?? (team ? TEAM : intent === "research" ? RESEARCH : FAST),
    interaction: intent === "plan" ? "plan" : "build",
    plan: team || intent === "plan",
    useTemplateOutputs: !!template,
    ...(template && { outputs: undefined }),
    parallel: team ? 2 : 1,
  };
}

export function changeDirectory(path: string): Partial<LaunchForm> {
  return {
    path, checkout: path.trim() ? "isolated_worktree" : "scratch_workspace",
    baseline: null, project: "", branch: "",
  };
}

export function resolveLaunch(
  form: LaunchForm, templates: WorkflowTemplate[], preview?: WorkspacePreview, draft?: Task, seed?: DelegateSeed,
) {
  const old = draft?.spec;
  const source = old?.source ?? seed?.source ?? { kind: "manual" };
  const intent = form.intent === "auto" ? suggestsResearch(form.objective) ? "research" : "build" : form.intent;
  const research = intent === "research";
  const team = intent === "team";
  const workflowId = research ? RESEARCH : form.workflow;
  const template = templates.find(t => t.id === workflowId);
  const checkout = form.path.trim() ? form.checkout : "scratch_workspace";
  const scratch = checkout === "scratch_workspace";
  const local = checkout === "in_place_local";
  const path = scratch ? null : form.path.trim();
  const currentHead = preview && !preview.container ? preview.repositories[0]?.head : null;
  const baselineChanged = !!(path && form.baseline && currentHead && form.baseline !== currentHead);
  const needsRepo = workflowId === TEAM || workflowId === "compare-candidates-v1";
  const missing = !research && !template;
  const customNodes = old?.customNodes ?? seed?.customNodes;
  const custom = !!customNodes?.length;
  const defaults: DeliverableKind[] = scratch ? ["summary"] : ["patch", "test_report"];
  const outputs: DeliverableKind[] = research ? ["summary", "test_report"]
    : availableDeliverables(form.outputs ?? (form.useTemplateOutputs ? template?.defaultDeliverables : undefined) ?? defaults, scratch);
  const mr = outputs.includes("merge_request");
  const access = taskPermissions(form.permission, checkout, outputs, workflowId);
  const deliveryRequired = access.mustConfirm || (form.delivery ?? (!access.autoArchive || source.kind !== "manual"));
  const planRequired = !research && (workflowId === TEAM || form.plan);
  const needsPlan = planRequired || form.interaction === "plan";
  const previous = old?.execution;
  const commandConflict = research && !!form.commands.trim();
  let commands: string[][] = [];
  let commandError = false;
  try {
    const saved = previous?.validationCommands;
    commands = saved && form.commands === saved.map(formatCommand).join("\n") ? saved : parseCommands(form.commands);
  } catch {
    commandError = true;
  }
  const problem = missing ? "原工作流模板不可用，请重新选择执行方式或模板。"
    : custom && workflowId !== TEAM ? "自定义分工需要按需分工模板。"
    : research && local ? "只读调研不能使用原目录，请改用隔离副本或空沙箱。"
    : workflowId === REVIEW && local ? "只读审查请改用隔离副本或空沙箱。"
    : commandConflict ? "只读调研不运行验收命令。请清空命令或更换执行方式。"
    : commandError ? "请检查验收命令，每行填写一条命令或一个 JSON 字符串数组。"
    : needsRepo && checkout !== "isolated_worktree" ? "此模板需要单个 Git 仓库的隔离副本。"
    : baselineChanged ? "仓库提交已变化，请确认是否使用当前版本。"
    : null;
  const keepWorkflow = old?.workflowId === workflowId;
  const approval = { planRequired, deliveryRequired };
  const spec: TaskSpec = {
    ...old,
    schemaVersion: old?.schemaVersion ?? 2,
    source, objective: form.objective.trim(),
    track: team ? "governed_workflow" : "fast_thread",
    workflowId,
    interactionMode: form.interaction,
    checkoutMode: checkout, permissionMode: access.permissionMode,
    defaultProfileId: form.profile || null,
    model: form.model.trim() || null,
    reasoningEffort: form.reasoningEffort.trim() || null,
    roleProfiles: team || keepWorkflow ? Object.fromEntries(Object.entries(form.roles).filter(([,id]) => id)) : {},
    acceptanceCriteria: form.criteria === old?.acceptanceCriteria.join("\n") ? old.acceptanceCriteria : lines(form.criteria),
    contextRefs: form.refs.map(item => item.ref),
    approval, deliverables: outputs, customNodes,
    execution: {
      runtime: "local_daemon", maxDurationSeconds: 3600, idleHibernateSeconds: 900,
      ...previous,
      workspacePath: path, baseCommit: scratch ? null : form.baseline ?? currentHead ?? null,
      maxParallelNodes: form.parallel,
      maxRepairAttempts: research ? 0 : previous?.maxRepairAttempts ?? 2,
      allowedPaths: form.allowed === previous?.allowedPaths?.join("\n") ? previous.allowedPaths : lines(form.allowed),
      repositoryRef: scratch ? null : form.project.trim() || null,
      targetBranch: scratch ? null : form.branch.trim() || null,
      validationCommands: commands,
    },
  };
  const workspaceBlocked = !scratch && (!preview || !!workspaceIssue(preview, checkout));
  const action = local ? "确认原目录修改…" : research ? "开始调研" : needsPlan ? "生成方案" : "启动";
  const input: CreateTaskInput = { title: form.title.trim() || compactTitle(spec.objective), spec };
  return {
    input, action, intent, research, team, workflowId, template, missing, custom, approval, needsPlan,
    checkout, local, scratch, outputs, mr, access, problem, workspaceBlocked, baselineChanged, currentHead,
  };
}

export type Launch = ReturnType<typeof resolveLaunch>;

export function unavailableAgent(spec: TaskSpec, profiles: AgentProfile[]) {
  if (!profiles.some(p => p.enabled)) return "暂无可用 Agent。可先存为草稿，再到「Agents」启用 Agent。";
  const ids = [spec.defaultProfileId, ...Object.values(spec.roleProfiles)];
  if (ids.some(id => id && !profiles.some(p => p.enabled && p.id === id))) {
    return "指定的 Agent 已停用或不存在，请在更多设置中重新选择。";
  }
  return null;
}
