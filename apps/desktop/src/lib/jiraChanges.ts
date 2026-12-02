import { useEffect, useRef } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { api, isDesktopRuntime, JIRA_ISSUE_CHANGED_EVENT, type FieldInfo, type IssueDetail, type IssueSummary, type SearchResult } from "../api";
import { parseTime } from "./format";

type WindowIssueChange = { source: string; issue: IssueDetail };

export async function reportIssueChange(request: Promise<IssueDetail>): Promise<IssueDetail> {
  const issue = await request;
  window.dispatchEvent(new CustomEvent(JIRA_ISSUE_CHANGED_EVENT, { detail: issue }));
  if (isDesktopRuntime()) {
    void api.emit(JIRA_ISSUE_CHANGED_EVENT, { source: getCurrentWindow().label, issue } satisfies WindowIssueChange).catch(() => {});
  }
  return issue;
}

export function useJiraIssueChange(onChange: (issue: IssueDetail, remote: boolean) => void) {
  const latest = useRef(onChange);
  latest.current = onChange;
  useEffect(() => {
    const listener = (event: Event) => latest.current((event as CustomEvent<IssueDetail>).detail, false);
    window.addEventListener(JIRA_ISSUE_CHANGED_EVENT, listener);
    const label = isDesktopRuntime() ? getCurrentWindow().label : null;
    const unsubscribe = label
      ? api.subscribe<WindowIssueChange>(JIRA_ISSUE_CHANGED_EVENT, (payload) => {
          if (payload.source !== label) latest.current(payload.issue, true);
        })
      : null;
    return () => {
      window.removeEventListener(JIRA_ISSUE_CHANGED_EVENT, listener);
      unsubscribe?.();
    };
  }, []);
}

/** 列表中的原记录已分配给当前用户，可以据此识别转派。 */
export function matchesMyUnresolvedIssue(updated: IssueSummary, previous?: IssueSummary): boolean {
  return !updated.resolution && (!previous?.assigneeName || updated.assigneeName === previous.assigneeName);
}

export function removeIssueFromResult(result: SearchResult, key?: string): SearchResult {
  if (!key) return result;
  const issues = result.issues.filter((issue) => issue.key !== key);
  const removed = result.issues.length - issues.length;
  return removed ? { issues, total: result.total - removed } : result;
}

export function updateIssueInResult(
  result: SearchResult,
  updated: IssueDetail,
  matches?: (previous: IssueSummary) => boolean,
  fields: FieldInfo[] = [],
): SearchResult {
  const previous = result.issues.find((issue) => issue.key === updated.key);
  if (!previous || parseTime(previous.updated) > parseTime(updated.updated)) return result;
  if (matches && !matches(previous)) return removeIssueFromResult(result, updated.key);
  const { key, summary, status, issueType, priority, project, assignee, assigneeName, reporter, reporterName, lastViewed, resolution, created, updated: updatedAt, dueDate } = updated;
  const extra = { ...previous.extra };
  for (const field of fields) {
    const text = updated.fields.find(({ id }) => id === field.id)?.text;
    if (text) extra[field.id] = text;
    else if (field.kind === "date" || field.kind === "datetime") delete extra[field.id];
  }
  const issue = { ...previous, key, summary, status, issueType, priority, project, assignee, assigneeName, reporter, reporterName, lastViewed, resolution, created, updated: updatedAt, dueDate, extra };
  return { ...result, issues: result.issues.map((row) => (row.key === key ? issue : row)) };
}
