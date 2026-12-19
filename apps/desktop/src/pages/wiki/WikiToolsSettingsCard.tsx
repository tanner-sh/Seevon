import { useCallback, useEffect, useState } from "react";
import { confirm as confirmDialog } from "@tauri-apps/plugin-dialog";
import { Bell, CheckSquare, Database, RefreshCw } from "lucide-react";
import { api, errorMessage, WIKI_INDEX_EVENT, type WikiIndexStatus, type WikiSpace, type WikiToolsSettings } from "../../api";
import { formatTime } from "../../lib/format";
import { ErrorBox, SettingsCardSkeleton, SettingsSectionHeader, StatusBadge, SwitchRow } from "../../components/common";

/** 本机 Wiki 库的状态，同步过程中随进度更新。 */
function useWikiIndexStatus(): WikiIndexStatus | null {
  const [status, setStatus] = useState<WikiIndexStatus | null>(null);
  useEffect(() => {
    let alive = true;
    const refresh = () => api.wikiIndexStatus().then((s) => alive && setStatus(s), () => {});
    refresh();
    // 同步时每批都会发事件，合并成每秒最多刷新一次
    let timer: number | null = null;
    const unsubscribe = api.subscribe(WIKI_INDEX_EVENT, () => {
      if (timer === null) {
        timer = window.setTimeout(() => {
          timer = null;
          refresh();
        }, 1000);
      }
    });
    return () => {
      alive = false;
      if (timer !== null) window.clearTimeout(timer);
      unsubscribe();
    };
  }, []);
  return status;
}

