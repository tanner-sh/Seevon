import test from "node:test";
import assert from "node:assert/strict";
import { batchSummary, toolbarStatus, completedBatches, pending, percent, needsAction } from "../src/lib/transferState.ts";

test("未知总量不展示百分比，保存中仍计入进行中任务", () => {
  assert.equal(percent({ sent: 925, total: 0 }), "");
  assert.equal(percent({ sent: 380, total: 1000 }), "38%");
  assert.equal(pending({ phase: "saving" }), true);
  assert.equal(needsAction({ phase: "uncertain" }), true);
});

test("同一批只在全部结束后汇总，重试按新尝试通知", () => {
  const a = { id: "a", batch: "group", phase: "done", attempt: 1 };
  const b = { ...a, id: "b", phase: "failed" };
  const c = { ...a, id: "c", phase: "running" };
  assert.deepEqual(completedBatches([], [a,b,c]), []);
  const complete = [a,b,{...c, phase:"done"}];
  assert.deepEqual(completedBatches([a,b,c], complete), [complete]);
  assert.deepEqual(completedBatches(complete, structuredClone(complete)), []);
  const retry = [a,{...b, attempt:2},complete[2]];
  assert.deepEqual(completedBatches(complete, retry), [retry]);
  assert.deepEqual(completedBatches(complete, []), []);
});

test("单独取消时不报失败，另一个批次可以独立完成", () => {
  const a = { id: "x", batch: "one", phase: "cancelled" };
  const b = { id: "y", batch: "two", phase: "done" };
  assert.deepEqual(completedBatches([], [a,b]), [[b]]);
});

test("清除历史不影响批次汇总，重试使用最新计数", () => {
  const row = { id: "b", batch: "g", phase: "failed", upload: true, batchCounts: { done: 1, failed: 1, cancelled: 0 } };
  assert.equal(batchSummary([row]).done, 1);
  const retry = { ...row, phase: "done", attempt: 2, batchCounts: { done: 2, failed: 0, cancelled: 0 } };
  assert.deepEqual(batchSummary(completedBatches([row], [retry])[0]), retry.batchCounts);
});

test("顶栏单列暂停数，连接失效时不显示下载失败通知", () => {
  const paused = { id: "a", phase: "paused", upload: false };
  const upload = { id: "b", phase: "running", upload: true, sent: 7, total: 10 };
  assert.deepEqual(toolbarStatus([paused, upload]), { count: "70%", paused: 1, uploads: 1, downloads: 0 });
  assert.equal(toolbarStatus([paused]).count, "");
  const lost = { ...paused, phase: "disconnected" };
  assert.equal(needsAction(lost), true);
  assert.deepEqual(completedBatches([paused], [lost]), []);
});
