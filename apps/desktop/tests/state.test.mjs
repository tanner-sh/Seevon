import assert from "node:assert/strict";
import test from "node:test";
import { createPatchQueue } from "../src/lib/patchQueue.ts";
import { createEventReader, mergeIssuePage } from "../src/lib/paging.ts";

test("切页冲刷标题时保留期间的正文和标签编辑", async () => {
  const writes = [];
  const queue = createPatchQueue(async (id, patch) => writes.push([id, patch]));
  queue.add("a", { title: "更新" });
  queue.add("a", { tags: [] });
  const saved = queue.flush("a");
  queue.add("a", { content: "新正文" });
  await Promise.all([saved, queue.flush("a")]);
  assert.deepEqual(writes, [["a", {title: "更新", tags: []}], ["a", { content: "新正文" }]]);
});

test("保存失败可重试，覆盖同名字段时最新输入优先", async () => {
  let fail = true;
  const queue = createPatchQueue(async (_, patch) => {
    if (fail) throw Error("offline");
    return patch;
  });
  queue.add("a", { title: "旧", tags: [] });
  await assert.rejects(queue.flush("a"), /offline/);
  fail = false;
  queue.add("a", { title: "新" });
  assert.deepEqual(await queue.flush("a"), {title: "新", tags: []});
  assert.equal(queue.pending("a"), undefined);
});

test("交错任务跨三页追到末尾，重复通知不重复追加", async () => {
  const history = Array.from({length:1201}, (_, i) => ({seq: 2*i+1}));
  const items = [];
  const reader = createEventReader(async (after,limit) => history.filter(e => e.seq > after).slice(0,limit),
    page => items.push(...page));
  await Promise.all([reader.refresh(),reader.refresh()]);
  assert.deepEqual(items, history);
});

test("请求期间收到末条新事件也会补拉", async () => {
  let reads = 0;
  const items = [];
  const reader = createEventReader(async () => [{seq: ++reads}], page => items.push(...page));
  await Promise.all([reader.refresh(),reader.refresh()]);
  assert.deepEqual(items,[{seq:1},{seq:2}]);
});

test("任务切换后丢弃迟到的分页响应", async () => {
  const reader = createEventReader(async () => [{seq:1}], () => assert.fail("stale"));
  const request = reader.refresh();
  reader.close();
  await request;
});

test("Epic 列表跨页和页内去重", () => {
  const previous = [{key:"A"}];
  const items = mergeIssuePage(previous, [{key:"A"},{key:"B"},{key:"B"}]);
  assert.deepEqual(items,[{key:"A"},{key:"B"}]);
  assert.deepEqual(mergeIssuePage(items,[]), items);
});

test("事件补拉失败可从原游标重试，重复数据只追加一次", async () => {
  const items = [];
  let attempt = 0;
  const reader = createEventReader(async after => {
    if (!attempt++) throw Error("offline");
    assert.equal(after, 0);
    return [{seq: 4}, {seq: 4}, {seq: 9}];
  }, page => items.push(...page));
  await assert.rejects(reader.refresh(), /offline/);
  await reader.refresh();
  assert.deepEqual(items, [{seq: 4}, {seq: 9}]);
});

import { createSummaryRefresh } from "../src/lib/summaryRefresh.ts";

test("笔记和知识库丢弃乱序响应与旧请求错误", () => {
  const refresh = createSummaryRefresh();
  const slow = refresh.begin();
  const staleError = refresh.begin();
  const current = refresh.begin();
  assert.deepEqual(current.finish([], () => 0), []);
  assert.equal(slow.finish([{id:"old"}], () => 0), undefined);
  assert.equal(staleError.fail(), false);
});

test("列表合并最新保存并重新排序，不复活已删除行或覆盖更新的服务端版本", () => {
  const refresh = createSummaryRefresh();
  const request = refresh.begin();
  for (const [id, updatedAt] of [["a",5], ["a",3], ["b",1], ["deleted",8]]) {
    refresh.remember({id, updatedAt});
  }
  const rows = [{id:"b", updatedAt:4}, {id:"a", updatedAt:1}];
  assert.deepEqual(request.finish(rows, (a,b) => b.updatedAt-a.updatedAt),
    [{id:"a",updatedAt:5},{id:"b",updatedAt:4}]);
});
