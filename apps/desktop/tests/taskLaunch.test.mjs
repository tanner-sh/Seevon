import assert from "node:assert/strict";
import test from "node:test";
import {
  changeDirectory, chooseIntent, initialLaunch, resolveLaunch, unavailableAgent,
} from "../src/pages/intelligence/taskLaunch.ts";

const config = { defaultWorkspacePath: "atlas", defaultCheckoutMode: "isolated_worktree", defaultPermissionMode: "auto" };
const templates = [
  { id: "fast-thread-v1", track: "fast_thread", defaultDeliverables: ["patch", "test_report"] },
  { id: "code-review-v1", track: "fast_thread", defaultDeliverables: ["summary"] },
  { id: "dynamic-v1", track: "governed_workflow", defaultDeliverables: ["patch", "test_report", "merge_request"] },
  { id: "software-delivery-v1", track: "governed_workflow", defaultDeliverables: ["patch", "merge_request"] },
];
const repo = { path: "atlas", repositories: [{ root: "atlas", head: "base" }] };
const fresh = initialLaunch(undefined, undefined, config);
const launch = patch => resolveLaunch({ ...fresh, ...patch }, templates, repo);

test("按目标推断调研和构建，手选只读或先出方案始终优先", () => {
  const ask = launch({ objective: "为什么登录会超时？" });
  assert.equal(ask.input.title, "为什么登录会超时");
  assert.equal(ask.workflowId, "research-v1");
  assert.equal(ask.action, "开始调研");
  assert.deepEqual(ask.outputs, ["summary", "test_report"]);
  assert.equal(ask.input.spec.execution.maxRepairAttempts, 0);
  assert.equal(ask.input.spec.execution.baseCommit, "base");
  assert.equal(ask.approval.deliveryRequired, false);
  const write = { objective: "分析并修复登录超时" };
  assert.equal(launch(write).workflowId, "fast-thread-v1");
  assert.equal(launch({ ...write, ...chooseIntent("research") }).workflowId, "research-v1");
  assert.equal(launch({ objective: "为什么？", ...chooseIntent("build") }).intent, "build");
  const plan = launch({ ...write, ...chooseIntent("plan") });
  assert.equal(plan.action, "生成方案");
  assert.equal(plan.input.spec.interactionMode, "plan");
  assert.equal(plan.approval.planRequired, true);
  assert.equal(plan.approval.deliveryRequired, false);
});

test("本次明确清空目录优先于迟到的偏好，沙箱不携带仓库、补丁或 MR", () => {
  for (const form of [
    { ...fresh, ...changeDirectory("") },
    initialLaunch({ workspacePath: "" }, undefined, config),
    initialLaunch({ checkoutMode: "scratch_workspace" }, undefined, config),
  ]) {
    const { input: { spec }, workspaceBlocked } = launch({ ...form, outputs: ["patch", "merge_request"] });
    assert.equal(spec.checkoutMode, "scratch_workspace");
    assert.equal(spec.execution.workspacePath, null);
    assert.equal(spec.execution.baseCommit, null);
    assert.deepEqual(spec.deliverables, ["summary"]);
    assert.equal(workspaceBlocked, false);
  }
  assert.equal(initialLaunch(undefined, { spec: { approval: {}, acceptanceCriteria: [] } }, config).path, "");
  assert.equal(changeDirectory("another").checkout, "isolated_worktree");
  const explicit = initialLaunch({ workspacePath: "other" }, undefined, { ...config, defaultCheckoutMode: "in_place_local" });
  assert.equal(explicit.checkout, "isolated_worktree");
});

test("工作区检查未完成、多仓、原位子目录和过期基线均不可直接启动", () => {
  for (const preview of [undefined, { ...repo, container: true }, { repositories: [] }]) {
    assert.ok(resolveLaunch(fresh, templates, preview).workspaceBlocked);
  }
  const local = { ...fresh, checkout: "in_place_local", delivery: false };
  assert.ok(resolveLaunch(local, templates, { ...repo, path: "atlas/src" }).workspaceBlocked);
  assert.equal(launch(local).input.spec.permissionMode, "supervised");
  assert.ok(launch(local).approval.deliveryRequired);
  assert.match(launch({ ...local, objective: "为什么？" }).problem, /原目录/);
  assert.match(launch({ baseline: "old" }).problem, /提交已变化/);
  assert.equal(launch({ baseline: "base" }).problem, null);
});

test("来源保留确认，手工引用可独立清空，审查 MR 不默认新建 MR", () => {
  const source = { kind: "gitlab", refId: "example!12" };
  const seed = { source, contextRefs: ["doc:a"], workflowId: "code-review-v1", objective: "审查修改" };
  const form = initialLaunch(seed, undefined, config);
  const result = resolveLaunch({ ...form, refs: [] }, templates, repo, undefined, seed);
  assert.deepEqual(result.input.spec.source, source);
  assert.deepEqual(result.input.spec.contextRefs, []);
  assert.deepEqual(result.outputs, ["summary"]);
  assert.equal(result.approval.deliveryRequired, true);
  assert.equal(result.workflowId, "code-review-v1");
  const jira = { source: { kind: "jira", refId: "DEMO-1" }, objective: "为什么？" };
  assert.ok(resolveLaunch(initialLaunch(jira), templates, undefined, undefined, jira).approval.deliveryRequired);
});

