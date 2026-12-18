import type { CheckoutMode, DeliverableKind, GroupRepoInput, RepositoryPreview, WorkspacePreview } from "../../api";

export function repoName(root: string) {
  return root.split(/[/\\]/).filter(Boolean).pop() ?? root;
}

export function memberFromPreview(repo: RepositoryPreview): GroupRepoInput {
  return {
    workspacePath: repo.root,
    expectedHead: repo.head ?? undefined,
    targetBranch: repo.defaultBranch ?? "",
  };
}

export function workspaceIssue(preview: WorkspacePreview, mode: CheckoutMode): string | null {
  if (mode === "scratch_workspace") return null;
  if (preview.container) return "请选择一个子仓库或创建多仓库任务组。";
  const repo = preview.repositories[0];
  if (!repo) return "未发现 Git 仓库。请重新选择目录，或清空目录使用临时沙箱。";
  if (!repo.head) return "仓库尚无可用提交，请重新选择。";
  if (mode === "in_place_local" && repo.root !== preview.path) return "子目录请使用独立 Worktree，原目录直改仅支持仓库根目录。";
  return null;
}

export function availableDeliverables(kinds: DeliverableKind[], scratch: boolean): DeliverableKind[] {
  const supported = scratch ? kinds.filter(k => k !== "patch" && k !== "merge_request") : kinds;
  return supported.length ? supported : ["summary"];
}
