import { useEffect, useState } from "react";
import { confirm as confirmDialog, open as openDialog, save as saveDialog } from "@tauri-apps/plugin-dialog";
import { ArchiveRestore, DatabaseBackup, FolderSync, RefreshCw } from "lucide-react";
import { api, errorMessage, SETTINGS_CHANGED_EVENT, TASKS_EVENT, type WorkspaceSettings } from "../../api";
import { refreshAttention } from "../../lib/attention";
import { formatSize, formatTime } from "../../lib/format";
import { workspaceChanged } from "../../lib/workspace";
import { ErrorBox, SwitchRow } from "../../components/common";
import { toast } from "../../components/Toast";

/** 设置页中的工作空间设置：同步文件夹、Jira 问题自动加入待办、本地数据库备份与恢复。修改后立即生效。 */
export function WorkspaceSettingsCard() {
  const [settings, setSettings] = useState<WorkspaceSettings | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    const load = () => {
      void api.wsSettings().then(setSettings, (e) => setError(errorMessage(e)));
    };
    load();
    return api.subscribe(SETTINGS_CHANGED_EVENT, load);
  }, []);

  const update = async (syncDir: string, jiraTodos: boolean) => {
    setBusy(true);
    setError(null);
    try {
      setSettings(await api.wsSaveSettings(syncDir, jiraTodos));
      workspaceChanged();
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  const chooseFolder = async () => {
    const dir = await openDialog({ directory: true, multiple: false, title: "选择同步文件夹" });
    if (typeof dir === "string" && settings) await update(dir, settings.jiraTodos);
  };

  const syncNow = async () => {
    setBusy(true);
    setError(null);
    try {
      await api.wsSync();
      setSettings(await api.wsSettings());
      workspaceChanged();
    } catch (e) {
      setError(errorMessage(e));
      setSettings(await api.wsSettings().catch(() => settings));
    } finally {
      setBusy(false);
    }
  };

  const exportBackup = async () => {
    try {
      const dest = await saveDialog({
        title: "导出工作空间备份",
        defaultPath: "seevon-workspace-backup.db",
        filters: [{ name: "SQLite Backup", extensions: ["db", "sqlite"] }],
      });
      if (!dest) return;
      setBusy(true);
      setError(null);
      const info = await api.wsBackup(dest);
      toast(`已导出备份（${formatSize(info.sizeBytes)} · 待办 ${info.todoCount}、文档 ${info.docCount}、任务 ${info.taskCount}）`);
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  const restoreBackup = async () => {
    try {
      const src = await openDialog({
        multiple: false,
        directory: false,
        title: "选择工作空间备份文件",
        filters: [{ name: "SQLite Backup", extensions: ["db", "sqlite"] }],
      });
      if (typeof src !== "string" || !src) return;
      const confirmed = await confirmDialog(
        "恢复备份将使用所选文件替换当前工作空间数据。系统会在恢复前自动保存当前数据库的快照以防误操作，确定继续恢复吗？",
        { title: "从备份恢复本地数据", kind: "warning", okLabel: "确认恢复", cancelLabel: "取消" },
      );
      if (!confirmed) return;
      setBusy(true);
      setError(null);
      const info = await api.wsRestore(src);
      setSettings(await api.wsSettings());
      workspaceChanged();
      void refreshAttention().catch(() => {});
      void api.emit(TASKS_EVENT, null).catch(() => {});
      toast(`已从备份恢复（${formatSize(info.sizeBytes)} · 待办 ${info.todoCount}、文档 ${info.docCount}、任务 ${info.taskCount}）`);
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  if (!settings) return error ? <ErrorBox message={error} /> : null;
  const last = settings.lastSync;

  return (
    <div className="card">
      <div className="service-head">
        <span className="service-icon">
          <FolderSync size={16} />
        </span>
        <div>
          <h2>工作空间</h2>
          <p className="muted small">待办、笔记、知识库保存在本机。设置一个同步文件夹（iCloud Drive、坚果云、NAS 等）后，多台电脑会通过它自动同步。</p>
        </div>
      </div>
      <div className="field">
        <span>同步文件夹</span>
        <div className="row-actions grow">
          <input readOnly value={settings.syncDir} placeholder="未设置，仅保存在本机" />
          <button className="btn" disabled={busy} onClick={chooseFolder}>
            选择…
          </button>
          {settings.syncDir && (
            <button className="btn subtle" disabled={busy} onClick={() => update("", settings.jiraTodos)}>
              停止同步
            </button>
          )}
        </div>
      </div>
      {settings.syncDir && (
        <div className="field">
          <span>同步状态</span>
          <div className="row-actions grow">
            <span className={`small grow ${settings.lastError ? "error-text" : "muted"}`}>
              {settings.lastError
                ? `同步失败：${settings.lastError}`
                : last
                  ? `${formatTime(new Date(last.finishedAt).toISOString())} 同步完成 · 其他设备 ${last.devices} 台${last.conflicts ? ` · ${last.conflicts} 个冲突副本` : ""}`
                  : "尚未同步"}
            </span>
            <button className="btn" disabled={busy} onClick={syncNow}>
              <RefreshCw size={14} className={busy ? "spin" : ""} />
              立即同步
            </button>
          </div>
        </div>
      )}
      <div className="field">
        <span>快速记录</span>
        <div className="grow">
          <ShortcutField
            value={settings.captureShortcut}
            disabled={busy}
            onChange={async (shortcut) => {
              setError(null);
              try {
                setSettings(await api.wsSaveCaptureShortcut(shortcut));
              } catch (e) {
                setError(errorMessage(e));
              }
            }}
          />
          <p className="muted small">在任何应用中按下快捷键，即可记录待办或笔记。</p>
          {settings.captureError && <ErrorBox message={settings.captureError} compact />}
        </div>
      </div>
      <SwitchRow
        title="自动加入 Jira 问题"
        description="把分配给我的未解决 Jira 问题加入待办，问题解决后自动完成"
        checked={settings.jiraTodos}
        disabled={busy}
        onChange={(checked) => void update(settings.syncDir, checked)}
      />

      <div className="card-section">
        <div className="session-row">
          <div>
            <h3>本地数据备份与恢复</h3>
            <p className="muted small">将完整的本地工作空间 SQLite 数据库（含待办、笔记、知识库、任务与附件资产）导出归档；从备份恢复前会自动生成快照。</p>
          </div>
          <div className="row-actions">
            <button type="button" className="btn" disabled={busy} onClick={() => void exportBackup()}>
              <DatabaseBackup size={14} /> 导出备份…
            </button>
            <button type="button" className="btn" disabled={busy} onClick={() => void restoreBackup()}>
              <ArchiveRestore size={14} /> 从备份恢复…
            </button>
          </div>
        </div>
      </div>

      {error && <ErrorBox message={error} />}
    </div>
  );
}

const DEFAULT_SHORTCUT = "Alt+Space";
const isMac = navigator.userAgent.includes("Mac");

/** 快捷键的显示：macOS 上用 ⌘⌥⇧⌃ 符号。 */
export function displayShortcut(shortcut: string): string {
  if (!shortcut) return "未使用";
  const names: Record<string, string> = isMac
    ? { CommandOrControl: "⌘", Command: "⌘", Alt: "⌥", Shift: "⇧", Control: "⌃", Space: "Space" }
    : { CommandOrControl: "Ctrl", Control: "Ctrl", Alt: "Alt", Shift: "Shift", Space: "Space" };
  const parts = shortcut.split("+").map((part) => names[part] ?? part);
  // macOS 菜单中修饰键的惯用顺序：⌃⌥⇧⌘
  const rank = (part: string) => (part.length === 1 && "⌃⌥⇧⌘".includes(part) ? "⌃⌥⇧⌘".indexOf(part) : 9);
  if (isMac) parts.sort((a, b) => rank(a) - rank(b));
  return parts.join(isMac ? "" : "+");
}

/** 由按键事件得到快捷键（至少一个修饰键加一个普通键），例如 `Alt+Space`；只按了修饰键时返回 null。 */
function shortcutOf(e: React.KeyboardEvent): string | null {
  const key = e.code.startsWith("Key") ? e.code.slice(3) : e.code.startsWith("Digit") ? e.code.slice(5) : /^F\d+$/.test(e.code) || e.code === "Space" ? e.code : null;
  if (!key) return null;
  const mods = [e.metaKey && (isMac ? "Command" : "Super"), e.ctrlKey && "Control", e.altKey && "Alt", e.shiftKey && "Shift"].filter(Boolean) as string[];
  if (mods.length === 0 && !key.startsWith("F")) return null;
  return [...mods, key].join("+");
}

/** 点击后按下新的组合键来设置快捷键。 */
export function ShortcutField({ value, disabled, onChange, defaultValue = DEFAULT_SHORTCUT }: { value: string; disabled: boolean; onChange: (shortcut: string) => void; defaultValue?: string }) {
  const [recording, setRecording] = useState(false);
  return (
    <div className="row-actions">
      <input
        readOnly
        className="shortcut-input"
        value={recording ? "按下新的快捷键…（Esc 取消）" : displayShortcut(value)}
        disabled={disabled}
        onFocus={() => setRecording(true)}
        onBlur={() => setRecording(false)}
        onKeyDown={(e) => {
          e.preventDefault();
          if (e.key === "Escape") {
            (e.target as HTMLInputElement).blur();
            return;
          }
          const shortcut = shortcutOf(e);
          if (shortcut) {
            (e.target as HTMLInputElement).blur();
            onChange(shortcut);
          }
        }}
      />
      {value !== defaultValue && (
        <button className="btn subtle" disabled={disabled} onClick={() => onChange(defaultValue)}>
          恢复默认
        </button>
      )}
      {value && (
        <button className="btn subtle" disabled={disabled} onClick={() => onChange("")}>
          不使用
        </button>
      )}
    </div>
  );
}
