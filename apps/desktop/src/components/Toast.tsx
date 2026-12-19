import { useEffect, useState } from "react";
import { errorMessage } from "../api";

const TOAST_EVENT = "seevon-toast";
const PROGRESS_EVENT = "seevon-toast-progress";
const TOAST_MS = 2400;

interface ProgressEventDetail {
  action: "upsert" | "finish";
  id: string;
  message?: string;
  fraction?: number | null;
}

/** 在窗口底部短暂显示一条提示（复制成功、已添加待办等）。 */
type ToastAction = { label: string; run: () => unknown };
export function toast(message: string, error = false, action?: ToastAction) {
  window.dispatchEvent(new CustomEvent(TOAST_EVENT, { detail: { message, error, action } }));
}

/** 在窗口底部显示可更新的持久进度提示条（附件上传、大文件下载/复制）。 */
export const toastProgress = {
  begin(id: string, message: string, fraction: number | null = 0) {
    window.dispatchEvent(new CustomEvent<ProgressEventDetail>(PROGRESS_EVENT, { detail: { action: "upsert", id, message, fraction } }));
  },
  update(id: string, message: string, fraction: number | null) {
    window.dispatchEvent(new CustomEvent<ProgressEventDetail>(PROGRESS_EVENT, { detail: { action: "upsert", id, message, fraction } }));
  },
  finish(id: string) {
    window.dispatchEvent(new CustomEvent<ProgressEventDetail>(PROGRESS_EVENT, { detail: { action: "finish", id } }));
  },
};

/** 包装菜单、按钮的异步操作：失败时提示错误。 */
export const guarded = (action: () => unknown) => () =>
  Promise.resolve()
    .then(action)
    .catch((e) => toast(`操作失败：${errorMessage(e)}`, true));

export function Toasts() {
  const [items, setItems] = useState<{ id: number; message: string; error: boolean; action?: ToastAction }[]>([]);
  const [progress, setProgress] = useState<{ id: string; message: string; fraction: number | null }[]>([]);

  useEffect(() => {
    let seq = 0;
    const onToast = (e: Event) => {
      const { message, error, action } = (e as CustomEvent<{ message: string; error: boolean; action?: ToastAction }>).detail;
      const id = ++seq;
      setItems((list) => [...list.slice(-2), { id, message, error, action }]);
      window.setTimeout(() => setItems((list) => list.filter((t) => t.id !== id)), error ? TOAST_MS * 2 : TOAST_MS);
    };
    const onProgress = (e: Event) => {
      const detail = (e as CustomEvent<ProgressEventDetail>).detail;
      if (detail.action === "finish") {
        setProgress((list) => list.filter((p) => p.id !== detail.id));
      } else {
        setProgress((list) => {
          const next = { id: detail.id, message: detail.message ?? "", fraction: detail.fraction ?? null };
          const idx = list.findIndex((p) => p.id === detail.id);
          if (idx >= 0) {
            const copy = [...list];
            copy[idx] = next;
            return copy;
          }
          return [...list.slice(-2), next];
        });
      }
    };
    window.addEventListener(TOAST_EVENT, onToast);
    window.addEventListener(PROGRESS_EVENT, onProgress);
    return () => {
      window.removeEventListener(TOAST_EVENT, onToast);
      window.removeEventListener(PROGRESS_EVENT, onProgress);
    };
  }, []);

  if (items.length === 0 && progress.length === 0) return null;
  return (
    <div className="toasts">
      {progress.map((p) => {
        const pct = p.fraction !== null ? Math.round(Math.max(0, Math.min(1, p.fraction)) * 100) : null;
        return (
          <div key={p.id} className="toast toast-progress" role="status">
            <div className="toast-progress-row">
              <span className="ellipsis">{p.message}</span>
              {pct !== null && <span className="toast-pct">{pct}%</span>}
            </div>
            <div className="toast-bar">
              <div className={`toast-bar-fill${pct === null ? " indeterminate" : ""}`} style={pct !== null ? { width: `${pct}%` } : undefined} />
            </div>
          </div>
        );
      })}
      {items.map((t) => (
        <div key={t.id} className={`toast${t.error ? " error" : ""}`} role={t.error ? "alert" : "status"}>
          {t.message}
          {t.action && (
            <button
              type="button"
              className="transfer-link"
              onClick={() => {
                t.action?.run();
                setItems((list) => list.filter((i) => i.id !== t.id));
              }}
            >
              {t.action.label}
            </button>
          )}
        </div>
      ))}
    </div>
  );
}
