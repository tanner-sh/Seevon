import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

/**
 * 传输层无关接口（ADR-0002 / PRD §13.1）：
 * - 桌面端注入 `TauriIpcTransport`；
 * - 企业 Web 端（M5）注入 `HttpSseTransport`，业务组件零改动复用。
 */
export interface SeevonTransport {
  request<T>(command: string, args?: Record<string, unknown>): Promise<T>;
  subscribe<T>(event: string, handler: (payload: T) => void): () => void;
}

export function createTauriIpcTransport(): SeevonTransport {
  return {
    request<T>(command: string, args?: Record<string, unknown>): Promise<T> {
      return invoke<T>(command, args);
    },
    subscribe<T>(event: string, handler: (payload: T) => void): () => void {
      let active = true;
      const promise = listen<T>(event, ({ payload }) => {
        if (active) handler(payload);
      });
      return () => {
        active = false;
        void promise.then((unlisten) => unlisten());
      };
    },
  };
}
