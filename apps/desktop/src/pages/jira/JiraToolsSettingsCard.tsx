import { useCallback, useEffect, useState } from "react";
import { confirm as confirmDialog } from "@tauri-apps/plugin-dialog";
import { BellRing, Database, RefreshCw } from "lucide-react";
import { api, errorMessage, type FieldInfo, type JiraToolsSettings } from "../../api";
import { formatTime } from "../../lib/format";
import { ErrorBox, SettingsCardSkeleton, SettingsRow, SettingsSectionHeader, StatusBadge, SwitchRow } from "../../components/common";
import { checkReminders, useReminders } from "../../lib/reminders";
import { useIndexStatus } from "./IndexStatus";
import { ManageTemplatesDialog } from "./templates";

const DAY_OPTIONS = [
  { days: 180, label: "最近半年" },
  { days: 365, label: "最近一年" },
  { days: 730, label: "最近两年" },
  { days: 1825, label: "最近五年" },
  { days: 0, label: "全部" },
];

/** 设置页中的 Jira 增强功能：本机问题库、到期提醒、模板。修改后立即生效。 */
export function JiraToolsSettingsCard() {
  const [settings, setSettings] = useState<JiraToolsSettings | null>(null);
  const [jqlDraft, setJqlDraft] = useState("");
  const [dateFields, setDateFields] = useState<FieldInfo[]>([]);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [managing, setManaging] = useState(false);
  const status = useIndexStatus();
  const reminders = useReminders();

  const load = useCallback(() => {
    setLoadError(null);
    void api.jiraToolsSettings().then(
      (s) => {
        setSettings(s);
        setJqlDraft(s.indexJql);
      },
      (e) => setLoadError(errorMessage(e)),
    );
    void api.jiraFields().then((list) => setDateFields(list.filter((f) => f.kind === "date" || f.kind === "datetime")), () => {});
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  const update = async (patch: Partial<JiraToolsSettings>) => {
    if (!settings) return;
    setBusy(true);
    setActionError(null);
    try {
      const saved = await api.jiraSaveToolsSettings({ ...settings, ...patch });
      setSettings(saved);
      setJqlDraft(saved.indexJql);
      if ("dueField" in patch || "dueSoonDays" in patch || "staleDays" in patch) void checkReminders(false).catch(() => {});
    } catch (e) {
      setActionError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  const syncNow = async () => {
    setActionError(null);
    try {
      await api.jiraIndexSync();
    } catch (e) {
      setActionError(errorMessage(e));
    }
  };

  const rebuild = async () => {
    const confirmed = await confirmDialog(
      "重建会清空本机 Jira 缓存索引并从服务器全量重新同步（不会修改 Jira 远端数据），确定继续吗？",
      { title: "重建 Jira 本机问题库", kind: "warning", okLabel: "确认重建", cancelLabel: "取消" },
    );
    if (!confirmed) return;
    setActionError(null);
    try {
      await api.jiraIndexRebuild();
    } catch (e) {
      setActionError(errorMessage(e));
    }
  };

  const description = "把问题的概要、描述和评论同步到本机，搜索即时出结果、可以离线使用，相似问题也会显示别人的处理过程。只读取 Jira，不做任何修改。";

  if (!settings) {
    return (
      <div className="card">
        <SettingsSectionHeader icon={<Database size={16} />} title="Jira 本机问题库" description={description} />
        {loadError ? <ErrorBox message={loadError} onRetry={load} /> : <SettingsCardSkeleton rows={3} />}
      </div>
    );
  }
  const custom = settings.indexJql !== "" || jqlDraft !== "";

  return (
    <div className="card">
      <SettingsSectionHeader icon={<Database size={16} />} title="Jira 本机问题库" description={description} />
      <SwitchRow
        title="启用本机问题库"
        description="每 10 分钟同步一次有变化的问题"
        checked={settings.indexEnabled}
        disabled={busy}
        onChange={(checked) => void update({ indexEnabled: checked })}
      />
      {settings.indexEnabled && (
        <>
          <div className="field">
            <span>状态</span>
            <div className="settings-path-row">
              <StatusBadge tone={status?.error ? "error" : status?.running ? "info" : status && status.count > 0 ? "ok" : "neutral"}>
                {!status ? "读取中" : status.running ? "同步中" : status.error ? "同步失败" : status.count > 0 ? "已索引" : "尚未同步"}
              </StatusBadge>
              <span className={`small grow ${status?.error ? "error-text" : "muted"}`}>
                {!status
                  ? "读取中…"
                  : status.running
                    ? `${status.progress ? `${status.progress.scope} ${status.progress.done}/${status.progress.total}（第 ${status.progress.finished + 1}/${status.progress.scopes} 个范围）` : "…"} · 已有 ${status.count} 个问题`
                    : status.error
                      ? status.error
                      : status.count > 0
                        ? `${status.count} 个问题 · ${status.projects.length} 个项目${status.lastSync ? ` · ${formatTime(status.lastSync)} 同步` : ""}`
                        : "等待首次同步"}
              </span>
              <button type="button" className="btn" disabled={status?.running} onClick={() => void syncNow()}>
                <RefreshCw size={14} className={status?.running ? "spin" : ""} />
                立即同步
              </button>
              <button type="button" className="btn subtle" disabled={status?.running} onClick={() => void rebuild()} title="清空本机数据后重新同步">
                重建
              </button>
            </div>
          </div>
          {status && status.projects.length > 0 && (
            <div className="field">
              <span>已同步</span>
              <span className="muted small grow">{status.projects.map((p) => `${p.name}（${p.count}）`).join("、")}</span>
            </div>
          )}
          <div className="field settings-field-top">
            <span>范围</span>
            <div className="grow index-scope">
              <label className="checkbox">
                <input type="radio" name="jira-index-scope" checked={!custom} disabled={busy} onChange={() => void update({ indexJql: "" })} />
                自动：我经办过或报告过问题的项目
              </label>
              <label className="checkbox">
                <input type="radio" name="jira-index-scope" checked={custom} disabled={busy} onChange={() => setJqlDraft(jqlDraft || "project in ()")} />
                自定义 JQL
              </label>
              {custom && (
                <div className="settings-path-row">
                  <input className="grow" value={jqlDraft} placeholder="例如 project in (ABC, DEF)" onChange={(e) => setJqlDraft(e.target.value)} />
                  <button type="button" className="btn" disabled={busy || jqlDraft.trim() === settings.indexJql} onClick={() => void update({ indexJql: jqlDraft })}>
                    应用
                  </button>
                </div>
              )}
              <select value={settings.indexDays} disabled={busy} onChange={(e) => void update({ indexDays: Number(e.target.value) })} title="按创建时间">
                {DAY_OPTIONS.map((o) => (
                  <option key={o.days} value={o.days}>
                    {o.label}创建的问题
                  </option>
                ))}
              </select>
              <p className="muted small">修改范围后会重新同步。首次同步上万个问题需要几分钟，期间可以正常使用。</p>
            </div>
          </div>
        </>
      )}

      <div className="card-section">
        <div className="settings-subhead">
          <BellRing size={15} />
          <h3>到期提醒</h3>
        </div>
        <p className="settings-subnote">我的未解决问题快到期、已逾期或长时间没有更新时，在列表和首页标出；每天上午第一次检查时发一条系统通知。</p>
        <SettingsRow
          title="到期字段"
          control={
            <select
              className="settings-select-auto"
              aria-label="到期字段"
              value={settings.dueField}
              disabled={busy}
              onChange={(e) => void update({ dueField: e.target.value })}
            >
              <option value="">自动识别{!settings.dueField && reminders ? `（当前：${reminders.dueField?.name ?? "未识别到"}）` : ""}</option>
              <option value="duedate">到期日（duedate）</option>
              {dateFields
                .filter((f) => f.id !== "duedate")
                .map((f) => (
                  <option key={f.id} value={f.id}>
                    {f.name}
                  </option>
                ))}
            </select>
          }
        />
        <SettingsRow
          title="提前提醒"
          control={
            <select
              className="settings-select-auto"
              aria-label="提前提醒"
              value={settings.dueSoonDays}
              disabled={busy}
              onChange={(e) => void update({ dueSoonDays: Number(e.target.value) })}
            >
              {[0, 1, 2, 3, 5, 7].map((d) => (
                <option key={d} value={d}>
                  {d === 0 ? "只提醒当天和逾期" : `到期前 ${d} 天`}
                </option>
              ))}
            </select>
          }
        />
        <SettingsRow
          title="停滞提醒"
          control={
            <select
              className="settings-select-auto"
              aria-label="停滞提醒"
              value={settings.staleDays}
              disabled={busy}
              onChange={(e) => void update({ staleDays: Number(e.target.value) })}
            >
              {[0, 3, 5, 7, 14, 30].map((d) => (
                <option key={d} value={d}>
                  {d === 0 ? "不提醒" : `${d} 天没有更新`}
                </option>
              ))}
            </select>
          }
        />
        <SwitchRow
          title="发送系统通知"
          description="逾期和今天到期的问题每天提醒一次；当天新出现的再单独通知"
          checked={settings.remind}
          disabled={busy}
          onChange={(checked) => void update({ remind: checked })}
        />
      </div>

      <div className="card-section">
        <SettingsRow
          title="评论与流转模板"
          description="常用的回复和流转（连同要填的字段）存为模板，一键填好。模板随工作空间同步。"
          control={
            <button type="button" className="btn" onClick={() => setManaging(true)}>
              管理模板
            </button>
          }
        />
      </div>
      {actionError && <ErrorBox message={actionError} />}
      {managing && <ManageTemplatesDialog onClose={() => setManaging(false)} />}
    </div>
  );
}
