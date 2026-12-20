import type { CheckoutMode, DeliverableKind, PermissionMode } from "../../api";

export function taskPermissions(
  mode: PermissionMode,
  checkout: CheckoutMode,
  deliverables: DeliverableKind[],
  workflow: string,
) {
  const inPlace = checkout === "in_place_local";
  const permissionMode = inPlace ? "supervised" : mode;
  const mustConfirm =
    inPlace ||
    workflow === "dynamic-v1" ||
    workflow === "compare-candidates-v1" ||
    deliverables.includes("merge_request");
  const autoArchive =
    !mustConfirm &&
    (permissionMode === "auto" || workflow === "research-v1") &&
    deliverables.every((k) => k === "summary" || k === "patch" || k === "test_report");
  return { permissionMode, mustConfirm, autoArchive };
}

export async function confirmTaskStart(checkout: CheckoutMode, path?: string | null) {
  if (checkout !== "in_place_local") return true;
  const { confirm } = await import("@tauri-apps/plugin-dialog");
  return confirm(`任务会直接修改「${path || "原目录"}」中的文件，写入立即生效，停止任务不会自动撤销。继续启动吗？`, {
    title: "确认原目录修改",
    kind: "warning",
    okLabel: "启动",
    cancelLabel: "取消",
  });
}
