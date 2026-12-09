// 我的问题的到期、停滞提醒：定期检查，每天发一次系统通知，各界面共享最新结果。
import { useEffect, useMemo, useState } from "react";
import { api, type Reminder, type ReminderIssueChange, type ReminderKind, type Reminders } from "../api";
import { useJiraIssueChange } from "./jiraChanges";
import { parseTime } from "./format";
import { notify } from "./notify";
import { useToday } from "./clock";
import { daysBetween, today } from "./workspace";

const REMINDERS_EVENT = "seevon-reminders";
const NOTIFIED_KEY = "seevon.jira.remindedToday";
/** 早于这个钟点不发每天的汇总通知。 */
const NOTIFY_HOUR = 9;

/** 检查结果及检查当天的日期：结果里的天数是相对那一天算的。 */
interface Snapshot {
  reminders: Reminders;
  day: string;
}

let latest: Snapshot | null = null;
let requestId = 0;
let initialCheck: Promise<Reminders> | null = null;
/** 已经为哪一天重新检查过，避免多个界面同时跨天时重复请求。 */
let newDayCheck = "";
const pendingChanges = new Map<string, ReminderIssueChange>();

function publish(reminders: Reminders) {
  latest = { reminders, day: today() };
  window.dispatchEvent(new CustomEvent(REMINDERS_EVENT, { detail: latest }));
}

/** 把旧结果推算到 `day`：到期天数减少、未更新天数增加，并相应更新类型（快到期→今天→逾期）。 */
function rebase({ reminders, day: checkedOn }: Snapshot, day: string): Reminders {
  const shift = daysBetween(checkedOn, day);
  if (shift === 0) return reminders;
  const items = reminders.items.map((r): Reminder => {
    if (r.kind === "stale") return { ...r, days: r.days + shift };
    const days = r.days - shift;
    return { ...r, days, kind: days < 0 ? "overdue" : days === 0 ? "today" : "soon" };
  });
  return { ...reminders, items };
}

/** 最近一次检查的结果（天数按当前日期计算）；尚未检查时为 null。 */
export function useReminders(): Reminders | null {
  const [snapshot, setSnapshot] = useState<Snapshot | null>(latest);
  const day = useToday();
  useEffect(() => {
    const onChange = (e: Event) => setSnapshot((e as CustomEvent<Snapshot>).detail);
    window.addEventListener(REMINDERS_EVENT, onChange);
    if (!latest && !initialCheck) {
      initialCheck = checkReminders(false);
      void initialCheck.catch(() => {}).finally(() => { initialCheck = null; });
    }
    return () => window.removeEventListener(REMINDERS_EVENT, onChange);
  }, []);
  // 跨天后重新检查一次，收入新进入提醒范围的问题；结果回来前（或检查失败时）先按日期推算
  useEffect(() => {
    if (!latest || latest.day === day || newDayCheck === day) return;
    newDayCheck = day;
    void checkReminders(false).catch(() => {});
  }, [day]);
  return useMemo(() => (snapshot ? rebase(snapshot, day) : null), [snapshot, day]);
}

/** 检查一次；`withNotify` 为真时按设置发送系统通知（每天一次汇总，之后只通知新出现的）。 */
export async function checkReminders(withNotify = true): Promise<Reminders> {
  const id = ++requestId;
  const changes = [...pendingChanges.values()];
  const reminders = await api.jiraReminders(changes.length > 0 ? changes : undefined);
  if (id === requestId) {
    pendingChanges.clear();
    publish(reminders);
    if (withNotify && reminders.remind) maybeNotify(reminders.items.filter((r) => r.kind === "overdue" || r.kind === "today"));
  }
  return reminders;
}

/** 每个窗口监听一次；在问题保存后更新列表、详情和侧边栏的提醒。 */
export function useReminderIssueChanges(enabled: boolean, issueKey?: string) {
  useJiraIssueChange(({ key, updated, resolution, assigneeName, dueDate, fields }) => {
    if (!enabled || (issueKey && key !== issueKey)) return;
    const pending = pendingChanges.get(key);
    if (pending && parseTime(pending.updated) > parseTime(updated)) return;
    const dates = Object.fromEntries(fields.filter(({ text }) => /^\d{4}-\d{2}-\d{2}/.test(text)).map(({ id, text }) => [id, text]));
    pendingChanges.set(key, { key, updated, resolution, assigneeName, dueDate, dates });
    void checkReminders(false).catch(() => {});
  });
}

function maybeNotify(due: Reminder[]) {
  if (due.length === 0) return;
  const day = today();
  let notified: { day: string; keys: string[] } = { day: "", keys: [] };
  try {
    notified = JSON.parse(localStorage.getItem(NOTIFIED_KEY) ?? "null") ?? notified;
  } catch {
    // 当作今天还没通知过
  }
  if (notified.day !== day && new Date().getHours() < NOTIFY_HOUR) return;
  const known = notified.day === day ? notified.keys : [];
  const fresh = due.filter((r) => !known.includes(r.key));
  if (fresh.length === 0) return;
  const overdue = fresh.filter((r) => r.kind === "overdue").length;
  const dueToday = fresh.length - overdue;
  const title = [overdue && `${overdue} 个问题已逾期`, dueToday && `${dueToday} 个问题今天到期`].filter(Boolean).join("，");
  void notify(title, fresh.slice(0, 3).map((r) => `${r.key} ${r.summary}`).join("\n") + (fresh.length > 3 ? `\n等 ${fresh.length} 个` : ""));
  try {
    localStorage.setItem(NOTIFIED_KEY, JSON.stringify({ day, keys: [...known, ...fresh.map((r) => r.key)] }));
  } catch {
    // 下次可能重复通知
  }
}

/** 提醒的文字，例如“逾期 2 天”“明天到期”“9 天未更新”。 */
export function reminderLabel(kind: ReminderKind, days: number): string {
  switch (kind) {
    case "overdue":
      return `逾期 ${-days} 天`;
    case "today":
      return "今天到期";
    case "soon":
      return days === 1 ? "明天到期" : `${days} 天后到期`;
    case "stale":
      return `${days} 天未更新`;
  }
}
