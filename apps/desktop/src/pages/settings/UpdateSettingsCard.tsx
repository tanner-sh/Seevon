import { useEffect, useState } from "react";
import { confirm as confirmDialog } from "@tauri-apps/plugin-dialog";
import { openUrl } from "@tauri-apps/plugin-opener";
import {
  ArrowDownCircle,
  Download,
  ExternalLink,
  FileText,
  RefreshCw,
  RotateCw,
  X,
} from "lucide-react";
import { api, errorMessage, isDesktopRuntime, type AppUpdateState } from "../../api";
import {
  Badge,
  ErrorBox,
  Modal,
  SettingsCardSkeleton,
  SettingsDisclosure,
  SettingsRow,
  SettingsSectionHeader,
  StatusBadge,
  SwitchRow,
  type SemanticTone,
} from "../../components/common";
import { toast } from "../../components/Toast";
import { formatDateTime, formatSize } from "../../lib/format";
import {
  normalizeVersionText,
  refreshAppUpdateState,
  updateProgressPercent,
  useAppUpdate,
} from "../../lib/updater";

function phaseBadge(state: AppUpdateState): { tone: SemanticTone; label: string } {
  switch (state.phase) {
    case "checking":
      return { tone: "info", label: "正在检查…" };
    case "upToDate":
      return { tone: "ok", label: "已是最新" };
    case "available": {
      const ver = state.release?.version ? `v${normalizeVersionText(state.release.version)}` : "新版本";
      const skipped =
        state.release &&
        normalizeVersionText(state.settings.skippedVersion) === normalizeVersionText(state.release.version);
      return skipped
        ? { tone: "neutral", label: `已跳过 ${ver}` }
        : { tone: "accent", label: `发现 ${ver}` };
    }
    case "downloading": {
      const pct = updateProgressPercent(state.progress);
      return { tone: "info", label: pct === null ? "下载中…" : `下载中 ${pct}%` };
    }
    case "ready":
      return { tone: "ok", label: "就绪待重启" };
    case "installing":
      return { tone: "info", label: "正在安装…" };
    case "error":
      return { tone: "error", label: "检查异常" };
    default:
      return { tone: "neutral", label: "未检查" };
  }
}

