import assert from "node:assert/strict";
import test from "node:test";
import { addReferenceDrafts, availableDeliverables, memberFromPreview, repoName, sharedReferences, suggestedGuides, workspaceIssue } from "../src/pages/intelligence/workspacePreview.ts";

const repo = { root: "/work/sim_fe", head: "01234", branch: "dev", defaultBranch: "release", dirty: true };

test("预检区分父目录、仓库根和子目录", () => {
  const preview = { path: "/work", container: true, repositories: [repo] };
  assert.match(workspaceIssue(preview, "isolated_worktree"), /子仓库/);
  preview.container = false;
  preview.path = repo.root;
  assert.equal(workspaceIssue(preview, "in_place_local"), null);
  preview.path += "/src";
  assert.match(workspaceIssue(preview, "in_place_local"), /独立 Worktree/);
  assert.equal(workspaceIssue(preview, "isolated_worktree"), null);
  preview.repositories = [];
  assert.match(workspaceIssue(preview, "in_place_local"), /未发现/);
  assert.equal(workspaceIssue(preview, "scratch_workspace"), null);
});

test("独立提交与 MR 目标分支分别保存，不臆测 main", () => {
  assert.deepEqual(memberFromPreview(repo), {workspacePath: repo.root, expectedHead: repo.head, targetBranch: "release"});
  assert.equal(memberFromPreview({...repo, defaultBranch: null}).targetBranch, "");
  assert.equal(repoName("C:\\projects\\sim_fe"), "sim_fe");
});

test("沙箱交付不生成 Git 补丁或合并请求", () => {
  const kinds = ["patch", "merge_request"];
  assert.deepEqual(availableDeliverables(kinds, true), ["summary"]);
  assert.deepEqual(availableDeliverables([...kinds, "document"], true), ["document"]);
  assert.deepEqual(availableDeliverables(kinds, false), kinds);
});

test("只推荐实际发现且相关的规范，缺少新字段的旧服务仍可用", () => {
  const preview = {projectGuides:["AGENTS.md","PRODUCT.md","docs/agents/ui.md","docs/agents/verification.md","other.md"]};
  assert.deepEqual(suggestedGuides(undefined, "页面测试"), []);
  assert.deepEqual(suggestedGuides({}, "界面"), []);
  assert.deepEqual(suggestedGuides(preview, "重命名"), preview.projectGuides.slice(0, 2));
  assert.deepEqual(suggestedGuides(preview, "修改 UI 并补测试"), preview.projectGuides.slice(0, 4));
  assert.deepEqual(suggestedGuides({projectGuides:["docs/agents/ui.md"]}, "build"), []);
});

test("预览不发送正文，勾选、取消、移除再添加均以当前选择为准", async () => {
  const file = new File(["示例规范"], "AGENTS.md");
  const drafts = await addReferenceDrafts([], [file, new File(["未选文本"], "PRODUCT.md")]);
  assert.deepEqual(sharedReferences(drafts), {});
  drafts[0].share = true;
  assert.deepEqual(sharedReferences(drafts), {"AGENTS.md":"示例规范"});
  drafts[0].share = false;
  assert.deepEqual(sharedReferences(drafts), {});
  const replaced = await addReferenceDrafts(drafts.slice(1), [file]);
  assert.deepEqual(sharedReferences(replaced), {});
});

test("共享参考限制 UTF-8 字节数、文件数和文件名，整批失败不改变原选择", async () => {
  const first = [{name:"api.ts", body:"甲", share:true}];
  const ok = await addReferenceDrafts(first, [new File(["a".repeat(32765)], "a.md")]);
  await assert.rejects(addReferenceDrafts(ok, [new File(["a"],"b.md")]), /32 KiB/);
  await assert.rejects(addReferenceDrafts(first, Array.from({length:8}, (_,i) => new File(["a"], i+".txt"))), /8 份/);
  await assert.rejects(addReferenceDrafts(first, [new File(["draft"],"a.md"), new File(["x"],"api.ts")]), /重名/);
  for (const input of [new Uint8Array([255]), "x\0y"]) {
    await assert.rejects(addReferenceDrafts(first, [new File([input],"a.md")]), /UTF-8/);
  }
  await assert.rejects(addReferenceDrafts(first, [new File(["x"],".private.md")]), /隐藏/);
  for (const name of ["文".repeat(53) + ".md", "path\\file.md", "file\t.md"]) {
    await assert.rejects(addReferenceDrafts(first, [new File(["x"], name)]), /文件名/);
  }
  assert.deepEqual(sharedReferences(first), {"api.ts":"甲"});
});
