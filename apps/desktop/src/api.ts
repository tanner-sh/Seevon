// 统一通过 @seevon/sdk 访问后端，由桌面宿主集中注入 Tauri IPC 传输适配器（ADR-0002）。
import { invoke, isTauri } from "@tauri-apps/api/core";
import { emit, listen } from "@tauri-apps/api/event";
import { createSeevonClient, type SeevonClient, type SeevonTransport } from "@seevon/sdk";
import { reportIssueChange } from "./lib/jiraChanges";

export * from "@seevon/sdk";
export type * from "@seevon/types";

export function isDesktopRuntime(): boolean {
  return isTauri();
}

export function createTauriIpcTransport(): SeevonTransport {
  return {
    request<T>(command: string, args?: Record<string, unknown>): Promise<T> {
      return invoke<T>(command, args);
    },
    subscribe<T>(event: string, handler: (payload: T) => void): () => void {
      if (!isTauri()) {
        return () => {};
      }
      let active = true;
      const promise = listen<T>(event, ({ payload }) => {
        if (active) handler(payload);
      }).catch(() => undefined);
      return () => {
        active = false;
        void promise.then((unlisten) => unlisten?.());
      };
    },
    async emit<T = unknown>(event: string, payload?: T): Promise<void> {
      if (!isTauri()) {
        return;
      }
      await emit(event, payload);
    },
  };
}

const sdk = createSeevonClient(createTauriIpcTransport());

async function reportIssueMutation<T>(key: string, request: Promise<T>): Promise<T> {
  const result = await request;
  if (isTauri()) {
    void reportIssueChange(sdk.jiraIssue(key)).catch(() => {});
  }
  return result;
}

export const api: SeevonClient = {
  ...sdk,
  jiraAssign: (...args: Parameters<typeof sdk.jiraAssign>) => reportIssueChange(sdk.jiraAssign(...args)),
  jiraSetPriority: (...args: Parameters<typeof sdk.jiraSetPriority>) => reportIssueChange(sdk.jiraSetPriority(...args)),
  jiraTransition: (...args: Parameters<typeof sdk.jiraTransition>) => reportIssueChange(sdk.jiraTransition(...args)),
  jiraUpdateIssue: (...args: Parameters<typeof sdk.jiraUpdateIssue>) => reportIssueChange(sdk.jiraUpdateIssue(...args)),
  jiraAddLink: (...args: Parameters<typeof sdk.jiraAddLink>) => reportIssueChange(sdk.jiraAddLink(...args)),
  jiraDeleteLink: (...args: Parameters<typeof sdk.jiraDeleteLink>) => reportIssueChange(sdk.jiraDeleteLink(...args)),
  jiraAddComment: (...args: Parameters<typeof sdk.jiraAddComment>) => reportIssueMutation(args[0], sdk.jiraAddComment(...args)),
  jiraUpdateComment: (...args: Parameters<typeof sdk.jiraUpdateComment>) => reportIssueMutation(args[0], sdk.jiraUpdateComment(...args)),
  jiraDeleteComment: (...args: Parameters<typeof sdk.jiraDeleteComment>) => reportIssueMutation(args[0], sdk.jiraDeleteComment(...args)),
  jiraSaveWorklog: (...args: Parameters<typeof sdk.jiraSaveWorklog>) => reportIssueMutation(args[0], sdk.jiraSaveWorklog(...args)),
  jiraDeleteWorklog: (...args: Parameters<typeof sdk.jiraDeleteWorklog>) => reportIssueMutation(args[0], sdk.jiraDeleteWorklog(...args)),
};
