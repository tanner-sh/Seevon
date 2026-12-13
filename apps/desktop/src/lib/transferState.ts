import type { Service } from "../api";

export type Transfer = {
  id: string; attachmentId: string; batch: string; attempt: number; service: Service; source: string; name: string;
  upload: boolean; sent: number; total: number; speed: number; error: string; ended: number; linked: boolean;
  phase: "queued" | "running" | "saving" | "pausing" | "paused" | "cancelling" | "cancelled" | "done" | "failed" | "uncertain";
};
export const needsAction = (r: Transfer) => r.phase === "failed" || r.phase === "uncertain";
export const pending = (r: Transfer) => !needsAction(r) && r.phase !== "done" && r.phase !== "cancelled";
export const percent = (r: Transfer) => r.total ? Math.min(100, Math.floor(100 * r.sent / r.total)) + "%" : "";

export function completedBatches(before: Transfer[], after: Transfer[]) {
  const previous = new Map(before.map((row) => [row.id, row]));
  const changed = new Set<string>();
  for (const row of after) {
    const old = previous.get(row.id);
    if (old?.phase === row.phase && old.attempt === row.attempt) continue;
    if (!pending(row)) changed.add(row.batch);
  }
  return [...changed].map((key) => after.filter((r) => r.batch === key))
    .filter((batch) => !batch.some(pending) && batch.some((r) => r.phase !== "cancelled"));
}
