import assert from "node:assert/strict";
import test from "node:test";
import { availableDeliverables, memberFromPreview, repoName, workspaceIssue } from "../src/pages/intelligence/workspacePreview.ts";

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
