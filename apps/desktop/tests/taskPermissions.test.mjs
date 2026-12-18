import assert from "node:assert/strict";
import test from "node:test";
import { taskPermissions } from "../src/pages/intelligence/taskPermissions.ts";
import { researchFollowup } from "../src/pages/intelligence/research.ts";

test("隔离和临时任务只自动归档本地成果，保留较低权限", () => {
  for (const checkout of ["isolated_worktree", "scratch_workspace"]) {
    const local = ["summary", "test_report", "patch"];
    assert.ok(taskPermissions("auto", checkout, local, "fast-thread-v1").autoArchive);
    assert.ok(taskPermissions("auto", checkout, local, "software-delivery-v1").autoArchive);
    for (const mode of ["auto_edit", "supervised"]) {
      const access = taskPermissions(mode, checkout, local, "fast-thread-v1");
      assert.equal(access.permissionMode, mode);
      assert.equal(access.autoArchive, false);
    }
    assert.equal(taskPermissions("auto", checkout, ["document"], "fast-thread-v1").autoArchive, false);
    assert.equal(taskPermissions("auto", checkout, ["merge_request"], "fast-thread-v1").mustConfirm, true);
    for (const flow of ["dynamic-v1", "compare-candidates-v1"]) {
      assert.equal(taskPermissions("auto", checkout, local, flow).mustConfirm, true);
    }
  }
});

test("原目录锁定逐步审批，追问继承原权限", () => {
  const access = taskPermissions("auto", "in_place_local", ["patch"], "fast-thread-v1");
  assert.equal(access.permissionMode, "supervised");
  assert.ok(access.mustConfirm && !access.autoArchive);
  for (const permissionMode of ["auto", "supervised", "auto_edit"]) {
    const task = { id: "one", spec: { permissionMode, execution: {} } };
    assert.equal(researchFollowup(task, "why", "agent").permissionMode, permissionMode);
  }
});
