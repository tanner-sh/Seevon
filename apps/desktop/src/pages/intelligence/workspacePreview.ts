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

/** Suggestions use the local task text only. They never select files for sharing. */
export function suggestedGuides(preview: WorkspacePreview | undefined, objective: string) {
  return (preview?.projectGuides ?? []).filter(name => {
    switch (name) {
      case "AGENTS.md":
      case "PRODUCT.md":
        return true;
      case "docs/agents/ui.md":
        return /界面|页面|前端|样式|布局|交互|组件|按钮|视觉|主题|弹窗|\b(ui|ux|css|react)\b/i.test(objective);
      case "docs/agents/verification.md":
        return /测试|验收|验证|回归|构建|发布|打包|\b(ci|tests?|build|release)\b/i.test(objective);
      default:
        return false;
    }
  });
}

export interface ReferenceDraft {
  name: string;
  body: string;
  share: boolean;
}

export function sharedReferences(drafts: ReferenceDraft[]): Record<string, string> {
  return Object.fromEntries(drafts.filter(d => d.share).map(d => [d.name, d.body]));
}

export async function addReferenceDrafts(drafts: ReferenceDraft[], files: File[]): Promise<ReferenceDraft[]> {
  const next = [...drafts];
  const decoder = new TextDecoder("utf-8", { fatal: true });
  const encoder = new TextEncoder();
  let bytes = drafts.reduce((n, d) => n + encoder.encode(d.body).length, 0);
  for (const file of files) {
    bytes += file.size;
    if (next.length >= 8 || bytes > 32768) throw new Error("共享参考最多 8 份，合计不超过 32 KiB。");
    if (next.some(d => d.name === file.name)) throw new Error("参考文件重名，请移除旧版本后再添加。");
    if (encoder.encode(file.name).length > 160 || /[/\\\p{Cc}]/u.test(file.name)) {
      throw new Error("文件名不能含路径分隔符或控制字符，且不能超过 160 个 UTF-8 字节。");
    }
    if (!/^[^.].*\.(md|txt|java|ts|tsx|js|jsx|sql|rs|py|go|vue|csv)$/i.test(file.name)) {
      throw new Error("请选择说明文档或源码文本，不能导入隐藏配置文件。");
    }
    const buffer = await file.arrayBuffer();
    let body: string;
    try {
      body = decoder.decode(buffer);
    } catch {
      throw new Error("共享参考仅支持 UTF-8 文本。");
    }
    if (body.includes("\0")) throw new Error("共享参考仅支持 UTF-8 文本。");
    next.push({name: file.name, body, share: false});
  }
  return next;
}
