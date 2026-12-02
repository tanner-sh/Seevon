/**
 * 传输层无关接口（ADR-0002 / PRD §13.1）：
 * - 桌面端由宿主注入 `TauriIpcTransport`；
 * - 企业 Web 端（M5）注入 `HttpSseTransport`，业务组件零改动复用。
 */
export interface SeevonTransport {
  request<T>(command: string, args?: Record<string, unknown>): Promise<T>;
  subscribe<T>(event: string, handler: (payload: T) => void): () => void;
  emit<T = unknown>(event: string, payload?: T): Promise<void>;
}
