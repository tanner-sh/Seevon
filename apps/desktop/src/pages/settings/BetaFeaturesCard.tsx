import { useState } from "react";
import { confirm as confirmDialog } from "@tauri-apps/plugin-dialog";
import { Sparkles } from "lucide-react";
import { api, errorMessage } from "../../api";
import { Badge, ErrorBox, SettingsSectionHeader, SwitchRow } from "../../components/common";
import { useSettings } from "../../state/settings";

export function BetaFeaturesCard() {
  const { intelligenceEnabled } = useSettings();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const toggleIntelligence = async (nextEnabled: boolean) => {
    setBusy(true);
    setError(null);
    try {
      const current = await api.intelligenceGetSettings();
      if (!nextEnabled && (current.daemon.activeTasks > 0 || current.daemon.online)) {
        const msg =
          current.daemon.activeTasks > 0
            ? `当前还有 ${current.daemon.activeTasks} 个自主任务正在运行。关闭「智能工作（Beta）」将停止运行中的任务与后台守护进程，已有本地历史记录会保留。确定关闭吗？`
            : "关闭「智能工作（Beta）」将停止后台守护进程并隐藏所有智能工作入口，已有本地历史记录会保留。确定关闭吗？";
        let confirmed = false;
        try {
          confirmed = await confirmDialog(msg, {
            title: "关闭智能工作（Beta）",
            kind: "warning",
            okLabel: "关闭功能",
            cancelLabel: "保持开启",
          });
        } catch {
          confirmed = window.confirm(msg);
        }
        if (!confirmed) return;
      }
      await api.intelligenceSaveSettings({
        ...current.config,
        enabled: nextEnabled,
      });
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="card">
      <SettingsSectionHeader
        icon={<Sparkles size={16} />}
        title="实验性功能"
        description="默认关闭，按需开启；开关仅保存在本机，不随工作空间同步"
        actions={<Badge tone="info" size="sm">Beta</Badge>}
      />
      {error && <ErrorBox message={error} />}
      <SwitchRow
        title="智能工作（Beta）"
        description="启用自主任务、工作流编排、本机 Agent 接入与交付物工作台。关闭后界面、托盘与 CLI/MCP 均停用相关入口，已有本地记录会保留。"
        checked={intelligenceEnabled}
        disabled={busy}
        onChange={(checked) => void toggleIntelligence(checked)}
      />
    </div>
  );
}
