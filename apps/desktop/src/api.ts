// 统一通过 @seevon/sdk 访问后端（传输层无关，ADR-0002）。
import { api as sdk } from "@seevon/sdk";
import { reportIssueChange } from "./lib/jiraChanges";

export * from "@seevon/sdk";

export const api = {
  ...sdk,
  jiraAssign: (...args: Parameters<typeof sdk.jiraAssign>) => reportIssueChange(sdk.jiraAssign(...args)),
  jiraSetPriority: (...args: Parameters<typeof sdk.jiraSetPriority>) => reportIssueChange(sdk.jiraSetPriority(...args)),
  jiraTransition: (...args: Parameters<typeof sdk.jiraTransition>) => reportIssueChange(sdk.jiraTransition(...args)),
  jiraUpdateIssue: (...args: Parameters<typeof sdk.jiraUpdateIssue>) => reportIssueChange(sdk.jiraUpdateIssue(...args)),
};
