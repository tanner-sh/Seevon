import { useCallback, useRef, useState } from "react";
import { errorMessage, isNetworkError } from "../api";

const AMBIGUOUS_PATTERN = /timeout|timed out|超时|网络|断线|中断|connection|econnreset|socket|aborted|failed to fetch/i;

/** 判断外部写操作的失败是否属于“结果不明”（断网、超时、连接中断等）。 */
export function isAmbiguousWriteError(message: string): boolean {
  return isNetworkError(message) || AMBIGUOUS_PATTERN.test(message);
}

export interface ExternalMutationState {
  busy: boolean;
  error: string | null;
  /** true 表示远端可能已收到并处理该写请求，应提示用户先核对目标状态，不得盲目重试。 */
  ambiguous: boolean;
  run: <T>(action: () => Promise<T>) => Promise<T | undefined>;
  clearError: () => void;
  reset: () => void;
}

/**
 * 外部写操作统一状态机：
 * - 托管 `busy` 防连点与弹窗防误关；
 * - 捕获失败时区分确定性错误与“结果不明（网络/超时）”错误，绝不自动重发写请求；
 * - 搭配 `common.tsx` 的 `ExternalWriteError` 提供“先核对目标状态”的只读查验入口。
 */
export function useExternalMutation(): ExternalMutationState {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [ambiguous, setAmbiguous] = useState(false);
  const inFlight = useRef(false);

  const clearError = useCallback(() => {
    setError(null);
    setAmbiguous(false);
  }, []);

  const reset = useCallback(() => {
    inFlight.current = false;
    setBusy(false);
    setError(null);
    setAmbiguous(false);
  }, []);

  const run = useCallback(async <T,>(action: () => Promise<T>): Promise<T | undefined> => {
    if (inFlight.current) return undefined;
    inFlight.current = true;
    setBusy(true);
    setError(null);
    setAmbiguous(false);
    try {
      return await action();
    } catch (err) {
      const msg = errorMessage(err);
      setError(msg);
      setAmbiguous(isAmbiguousWriteError(msg));
      return undefined;
    } finally {
      inFlight.current = false;
      setBusy(false);
    }
  }, []);

  return { busy, error, ambiguous, run, clearError, reset };
}
