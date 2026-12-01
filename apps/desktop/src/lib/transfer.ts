import { api, TRANSFER_PROGRESS_EVENT, type TransferProgress } from "../api";
import { toastProgress } from "../components/Toast";

export function nextTransferId(prefix: string): string {
  return `${prefix}-${crypto.randomUUID()}`;
}

/** 订阅单次传输任务（上传或下载）的字节级进度，并自动同步到底部进度提示条与可选内联回调。 */
export async function runWithTransferProgress<T>(
  options: {
    prefix: string;
    label: string;
    showToast?: boolean;
    onProgress?: (p: TransferProgress) => void;
  },
  task: (transferId: string) => Promise<T>,
): Promise<T> {
  const id = nextTransferId(options.prefix);
  const showToast = options.showToast ?? true;
  if (showToast) toastProgress.begin(id, options.label, 0);
  const unlisten = api.subscribe<TransferProgress>(TRANSFER_PROGRESS_EVENT, (p) => {
    if (p.id !== id) return;
    options.onProgress?.(p);
    if (showToast) {
      const detail = p.count > 1 && p.currentFile ? `${options.label}（${Math.min(p.index + 1, p.count)}/${p.count}）` : options.label;
      toastProgress.update(id, detail, p.total > 0 ? p.fraction : null);
    }
  });
  try {
    return await task(id);
  } finally {
    unlisten();
    if (showToast) toastProgress.finish(id);
  }
}
