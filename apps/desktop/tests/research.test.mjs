import assert from "node:assert/strict";
import test from "node:test";
import {
  answerTurn,
  compactTitle,
  isEmptyPatch,
  reconcileAnswer,
  researchFollowup,
  suggestsResearch,
} from "../src/pages/intelligence/research.ts";

test("问题自动分流，明确修改要求留在构建模式", () => {
  assert.equal(suggestsResearch("看一下目前系统的结算逻辑是怎么样的"), true);
  assert.equal(suggestsResearch("解释一下如何实现缓存，不要修改文件"), true);
  assert.equal(suggestsResearch("分析失败原因，并修复它"), false);
  assert.equal(suggestsResearch("请实现一个导出按钮，可以吗？"), false);
  assert.equal(compactTitle("看一下目前系统的结算逻辑是怎么样的"), "系统的结算逻辑");
  assert.equal(compactTitle("看看"), "看看");
});

test("跨页回放合并检查点之前的分段回答，保留工具记录和同文的下一轮", () => {
  const message = (text) => ({ kind: "agent", turnId: "actual", streamKind: "assistant", text });
  const page = [{ kind: "turn", turnSeq: 1 }, message("A"), { kind: "tool" }, message("B")];
  const replay = [...page, { kind: "checkpoint" }];
  assert.ok(reconcileAnswer(replay, 1, "turn-1", "AB"));
  assert.deepEqual(
    replay.map((i) => i.kind),
    ["turn", "agent", "tool", "checkpoint"],
  );
  assert.equal(replay[1].text, "AB");
  assert.equal(page[1].text, "A");
  replay.push({ kind: "turn", turnSeq: 2 });
  assert.equal(reconcileAnswer(replay, 2, "turn-2", "AB"), false);
  replay.push(message("AB"));
  assert.equal(reconcileAnswer(replay, 2, "turn-2", "AB"), true);
  assert.equal(reconcileAnswer(replay, 2, "turn-2", "other"), false);
});

test("关联追问保留版本和 Agent，隔离来源任务的写入与对外交付", () => {
  const task = {
    id: "task-a",
    spec: {
      checkoutMode: "in_place_local",
      execution: { workspacePath: "repo" },
      deliverables: ["merge_request"],
    },
  };
  const spec = researchFollowup(task, "why?", "agent", "base");
  assert.equal(spec.checkoutMode, "isolated_worktree");
  assert.equal(spec.execution.baseCommit, "base");
  assert.equal(spec.workflowId, "research-v1");
  assert.equal(spec.defaultProfileId, "agent");
  assert.deepEqual(spec.contextRefs, ["task:task-a"]);
  assert.deepEqual(spec.deliverables, ["summary", "test_report"]);
  assert.equal(spec.permissionMode, "supervised");
  assert.equal(spec.approval.deliveryRequired, false);
  assert.equal(task.spec.checkoutMode, "in_place_local");
  task.spec.checkoutMode = "scratch_workspace";
  assert.equal(researchFollowup(task, "why?", "agent").execution.workspacePath, null);
});

test("回执区分历史空补丁、未知大小、报告和普通摘要", () => {
  assert.equal(isEmptyPatch({ kind: "patch", receiptJson: '{"patchBytes":0}' }), true);
  assert.equal(isEmptyPatch({ kind: "patch", receiptJson: '{"patchBytes":24}' }), false);
  assert.equal(isEmptyPatch({ kind: "patch", receiptJson: "{" }), false);
  assert.equal(answerTurn({ kind: "summary", receiptJson: '{"answerTurn":2}' }), 2);
  assert.equal(answerTurn({ kind: "summary", receiptJson: "{}" }), undefined);
});
