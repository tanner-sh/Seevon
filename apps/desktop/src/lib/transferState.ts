import type { Service } from "../api";

export type Transfer = {
  id: string; attachmentId: string; batch: string; attempt: number; service: Service; source: string; name: string;
  upload: boolean; sent: number; total: number; speed: number; error: string; ended: number; linked: boolean;
  canRebind?: boolean;
  batchCounts?: { done: number; failed: number; cancelled: number } | null;
  phase: "disconnected" | "queued" | "running" | "saving" | "pausing" | "paused" | "cancelling" | "cancelled" | "done" | "failed" | "uncertain";
};
export const needsAction = (r: Transfer) => r.phase === "failed" || r.phase === "uncertain" || r.phase === "disconnected";
export const pending = (r: Transfer) => !needsAction(r) && r.phase !== "done" && r.phase !== "cancelled";
export const percent = (r: Transfer) => r.total ? Math.min(100, Math.floor(100 * r.sent / r.total)) + "%" : "";

export function completedBatches(before: Transfer[], after: Transfer[]) {
  const previous = new Map(before.map((row) => [row.id, row]));
  const changed = new Set<string>();
  for (const row of after) {
    const old = previous.get(row.id);
    if (old?.phase === row.phase && old.attempt === row.attempt) continue;
    if (!pending(row) && row.phase !== "disconnected") changed.add(row.batch);
  }
  return [...changed].map((key) => after.filter((r) => r.batch === key))
    .filter((batch) => !batch.some(pending) && (batch.some((r) => r.phase !== "cancelled") || !!batch[0].batchCounts?.done || !!batch[0].batchCounts?.failed));
}

export function batchSummary(batch: Transfer[]) {
  return batch[0]?.batchCounts ?? {
    done: batch.filter((r) => r.phase === "done").length,
    failed: batch.filter(needsAction).length,
    cancelled: batch.filter((r) => r.phase === "cancelled").length,
  };
}

export function toolbarStatus(rows: Transfer[]) {
  const active = rows.filter((r) => pending(r) && r.phase !== "paused");
  const paused = rows.filter((r) => r.phase === "paused").length;
  const uploads = active.filter((r) => r.upload).length;
  const count = active.length === 1 && active[0].phase === "running" && active[0].total
    ? percent(active[0]) : active.length || "";
  return { count, paused, uploads, downloads: active.length - uploads };
}
