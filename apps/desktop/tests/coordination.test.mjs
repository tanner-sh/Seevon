import assert from "node:assert/strict";
import test from "node:test";
import {
  affectedNodes,
  annotationOwners,
  candidateSnapshots,
  layers,
  nodeState,
  nodeUsage,
  resumeModeLabel,
  turnSource,
  unresolved,
} from "../src/pages/intelligence/workflowView.ts";
import {
  addEditorNode,
  connectDependency,
  disconnectDependency,
  moveNodeToLayer,
  removeEditorNode,
  validateEditorGraph,
} from "../src/pages/intelligence/workflowGraph.ts";

const node = (id, dependsOn = []) => ({ id, dependsOn, role: "developer", writePaths: [id] });
const plan = [node("a"), node("b"), node("client", ["a"]), node("test", ["client", "b"])];

test("按依赖显示层级，孤立节点以及旧版残缺计划仍可检查", () => {
  assert.deepEqual(
    layers(plan).map((g) => g.map((n) => n.id)),
    [["a", "b"], ["client"], ["test"]],
  );
  const broken = [node("a", ["b"]), node("b", ["a"])];
  assert.deepEqual(layers(broken), [broken]);
});

test("改范围后只提示受影响的下游，改验收条件时全量复查", () => {
  const next = structuredClone(plan);
  next[0].writePaths = ["new"];
  assert.deepEqual([...affectedNodes(plan, next)], ["a", "client", "test"]);
  assert.equal(affectedNodes(plan, next, true).size, 4);
});

test("未知、部分报价和零费用三种情况有区别", () => {
  const known = { type: "usage", attemptId: "a", input: 100, output: 80, cost: 12500 };
  assert.match(nodeUsage([known], "not-a"), /用量未知/);
  assert.match(nodeUsage([known, { ...known, cost: null }], "a"), /360 tok · \$0\.0125（部分费用未知）/);
  assert.match(nodeUsage([{ ...known, cost: 0 }], "a"), /\$0\.0000$/);
});

test("批注归属仅采用当前集成的产物，混合和未知归属要求手选", () => {
  const events = [
    { type: "output", nodeId: "old", attemptId: "0", files: ["f"] },
    { type: "output", nodeId: "api", attemptId: "1", files: ["f", "g"] },
    { type: "output", nodeId: "web", attemptId: "2", files: ["g"] },
    { type: "integrated", candidate: "c", attempts: ["1", "2"] },
  ];
  assert.deepEqual(annotationOwners(events, ["f"], "old"), []);
  assert.deepEqual(annotationOwners(events, ["f"], "c"), ["api"]);
  assert.deepEqual(annotationOwners(events, ["g"], "c"), ["api", "web"]);
  assert.deepEqual(annotationOwners(events, ["f", "unknown"], "c"), []);
});

test("未解决意见跨版保留，只有明确解决才清空", () => {
  const feedback = { type: "feedback", id: "a", candidate: "old" };
  const events = [feedback, { type: "planRequest" }, { type: "resolved", id: "b", candidate: "new" }];
  assert.deepEqual(unresolved(events), [feedback]);
  assert.deepEqual(unresolved([...events, { type: "resolved", id: "a", candidate: "new" }]), []);
});

test("旧执行和失联进程不展示在线，驳回的审查不能显示已通过", () => {
  const attempt = { id: "id", nodeId: "a", runId: "r1", status: "running" };
  const view = {
    sessionLive: true,
    latestRun: { id: "r2" },
    aggregate: { workflow: [] },
    nodeAttempts: [attempt],
  };
  assert.equal(nodeState(view, node("a")), "待核实");
  attempt.status = "unknown";
  assert.equal(nodeState(view, node("a")), "待核实");
  attempt.status = "succeeded";
  view.aggregate.workflow = [{ type: "review", attemptId: "id", approved: false }];
  assert.equal(nodeState(view, { ...node("a"), role: "reviewer" }), "需修改");
});

test("并行流按节点和执行标识分开，快轨轮次仍按原样展示", () => {
  const id = "17426e04-c725-4ace-9ccb-bf20b5d92041";
  assert.deepEqual(turnSource("ui/" + id + "/turn-1"), { node: "ui", attempt: id });
  assert.equal(turnSource("claude-turn-1"), null);
});

test("拖拽工作流编辑器校验循环依赖、并行写路径冲突与分层重排", () => {
  let nodes = addEditorNode([], "developer");
  nodes = addEditorNode(nodes, "qa");
  assert.equal(validateEditorGraph(nodes).valid, true);
  const [a, b] = nodes;
  // 拖拽连接 a -> b 合法，再连 b -> a 应拒绝循环
  const linked = connectDependency(nodes, a.id, b.id);
  assert.equal(linked.error, null);
  const cyclic = connectDependency(linked.nodes, b.id, a.id);
  assert.match(cyclic.error ?? "", /循环依赖/);
  // 断开后若两并行节点声明重叠写路径应拦截
  const disconnected = disconnectDependency(linked.nodes, a.id, b.id);
  const overlapped = disconnected.map((n) => ({ ...n, writePaths: ["src/shared"] }));
  assert.equal(validateEditorGraph(overlapped).valid, false);
  // 拖拽至下游阶段变为串行后允许重叠写路径
  const serial = moveNodeToLayer(overlapped, b.id, 1);
  assert.equal(validateEditorGraph(serial).valid, true);
  assert.equal(removeEditorNode(serial, a.id).length, 1);
});

test("休眠态、会话续接模式与多方案比较状态正确区分", () => {
  const attempt = { id: "att-1", nodeId: "a", runId: "r1", status: "hibernated" };
  const view = {
    sessionLive: false,
    latestRun: { id: "r1" },
    task: { spec: { workflowId: "compare-candidates-v1" }, status: "AWAITING_APPROVAL" },
    aggregate: {
      workflow: [
        { type: "resumed", attemptId: "att-2", nodeId: "a", mode: "resume_session", fromAttemptId: "att-1" },
        { type: "resumed", attemptId: "att-3", nodeId: "a", mode: "fresh_with_summary", fromAttemptId: "att-2" },
        {
          type: "candidateEvaluated",
          nodeId: "candidate-a",
          attemptId: "ca",
          commit: "111",
          treeHash: "h1",
          files: ["a.rs"],
          validationPassed: true,
          validationSummary: "ok",
          diffSummary: "A",
        },
        {
          type: "candidateEvaluated",
          nodeId: "candidate-b",
          attemptId: "cb",
          commit: "222",
          treeHash: "h2",
          files: ["a.rs"],
          validationPassed: true,
          validationSummary: "ok",
          diffSummary: "B",
        },
      ],
    },
    nodeAttempts: [attempt],
  };
  assert.equal(nodeState(view, node("a")), "已休眠");
  assert.equal(nodeState(view, { ...node("integrate"), role: "integrator" }), "待选方案");
  assert.equal(resumeModeLabel(view.aggregate.workflow, "att-2"), "恢复原会话");
  assert.equal(resumeModeLabel(view.aggregate.workflow, "att-3"), "携带摘要新开");
  const snaps = candidateSnapshots(view.aggregate.workflow);
  assert.equal(snaps.length, 2);
  assert.equal(snaps.every((s) => !s.selected), true);
});
