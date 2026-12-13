import { useEffect, useRef, useSyncExternalStore } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, isDesktopRuntime, SETTINGS_CHANGED_EVENT, type Service } from "../api";
import { guarded, toast } from "../components/Toast";

import { completedBatches, needsAction, pending, percent, type Transfer } from "./transferState";
export { needsAction, pending, percent, type Transfer } from "./transferState";
export const showTransfers = (id = "") => api.transport.request<void>("transfer_show", { id });
export const act = (id: string, action: string) => api.transport.request<void>("transfer_action", { id, action });
export const enqueueUploads = (service: Service, source: string, paths: string[]) =>
  api.transport.request<void>("transfer_upload", { service, source, paths });

let rows: Transfer[] = [];
let baseline: Transfer[] | null = null;
let started = false;
let loading = false;
let dirty = false;
let accountVersion = 0;
const listeners = new Set<() => void>();
const snapshot = () => rows;

// A single subscription per webview. An invalidation during a snapshot read schedules a second read.
async function refresh() {
  dirty = true;
  if (loading) return;
  loading = true;
  try {
    while (dirty) {
      dirty = false;
      const version = accountVersion;
      const [, next] = await api.transport.request<[number, Transfer[]]>("transfer_list");
      if (version !== accountVersion) continue;
      baseline ??= next;
      rows = next;
      listeners.forEach((notify) => notify());
    }
  } catch {
    window.setTimeout(refresh, 3000);
  } finally {
    loading = false;
  }
}
function subscribe(notify: () => void) {
  listeners.add(notify);
  if (!started && isDesktopRuntime()) {
    started = true;
    void listen("transfers-changed", refresh).then(refresh, () => { window.setInterval(refresh, 1500); });
    api.subscribe(SETTINGS_CHANGED_EVENT, () => {
      accountVersion++;
      baseline = null;
      rows = [];
      listeners.forEach((fn) => fn());
      void refresh();
    });
    window.addEventListener("focus", refresh);
  }
  return () => { listeners.delete(notify); };
}
export function useTransfers() {
  return useSyncExternalStore(subscribe, snapshot);
}

export function useDownloadLabel(service: Service, source: string, id: string, name: string) {
  return useSyncExternalStore(subscribe, () => {
    const task = rows.find((r) => !r.upload && r.service === service && r.source === source &&
      (r.attachmentId ? r.attachmentId === id : r.name === name) && pending(r));
    if (!task) return "";
    if (task.phase === "paused") return "已暂停";
    if (task.phase === "queued") return "排队中";
    if (task.phase === "saving") return "保存中";
    return percent(task) || "下载中";
  });
}

export function useUploaded(service: Service, source: string, reload: () => void) {
  const latest = useSyncExternalStore(subscribe, () => rows.filter((r) => r.upload && r.service === service && r.source === source && r.phase === "done")
    .reduce((t, r) => Math.max(t, r.ended), 0));
  const callback = useRef(reload);
  callback.current = reload;
  const previous = useRef(latest);
  useEffect(() => {
    if (latest > previous.current) callback.current();
    previous.current = latest;
  }, [latest, source]);
}

export function notifyChanges(before: Transfer[], after: Transfer[]) {
  if (after === baseline) return;
  for (const batch of completedBatches(before, after)) {
    const row = batch.find(needsAction) ?? batch[0];
    if (row.upload) {
      const failed = batch.filter(needsAction).length;
      const done = batch.filter((r) => r.phase === "done").length;
      toast(`已上传 ${done} 个附件${failed ? `，${failed} 个需处理` : ""}`, !!failed,
        { label: "查看", run: guarded(() => showTransfers(row.id)) });
    } else if (row.phase === "done") {
      toast(`${row.name} 已保存`, false, { label: "在文件夹中显示", run: guarded(() => act(row.id, "reveal")) });
    } else {
      toast(`${row.name} 下载失败`, true, { label: "查看", run: guarded(() => showTransfers(row.id)) });
    }
  }
}
