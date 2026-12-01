import { useEffect, useRef } from "react";
import { isTauri } from "@tauri-apps/api/core";
import { emit, listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import type { FieldInfo, IssueDetail, IssueSummary, SearchResult } from "@seevon/types";
import { parseTime } from "./format";

const ISSUE_CHANGED = "seevon-jira-issue-changed";
type WindowIssueChange = { source: string; issue: IssueDetail };

export async function reportIssueChange(request: Promise<IssueDetail>): Promise<IssueDetail> {
  const issue = await request;
  window.dispatchEvent(new CustomEvent(ISSUE_CHANGED, { detail: issue }));
  if (isTauri()) {
    void emit(ISSUE_CHANGED, { source: getCurrentWindow().label, issue } satisfies WindowIssueChange).catch(() => {});
  }
  return issue;
}

export function useJiraIssueChange(onChange: (issue: IssueDetail, remote: boolean) => void) {
  const latest = useRef(onChange);
  latest.current = onChange;
  useEffect(() => {
    let active = true;
    const listener = (event: Event) => latest.current((event as CustomEvent<IssueDetail>).detail, false);
    window.addEventListener(ISSUE_CHANGED, listener);
    const label = isTauri() ? getCurrentWindow().label : null;
    const subscription = label && listen<WindowIssueChange>(ISSUE_CHANGED, ({ payload }) => {
      if (active && payload.source !== label) latest.current(payload.issue, true);
    }).catch(() => undefined);
    return () => {
      active = false;
      window.removeEventListener(ISSUE_CHANGED, listener);
      if (subscription) void subscription.then((unlisten) => unlisten?.());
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