export function UpdateSettingsCard() {
  const state = useAppUpdate();
  const [busy, setBusy] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);
  const [notesOpen, setNotesOpen] = useState(false);
  const [endpointDraft, setEndpointDraft] = useState("");
  const [endpointDirty, setEndpointDirty] = useState(false);

  useEffect(() => {
    void refreshAppUpdateState().catch(() => {});
  }, []);

  useEffect(() => {
    if (!endpointDirty && state) {
      setEndpointDraft(state.settings.customEndpoint ?? "");
    }
  }, [state, endpointDirty]);

  if (!isDesktopRuntime()) {
    return null;
  }

  if (!state) {
    return (
      <div className="card">
        <SettingsSectionHeader
          icon={<ArrowDownCircle size={16} />}
          title="关于与更新"
          description="检查应用新版本与在线升级设置"
        />
        <SettingsCardSkeleton rows={3} />
      </div>
    );
  }

  const badge = phaseBadge(state);
  const pct = updateProgressPercent(state.progress);
  const isBusyPhase = state.phase === "checking" || state.phase === "installing";
  const release = state.release;
  const skippedThisVersion = Boolean(
    release &&
      normalizeVersionText(state.settings.skippedVersion) === normalizeVersionText(release.version),
  );

  const checkNow = async () => {
    setBusy(true);
    setActionError(null);
    try {
      const next = await api.appUpdateCheck();
      if (next.phase === "upToDate") {
        toast(`当前已是最新版本 v${normalizeVersionText(next.currentVersion)}`);
      }
    } catch (e) {
      setActionError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  const downloadNow = async () => {
    setBusy(true);
    setActionError(null);
    try {
      await api.appUpdateDownload();
    } catch (e) {
      setActionError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  const cancelDownload = async () => {
    setActionError(null);
    try {
      await api.appUpdateCancel();
    } catch (e) {
      setActionError(errorMessage(e));
    }
  };

  const installNow = async () => {
    setBusy(true);
    setActionError(null);
    try {
      const pre = await api.appUpdatePreflight();
      let force = false;
      if (pre.activeTransfers > 0 || pre.activeTasks > 0) {
        const parts: string[] = [];
        if (pre.activeTransfers > 0) parts.push(`${pre.activeTransfers} 个文件正在传输`);
        if (pre.activeTasks > 0) parts.push(`${pre.activeTasks} 个自主任务正在运行`);
        const msg = `当前还有 ${parts.join("、")}。立即重启更新将中断这些操作，确定继续吗？`;
        let ok = false;
        try {
          ok = await confirmDialog(msg, {
            title: "重启并安装更新",
            kind: "warning",
            okLabel: "中断并立即更新",
            cancelLabel: "稍后更新",
          });
        } catch {
          ok = window.confirm(msg);
        }
        if (!ok) return;
        force = true;
      }
      await api.appUpdateInstall(force);
    } catch (e) {
      setActionError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  const savePrefs = async (patch: Partial<AppUpdateState["settings"]>) => {
    setBusy(true);
    setActionError(null);
    try {
      await api.appUpdateSaveSettings({
        ...state.settings,
        ...patch,
      });
    } catch (e) {
      setActionError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  const saveEndpoint = async () => {
    setBusy(true);
    setActionError(null);
    try {
      const trimmed = endpointDraft.trim();
      await api.appUpdateSaveSettings({
        ...state.settings,
        customEndpoint: trimmed ? trimmed : null,
      });
      setEndpointDirty(false);
      toast(trimmed ? "已保存自定义更新源" : "已恢复默认官方更新源");
    } catch (e) {
      setActionError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  const openExternal = async (url: string) => {
    try {
      await openUrl(url);
    } catch (e) {
      setActionError(errorMessage(e));
    }
  };

  return (
    <div className="card">
      <SettingsSectionHeader
        icon={<ArrowDownCircle size={16} />}
        title="关于与更新"
        description={`Seevon v${normalizeVersionText(state.currentVersion)} · ${state.platformLabel}`}
        actions={<StatusBadge tone={badge.tone}>{badge.label}</StatusBadge>}
      />

      <SettingsRow
        title={
          release
            ? state.phase === "ready"
              ? `新版本 v${normalizeVersionText(release.version)} 已就绪`
              : `发现新版本 v${normalizeVersionText(release.version)}`
            : `当前版本 v${normalizeVersionText(state.currentVersion)}`
        }
        description={
          state.phase === "ready"
            ? "安装包已下载并通过数字签名校验，重启应用后自动完成升级。"
            : state.phase === "downloading" && state.progress
              ? state.progress.totalBytes
                ? `已下载 ${formatSize(state.progress.downloadedBytes)} / ${formatSize(state.progress.totalBytes)}（${pct ?? 0}%）`
                : `已下载 ${formatSize(state.progress.downloadedBytes)}…`
              : state.lastCheckedAt
                ? `上次检查：${formatDateTime(new Date(state.lastCheckedAt).toISOString())}`
                : "点击检查是否有可用的新版本"
        }
        control={
          <div className="row-actions">
            {state.phase === "ready" ? (
              <button type="button" className="btn primary" disabled={busy} onClick={() => void installNow()}>
                <RotateCw size={14} /> 立即重启并更新
              </button>
            ) : state.phase === "downloading" ? (
              <button type="button" className="btn" onClick={() => void cancelDownload()}>
                <X size={14} /> 取消下载
              </button>
            ) : state.phase === "available" && release ? (
              state.canInstallInApp ? (
                <button type="button" className="btn primary" disabled={busy} onClick={() => void downloadNow()}>
                  <Download size={14} /> 下载并更新
                </button>
              ) : (
                <button
                  type="button"
                  className="btn primary"
                  onClick={() => void openExternal(release.releasePageUrl)}
                >
                  <ExternalLink size={14} /> 前往下载页
                </button>
              )
            ) : (
              <button
                type="button"
                className="btn primary"
                disabled={busy || isBusyPhase}
                onClick={() => void checkNow()}
              >
                <RefreshCw size={14} className={state.phase === "checking" ? "spin" : undefined} />
                {state.phase === "checking" ? "检查中…" : "检查更新"}
              </button>
            )}

            {release && state.phase !== "downloading" && state.phase !== "installing" && (
              <>
                {release.notes.trim() && (
                  <button type="button" className="btn" onClick={() => setNotesOpen(true)}>
                    <FileText size={14} /> 更新日志
                  </button>
                )}
                {state.phase === "available" && !skippedThisVersion && (
                  <button
                    type="button"
                    className="btn subtle"
                    disabled={busy}
                    onClick={() => void savePrefs({ skippedVersion: release.version })}
                  >
                    跳过此版本
                  </button>
                )}
                {state.phase === "available" && skippedThisVersion && (
                  <button
                    type="button"
                    className="btn subtle"
                    disabled={busy}
                    onClick={() => void savePrefs({ skippedVersion: null })}
                  >
                    恢复提醒
                  </button>
                )}
              </>
            )}

            {state.phase !== "checking" &&
              state.phase !== "downloading" &&
              state.phase !== "installing" &&
              (state.phase === "available" || state.phase === "ready") && (
                <button
                  type="button"
                  className="btn subtle"
                  disabled={busy}
                  onClick={() => void checkNow()}
                >
                  重新检查
                </button>
              )}
          </div>
        }
      />

      {state.phase === "downloading" && (
        <div className="update-progress-wrap" role="progressbar" aria-valuenow={pct ?? undefined} aria-valuemin={0} aria-valuemax={100}>
          <div className="inline-progress">
            <div
              className={`inline-progress-fill${pct === null ? " indeterminate" : ""}`}
              style={pct === null ? undefined : { width: `${pct}%` }}
            />
          </div>
        </div>
      )}

      {!state.canInstallInApp && state.installDisabledReason && (
        <p className="muted small update-hint">
          {state.installDisabledReason}{" "}
          <button
            type="button"
            className="link small"
            onClick={() => void openExternal(release?.releasePageUrl ?? state.releasesPageUrl)}
          >
            打开 Releases 页面
          </button>
        </p>
      )}

      {(actionError || (state.phase === "error" && state.error)) && (
        <div className="update-error-wrap">
          <ErrorBox
            message={actionError ?? state.error ?? "检查更新失败"}
            compact
            onRetry={state.phase === "error" ? () => void checkNow() : undefined}
          />
          <div className="row-actions">
            <button
              type="button"
              className="btn subtle small-btn"
              onClick={() => void openExternal(state.releasesPageUrl)}
            >
              <ExternalLink size={13} /> 前往 GitHub Releases 手动下载
            </button>
          </div>
        </div>
      )}

      <div className="card-section">
        <SwitchRow
          title="启动时自动检查更新"
          description="启动应用后在后台静默检查新版本，网络异常时不会弹窗打扰；仅保存于本机配置。"
          checked={state.settings.autoCheck}
          disabled={busy}
          onChange={(checked) => void savePrefs({ autoCheck: checked })}
        />
        <SwitchRow
          title="发现新版本后自动下载"
          description={
            state.canInstallInApp
              ? "检测到新版本后自动在后台下载并验签，下载完成后再由你确认重启安装。"
              : "当前安装形态不支持应用内自动替换，开启后仍需手动下载安装包。"
          }
          checked={state.settings.autoDownload}
          disabled={busy || !state.canInstallInApp}
          onChange={(checked) => void savePrefs({ autoDownload: checked })}
        />
      </div>

      <SettingsDisclosure
        title="高级：自定义更新源"
        badge={<Badge size="sm">{state.settings.customEndpoint ? "已配置自定义源" : "默认官方源"}</Badge>}
      >
        <div className="field">
          <span>更新清单地址（可选）</span>
          <input
            type="url"
            value={endpointDraft}
            placeholder={state.defaultEndpoint}
            onChange={(e) => {
              setEndpointDraft(e.target.value);
              setEndpointDirty(true);
            }}
          />
          <p className="muted small">
            可填写镜像或企业内网的 <code>latest.json</code> 地址（仅允许 HTTPS）。无论来源如何，安装包均强制校验内置数字签名，并自动复用「设置 → 网络」中的代理配置。
          </p>
        </div>
        <div className="row-actions">
          <button
            type="button"
            className="btn primary"
            disabled={busy || !endpointDirty}
            onClick={() => void saveEndpoint()}
          >
            保存更新源
          </button>
          {state.settings.customEndpoint && (
            <button
              type="button"
              className="btn subtle"
              disabled={busy}
              onClick={() => {
                setEndpointDraft("");
                setEndpointDirty(false);
                void savePrefs({ customEndpoint: null });
              }}
            >
              恢复默认源
            </button>
          )}
          <Badge size="sm">Ed25519 验签</Badge>
        </div>
      </SettingsDisclosure>

      {notesOpen && release && (
        <Modal
          title={`Seevon v${normalizeVersionText(release.version)} 更新日志`}
          onClose={() => setNotesOpen(false)}
          footer={
            <>
              <button
                type="button"
                className="btn subtle"
                onClick={() => void openExternal(release.releasePageUrl)}
              >
                <ExternalLink size={14} /> 在浏览器查看
              </button>
              <span className="spacer" />
              <button type="button" className="btn" onClick={() => setNotesOpen(false)}>
                关闭
              </button>
              {state.phase === "ready" ? (
                <button
                  type="button"
                  className="btn primary"
                  disabled={busy}
                  onClick={() => {
                    setNotesOpen(false);
                    void installNow();
                  }}
                >
                  <RotateCw size={14} /> 立即重启并更新
                </button>
              ) : state.phase === "available" && state.canInstallInApp ? (
                <button
                  type="button"
                  className="btn primary"
                  disabled={busy}
                  onClick={() => {
                    setNotesOpen(false);
                    void downloadNow();
                  }}
                >
                  <Download size={14} /> 下载并更新
                </button>
              ) : null}
            </>
          }
        >
          <pre className="update-notes-body">{release.notes.trim() || "本次发布未附带详细说明。"}</pre>
        </Modal>
      )}
    </div>
  );
}