test("多角色与 MR 模板保留审批，缺失模板须显式重选", () => {
  const team = launch({ ...chooseIntent("team"), delivery: false, plan: false });
  assert.equal(team.input.spec.track, "governed_workflow");
  assert.deepEqual(team.approval, { planRequired: true, deliveryRequired: true });
  assert.match(launch({ ...chooseIntent("team"), ...changeDirectory("") }).problem, /隔离副本/);
  const seed = { workflowId: "software-delivery-v1" };
  const explicit = resolveLaunch(initialLaunch(seed, undefined, config), templates, repo, undefined, seed);
  assert.equal(explicit.team, true);
  assert.ok(explicit.mr && explicit.approval.deliveryRequired);
  const template = chooseIntent("team", templates[3]);
  assert.ok(launch(template).mr);
  assert.equal(launch({ ...template, ...chooseIntent("build") }).mr, false);
  const mr = launch({ outputs: ["merge_request"], project: "example/atlas", branch: "main", delivery: false, ...chooseIntent("plan") });
  assert.equal(mr.input.spec.execution.repositoryRef, "example/atlas");
  assert.equal(mr.input.spec.execution.targetBranch, "main");
  assert.ok(mr.approval.deliveryRequired);
  const missing = initialLaunch({ workflowId: "retired" });
  assert.match(launch(missing).problem, /模板不可用/);
  assert.equal(launch({ ...missing, ...chooseIntent("build") }).problem, null);
});

test("旧草稿保留审批、节点、角色、路径及结构化参数，清空后才删除命令", () => {
  const spec = launch({ ...chooseIntent("team"), objective: "修复登录" }).input.spec;
  Object.assign(spec, {
    schemaVersion: 1, interactionMode: "plan", customNodes: [{ id: "step" }],
    roleProfiles: { reviewer: "audit" }, acceptanceCriteria: ["一行\n另一行"],
  });
  Object.assign(spec.execution, {
    validationCommands: [["runner", "two words", "", "a\\b"], ["check"]],
    maxParallelNodes: 3, allowedPaths: ["src/web"], worktreeRecipe: "example",
    allowedDomains: ["example.org"], maxRepairAttempts: 4,
  });
  const draft = { spec, objective: spec.objective, title: "旧任务" };
  const form = initialLaunch(undefined, draft, { ...config, defaultWorkspacePath: "other" });
  const edit = patch => resolveLaunch({ ...form, ...patch }, templates, repo, draft);
  assert.deepEqual(edit({}).input.spec, spec);
  assert.deepEqual(edit({ commands: "" }).input.spec.execution.validationCommands, []);
  assert.match(edit({ commands: '["bad", 1]' }).problem, /验收命令/);
  assert.match(edit({ ...chooseIntent("build") }).problem, /自定义分工/);
  assert.match(launch({ ...chooseIntent("research"), commands: "check" }).problem, /不运行验收命令/);
});

test("旧版方案标记互不覆盖，实际任一标记均需方案审批", () => {
  for (const interactionMode of ["plan", "build"]) {
    const spec = launch({ objective: "执行" }).input.spec;
    spec.interactionMode = interactionMode;
    spec.approval.planRequired = interactionMode === "build";
    const draft = { spec, objective: spec.objective };
    const result = resolveLaunch(initialLaunch(undefined, draft), templates, repo, draft);
    assert.deepEqual(result.input.spec, spec);
    assert.equal(result.action, "生成方案");
  }
});

test("可构造草稿，启动前拒绝无可用 Agent、已停用角色和已删除的指定 Agent", () => {
  const { spec } = launch({ ...chooseIntent("team"), roles: { reviewer: "audit" } }).input;
  const active = { id: "main", enabled: true };
  assert.match(unavailableAgent(spec, []), /暂无/);
  assert.match(unavailableAgent(spec, [active, { id: "audit", enabled: false }]), /停用/);
  assert.equal(unavailableAgent(spec, [active, { id: "audit", enabled: true }]), null);
  assert.match(unavailableAgent({ ...spec, roleProfiles: {}, defaultProfileId: "gone" }, [active]), /不存在/);
});

test("任务创建与草稿往返保留单次模型与思考深度覆盖", () => {
  const created = launch({ objective: "排查性能", model: " deepseek-v4-pro ", reasoningEffort: " max " });
  assert.equal(created.input.spec.model, "deepseek-v4-pro");
  assert.equal(created.input.spec.reasoningEffort, "max");

  const draft = { spec: created.input.spec, objective: created.input.spec.objective, title: "性能排查" };
  const reopened = initialLaunch(undefined, draft, config);
  assert.equal(reopened.model, "deepseek-v4-pro");
  assert.equal(reopened.reasoningEffort, "max");

  const cleared = resolveLaunch({ ...reopened, model: "  ", reasoningEffort: "" }, templates, repo, draft);
  assert.equal(cleared.input.spec.model, null);
  assert.equal(cleared.input.spec.reasoningEffort, null);
});