/** 设置页中的 Wiki 增强功能：本机 Wiki 库、页面任务同步为待办、Wiki 动态。修改后立即生效。 */
export function WikiToolsSettingsCard() {
  const [settings, setSettings] = useState<WikiToolsSettings | null>(null);
  const [spaces, setSpaces] = useState<WikiSpace[]>([]);
  const [mutedDraft, setMutedDraft] = useState("");
  const [loadError, setLoadError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const status = useWikiIndexStatus();

  const load = useCallback(() => {
    setLoadError(null);
    void api.wikiToolsSettings().then(
      (s) => {
        setSettings(s);
        setMutedDraft(s.mutedPages.join("\n"));
      },
      (e) => setLoadError(errorMessage(e)),
    );
    void api.wikiCachedSpaces().then((cached) => cached && setSpaces(cached), () => {});
    void api.wikiSpaces().then(setSpaces, () => {});
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  const update = async (patch: Partial<WikiToolsSettings>) => {
    if (!settings) return;
    setBusy(true);
    setActionError(null);
    try {
      const saved = await api.wikiSaveToolsSettings({ ...settings, ...patch });
      setSettings(saved);
      setMutedDraft(saved.mutedPages.join("\n"));
    } catch (e) {
      setActionError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  const syncNow = async () => {
    setActionError(null);
    try {
      await api.wikiIndexSync();
    } catch (e) {
      setActionError(errorMessage(e));
    }
  };

  const rebuild = async () => {
    const confirmed = await confirmDialog(
      "重建会清空本机 Wiki 缓存索引并从服务器全量重新同步（不会修改 Wiki 远端页面），确定继续吗？",
      { title: "重建 Wiki 本机库", kind: "warning", okLabel: "确认重建", cancelLabel: "取消" },
    );
    if (!confirmed) return;
    setActionError(null);
    try {
      await api.wikiIndexRebuild();
    } catch (e) {
      setActionError(errorMessage(e));
    }
  };

  const description = "把页面的标题和正文同步到本机：搜索即时出结果、能搜到两个字的中文词；也用于在 Jira 问题中显示引用它的 Wiki 页面，以及找出分配给你的页面任务。只读取 Wiki，不做任何修改。";

  if (!settings) {
    return (
      <div className="card">
        <SettingsSectionHeader icon={<Database size={16} />} title="Wiki 本机库" description={description} />
        {loadError ? <ErrorBox message={loadError} onRetry={load} /> : <SettingsCardSkeleton rows={3} />}
      </div>
    );
  }
  const allSpaces = settings.indexSpaces.length === 0;
  const toggleSpace = (key: string) => {
    const list = settings.indexSpaces.includes(key) ? settings.indexSpaces.filter((k) => k !== key) : [...settings.indexSpaces, key];
    void update({ indexSpaces: list });
  };
  const muted = mutedDraft
    .split(/[\s,，]+/)
    .map((s) => s.match(/pageId=(\d+)/)?.[1] ?? s.trim())
    .filter(Boolean);

  return (
    <div className="card">
      <SettingsSectionHeader icon={<Database size={16} />} title="Wiki 本机库" description={description} />
      <SwitchRow
        title="启用本机 Wiki 库"
        description="每 10 分钟同步一次有变化的页面"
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
                    ? `${status.progress ? `${status.progress.done}/${status.progress.total}` : "…"} · 已有 ${status.count} 个页面`
                    : status.error
                      ? status.error
                      : status.count > 0
                        ? `${status.count} 个页面 · ${status.spaces.length} 个空间${status.lastSync ? ` · ${formatTime(status.lastSync)} 同步` : ""}`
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
          <div className="field settings-field-top">
            <span>范围</span>
            <div className="grow index-scope">
              <label className="checkbox">
                <input type="radio" name="wiki-index-scope" checked={allSpaces} disabled={busy} onChange={() => void update({ indexSpaces: [] })} />
                全部可见的空间
              </label>
              <label className="checkbox">
                <input type="radio" name="wiki-index-scope" checked={!allSpaces} disabled={busy || spaces.length === 0} onChange={() => spaces[0] && void update({ indexSpaces: [spaces[0].key] })} />
                只同步选中的空间
              </label>
              {!allSpaces && (
                <div className="wiki-space-checks">
                  {spaces.map((s) => (
                    <label key={s.key} className="checkbox small">
                      <input type="checkbox" checked={settings.indexSpaces.includes(s.key)} disabled={busy} onChange={() => toggleSpace(s.key)} />
                      {s.name}
                    </label>
                  ))}
                </div>
              )}
              <p className="muted small">修改范围后会重新同步。首次同步几千个页面需要几分钟，期间可以正常使用。</p>
            </div>
          </div>
        </>
      )}

      <div className="card-section">
        <div className="settings-subhead">
          <CheckSquare size={15} />
          <h3>页面任务</h3>
        </div>
        <SwitchRow
          title="把分配给我的页面任务加入待办"
          description={
            settings.indexEnabled
              ? "页面中 @你 的未完成任务自动加入待办；在待办中勾选完成时，同时勾选页面上的任务"
              : "需要先启用上方「本机 Wiki 库」才能同步页面任务"
          }
          checked={settings.taskTodos}
          disabled={busy || !settings.indexEnabled}
          onChange={(checked) => void update({ taskTodos: checked })}
        />
      </div>

      <div className="card-section">
        <div className="settings-subhead">
          <Bell size={15} />
          <h3>Wiki 动态</h3>
        </div>
        <SwitchRow
          title="在动态中显示 Wiki"
          description="在“动态”中显示 Wiki 上的评论、提到、分享，以及你关注或创建的页面被别人修改（周报页面默认不提示）"
          checked={settings.activity}
          disabled={busy}
          onChange={(checked) => void update({ activity: checked })}
        />
        {settings.activity && (
          <label className="field settings-field-top">
            <span>不提示修改</span>
            <div className="grow">
              <textarea rows={2} value={mutedDraft} placeholder="页面地址或 id，每行一个" onChange={(e) => setMutedDraft(e.target.value)} />
              <div className="settings-path-row settings-clear-check">
                <span className="muted small grow">经常被多人修改的汇总页面可以放在这里。</span>
                <button type="button" className="btn" disabled={busy || muted.join(",") === settings.mutedPages.join(",")} onClick={() => void update({ mutedPages: muted })}>
                  保存
                </button>
              </div>
            </div>
          </label>
        )}
      </div>
      {actionError && <ErrorBox message={actionError} />}
    </div>
  );
}
