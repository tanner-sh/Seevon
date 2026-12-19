import type { AppUpdateProgress, AppUpdateState } from "@seevon/types";

export function normalizeVersionText(raw: string | null | undefined): string {
  return (raw ?? "").trim().replace(/^[vV]/, "");
}

/** 是否应在侧栏展示轻量更新提示（跳过该版本后不再打扰；已下载就绪待重启时始终提示）。 */
export function hasPendingUpdateBadge(state: AppUpdateState | null): boolean {
  if (!state || !state.release) return false;
  if (state.phase === "ready") return true;
  if (state.phase === "available") {
    const skipped = normalizeVersionText(state.settings.skippedVersion);
    const target = normalizeVersionText(state.release.version);
    return !skipped || skipped !== target;
  }
  return false;
}

/** 计算下载百分比；总字节未知时返回 null，前端展示不确定进度条。 */
export function updateProgressPercent(progress: AppUpdateProgress | null): number | null {
  if (!progress || !progress.totalBytes || progress.totalBytes <= 0) return null;
  return Math.max(0, Math.min(100, Math.round((progress.downloadedBytes / progress.totalBytes) * 100)));
}
