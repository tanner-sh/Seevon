import { Time } from "../../components/Time";
import { useCallback, useEffect, useState } from "react";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { Cpu, FolderGit2, Loader2, Play, RefreshCw, ShieldCheck, Square } from "lucide-react";
import {
  api,
  errorMessage,
  TASKS_EVENT,
  type CheckoutMode,
  type DaemonStatus,
  type IntelligenceConfig,
  type PermissionMode,
} from "../../api";
import { Badge, ErrorBox, SettingsCardSkeleton, SettingsRow, SettingsSectionHeader, StatusBadge, SwitchRow } from "../../components/common";
import { toast } from "../../components/Toast";
import { CHECKOUT_MODE_LABELS, PERMISSION_MODE_LABELS } from "../intelligence/taskPresentation";

function formatCommandLines(cmds: string[][]): string {
  return cmds.map((parts) => parts.join(" ")).join("\n");
}

function parseCommandLines(text: string): string[][] {
  return text
    .split("\n")
    .map((line) => line.trim())
    .filter(Boolean)
    .map((line) => line.split(/\s+/).filter(Boolean))
    .filter((parts) => parts.length > 0);
}

/** 智能工作与本地守护进程（seevon daemon）配置卡片。 */
export function IntelligenceSettingsCard() {
  const [config, setConfig] = useState<IntelligenceConfig | null>(null);
  const [daemon, setDaemon] = useState<DaemonStatus | null>(null);
  const [workspaceDraft, setWorkspaceDraft] = useState("");
  const [commandsText, setCommandsText] = useState("");
  const [commandsDirty, setCommandsDirty] = useState(false);
  const [busy, setBusy] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);

  const loadAll = useCallback(async () => {
    setLoadError(null);
    try {
      const view = await api.intelligenceGetSettings();
      setConfig(view.config);
      setDaemon(view.daemon);
      setWorkspaceDraft(view.config.defaultWorkspacePath);
      setCommandsText((prev) => (commandsDirty ? prev : formatCommandLines(view.config.approvedValidationCommands)));
    } catch (e) {
      setLoadError(errorMessage(e));
    }
  }, [commandsDirty]);

  useEffect(() => {
    void loadAll();
    return api.subscribe(TASKS_EVENT, () => {
      void api.daemonStatus().then(setDaemon, () => {});
    });
  }, [loadAll]);

  const updateConfig = async (next: IntelligenceConfig, successMsg?: string) => {
    setBusy(true);
    setActionError(null);
    try {
      const view = await api.intelligenceSaveSettings(next);
      setConfig(view.config);
      setDaemon(view.daemon);
      setWorkspaceDraft(view.config.defaultWorkspacePath);
      if (successMsg) toast(successMsg);
    } catch (e) {
      setActionError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  const controlDaemon = async (action: "start" | "stop" | "refresh") => {
    setBusy(true);
    setActionError(null);
    try {
      const next =
        action === "start"
          ? await api.daemonStart()
          : action === "stop"
            ? await api.daemonStop()
            : await api.daemonStatus();
      setDaemon(next);
      if (action === "start") toast("已启动 seevon 后台守护进程");
      if (action === "stop") toast("已停止后台守护进程");
    } catch (e) {
      setActionError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  const description = (
    <>
      管理本机双轨编排守护进程（<code>seevon daemon</code>）、默认隔离工作区策略与独立验收命令白名单。
    </>
  );

  if (!config || !daemon) {
    return (
      <div className="card">
        <SettingsSectionHeader icon={<Cpu size={16} />} title="自主执行与守护进程" description={description} />
        {loadError ? <ErrorBox message={loadError} onRetry={() => void loadAll()} /> : <SettingsCardSkeleton rows={4} />}
      </div>
    );
  }

  const transportLabel =
    daemon.transport === "unix"
      ? "Unix Socket"
      : daemon.transport === "tcp"
        ? "Local TCP"
        : daemon.transport;
  const workspaceDirty = workspaceDraft.trim() !== config.defaultWorkspacePath.trim();

  return (
    <div className="card">
      <SettingsSectionHeader
        icon={<Cpu size={16} />}
        title="自主执行与守护进程"
        description={description}
        actions={
          <StatusBadge tone={daemon.online ? "ok" : "neutral"}>
            {daemon.online ? "运行中" : "未运行"}
          </StatusBadge>
        }
      />

      <SettingsRow
        title="守护进程状态"
        description={
          <span className="settings-status-meta">
            {daemon.online ? (
              <>
                {daemon.pid && <span className="tabular-nums">PID {daemon.pid}</span>}
                <span className="tabular-nums">活跃任务 {daemon.activeTasks}</span>
                {daemon.startedAt && (
                  <span>
                    启动于 <Time value={daemon.startedAt} />
                  </span>
                )}
                {transportLabel && <Badge size="sm">{transportLabel}</Badge>}
              </>
            ) : (
              <span>未运行（桌面端内进程兜底执行）</span>
            )}
          </span>
        }
        control={
          <div className="row-actions">
            <button
              type="button"
              className="btn subtle"
              disabled={busy}
              onClick={() => void controlDaemon("refresh")}
            >
              <RefreshCw size={13} /> 刷新
            </button>
            {daemon.online ? (
              <button
                type="button"
                className="btn"
                disabled={busy}
                onClick={() => void controlDaemon("stop")}
              >
                {busy ? <Loader2 size={13} className="spin" /> : <Square size={12} />} 停止守护进程
              </button>
            ) : (
              <button
                type="button"
                className="btn"
                disabled={busy}
                onClick={() => void controlDaemon("start")}
              >
                {busy ? <Loader2 size={13} className="spin" /> : <Play size={13} />} 启动守护进程
              </button>
            )}
          </div>
        }
      />

      <div className="card-section">
        <SwitchRow
          title="启用后台守护进程协同"
          description="开启后，即使关闭桌面窗口，进行中的自主任务仍会在本机后台守护进程中继续运行，重开窗口后按游标自动无缝补拉流式进度"
          checked={config.daemonEnabled}
          disabled={busy}
          onChange={(checked) => void updateConfig({ ...config, daemonEnabled: checked })}
        />
        <SwitchRow
          title="任务交付后自动完成来源待办"
          description="从个人待办委托的任务在通过独立验收并确认交付后，自动将该待办勾选为已完成"
          checked={config.autoCompleteSourceTodo}
          disabled={busy}
          onChange={(checked) => void updateConfig({ ...config, autoCompleteSourceTodo: checked })}
        />
      </div>

      <div className="card-section">
        <div className="settings-subhead">
          <FolderGit2 size={15} />
          <h3>默认工作区与隔离策略</h3>
        </div>

        <div className="field">
          <span>默认工作区</span>
          <div className="settings-path-row">
            <input
              className="grow"
              value={workspaceDraft}
              placeholder="留空则在每次创建任务时按需选择或使用临时沙箱"
              onChange={(e) => setWorkspaceDraft(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && workspaceDirty && !busy) {
                  void updateConfig({ ...config, defaultWorkspacePath: workspaceDraft.trim() }, "已更新默认工作区");
                }
              }}
            />
            {workspaceDirty && (
              <button
                type="button"
                className="btn primary"
                disabled={busy}
                onClick={() =>
                  void updateConfig({ ...config, defaultWorkspacePath: workspaceDraft.trim() }, "已更新默认工作区")
                }
              >
                保存
              </button>
            )}
            <button
              type="button"
              className="btn"
              disabled={busy}
              onClick={async () => {
                try {
                  const dir = await openDialog({ directory: true, multiple: false, title: "选择默认授权工作区目录" });
                  if (typeof dir === "string" && dir) {
                    void updateConfig({ ...config, defaultWorkspacePath: dir }, "已更新默认工作区");
                  }
                } catch (e) {
                  setActionError(errorMessage(e));
                }
              }}
            >
              选择目录…
            </button>
          </div>
        </div>

        <SettingsRow
          title="默认检出策略"
          description="新建自主任务时默认采用的工作区隔离方式"
          control={
            <select
              className="settings-select-auto"
              aria-label="默认检出策略"
              value={config.defaultCheckoutMode}
              disabled={busy}
              onChange={(e) => void updateConfig({ ...config, defaultCheckoutMode: e.target.value as CheckoutMode })}
            >
              {(Object.keys(CHECKOUT_MODE_LABELS) as CheckoutMode[]).map((mode) => (
                <option key={mode} value={mode}>{CHECKOUT_MODE_LABELS[mode]}</option>
              ))}
            </select>
          }
        />

        <SettingsRow
          title="默认权限门禁"
          description="受控全自动可在隔离区内读取、编辑并运行白名单命令；原目录使用逐步审批，发布仍需确认"
          control={
            <select
              className="settings-select-auto"
              aria-label="默认权限门禁"
              value={config.defaultPermissionMode}
              disabled={busy}
              onChange={(e) => void updateConfig({ ...config, defaultPermissionMode: e.target.value as PermissionMode })}
            >
              {(Object.keys(PERMISSION_MODE_LABELS) as PermissionMode[]).map((mode) => (
                <option key={mode} value={mode}>{PERMISSION_MODE_LABELS[mode]}</option>
              ))}
            </select>
          }
        />
      </div>

      <div className="card-section">
        <div className="settings-subhead">
          <ShieldCheck size={15} />
          <h3>全局独立验收命令白名单</h3>
        </div>
        <p className="settings-subnote">
          每行一条可执行命令（无需 Shell 管道拼接）。留空时，平台会根据工作区项目特征自动探测标准编译与单测命令（如 cargo test / npm test / pytest）。
        </p>
        <textarea
          rows={3}
          className="settings-code-block"
          value={commandsText}
          placeholder={"cargo test --workspace\nnpm run typecheck"}
          onChange={(e) => {
            setCommandsText(e.target.value);
            setCommandsDirty(true);
          }}
        />
        {commandsDirty && (
          <div className="card-actions">
            <button
              type="button"
              className="btn primary"
              disabled={busy}
              onClick={() => {
                const parsed = parseCommandLines(commandsText);
                setCommandsDirty(false);
                void updateConfig({ ...config, approvedValidationCommands: parsed }, "已保存独立验收命令配置");
              }}
            >
              保存验收命令
            </button>
            <button
              type="button"
              className="btn subtle"
              disabled={busy}
              onClick={() => {
                setCommandsText(formatCommandLines(config.approvedValidationCommands));
                setCommandsDirty(false);
              }}
            >
              放弃修改
            </button>
          </div>
        )}
      </div>

      {actionError && <ErrorBox message={actionError} />}
    </div>
  );
}
