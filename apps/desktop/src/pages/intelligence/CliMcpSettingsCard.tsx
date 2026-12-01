import { useEffect, useState } from "react";
import { Check, Copy, RefreshCw, ShieldCheck, Terminal } from "lucide-react";
import { api, errorMessage, type AuditLogEntry, type CliMcpStatus, type McpAccessConfig, type Service } from "../../api";
import { formatTime } from "../../lib/format";

const WRITE_SERVICES: { service: Service; label: string }[] = [
  { service: "jira", label: "允许 MCP 写入 Jira（建单、流转、评论、工时）" },
  { service: "confluence", label: "允许 MCP 写入 Confluence（无损编辑、新建页面、发布知识库）" },
  { service: "gitlab", label: "允许 MCP 写入 GitLab（创建/更新 MR、审查评论、Approve；合并分支始终禁用）" },
];

export function CliMcpSettingsCard() {
  const [status, setStatus] = useState<CliMcpStatus | null>(null);
  const [mcp, setMcp] = useState<McpAccessConfig | null>(null);
  const [logs, setLogs] = useState<AuditLogEntry[]>([]);
  const [showLogs, setShowLogs] = useState(false);
  const [busy, setBusy] = useState(false);
  const [copied, setCopied] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const loadAll = async () => {
    try {
      const [st, cfg, audit] = await Promise.all([api.cliMcpStatus(), api.mcpGetSettings(), api.auditLogs(20)]);
      setStatus(st);
      setMcp(cfg);
      setLogs(audit);
    } catch (e) {
      setError(errorMessage(e));
    }
  };

  useEffect(() => {
    void loadAll();
  }, []);

  const updatePolicy = async (next: McpAccessConfig) => {
    setBusy(true);
    setError(null);
    try {
      setMcp(await api.mcpSaveSettings(next));
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  const toggleService = (svc: Service, checked: boolean) => {
    if (!mcp) return;
    const set = new Set(mcp.allowWriteServices);
    if (checked) set.add(svc);
    else set.delete(svc);
    void updatePolicy({ ...mcp, allowWriteServices: [...set] });
  };

  const installCli = async () => {
    setBusy(true);
    setError(null);
    try {
      setStatus(await api.cliInstallPath());
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  const copyText = async (key: string, text: string) => {
    await navigator.clipboard.writeText(text);
    setCopied(key);
    setTimeout(() => setCopied((cur) => (cur === key ? null : cur)), 1800);
  };

  if (!status || !mcp) {
    return error ? <p className="notice error">{error}</p> : null;
  }

  return (
    <div className="card">
      <div className="service-head">
        <span className="service-icon">
          <Terminal size={16} />
        </span>
        <div>
          <h2>命令行与 MCP 接入</h2>
          <p className="muted small">
            通过统一命令 <code>seevon</code> 与标准 MCP 协议将工作空间、全文索引和企业连接器提供给终端脚本及外部 Agent（Claude Code、Codex、Antigravity、Cursor 等）。
          </p>
        </div>
      </div>

      <div className="field">
        <span>本地协同通道</span>
        <div className="row-actions grow">
          <span className="small grow">
            {status.ipcOnline ? "● 已就绪（CLI / MCP 调用自动共享桌面端会话并实时刷新界面；关闭桌面端后自动无缝降级为独立直连模式）" : "○ 未启动"}
          </span>
        </div>
      </div>

      <div className="field">
        <span>命令行工具</span>
        <div className="grow">
          <div className="row-actions">
            <input readOnly value={status.installedInLocalBin ? status.symlinkPath : status.binaryPath ?? "尚未构建 seevon 二进制"} />
            <button className="btn" disabled={busy || !status.binaryPath} onClick={installCli}>
              {status.installedInLocalBin ? "更新链接" : "安装到 ~/.local/bin"}
            </button>
          </div>
          {status.installedInLocalBin && !status.localBinInPath && (
            <p className="muted small">
              提示：请确保 Shell 配置中包含 <code>export PATH="$HOME/.local/bin:$PATH"</code>，随后即可直接运行 <code>seevon doctor</code>。
            </p>
          )}
        </div>
      </div>

      <div className="card-section">
        <div className="service-head" style={{ marginBottom: 8 }}>
          <ShieldCheck size={15} />
          <h3>MCP 安全与写权限边界</h3>
        </div>
        <label className="checkbox">
          <input
            type="checkbox"
            checked={mcp.readOnly}
            disabled={busy}
            onChange={(e) => void updatePolicy({ ...mcp, readOnly: e.target.checked })}
          />
          纯只读模式（禁止外部 Agent 修改本地待办、笔记、知识库草稿及任何外部系统）
        </label>
        {!mcp.readOnly &&
          WRITE_SERVICES.map(({ service, label }) => (
            <label className="checkbox" key={service}>
              <input
                type="checkbox"
                checked={mcp.allowWriteServices.includes(service)}
                disabled={busy}
                onChange={(e) => toggleService(service, e.target.checked)}
              />
              {label}
            </label>
          ))}
      </div>

      <div className="card-section">
        <h3>快速接入外部 Agent</h3>
        <div className="field">
          <span>Claude Code</span>
          <div className="row-actions grow">
            <input readOnly value={status.claudeCodeCommand} />
            <button className="btn" onClick={() => void copyText("claude", status.claudeCodeCommand)}>
              {copied === "claude" ? <Check size={14} /> : <Copy size={14} />}
              {copied === "claude" ? "已复制" : "复制命令"}
            </button>
          </div>
        </div>
        <div className="field">
          <span>通用 MCP JSON</span>
          <div className="row-actions grow">
            <input readOnly value={status.mcpJsonSnippet.replace(/\s+/g, " ")} />
            <button className="btn" onClick={() => void copyText("json", status.mcpJsonSnippet)}>
              {copied === "json" ? <Check size={14} /> : <Copy size={14} />}
              {copied === "json" ? "已复制" : "复制 JSON"}
            </button>
            <button className="btn subtle" onClick={() => void copyText("codex", status.codexTomlSnippet)}>
              {copied === "codex" ? "已复制 TOML" : "复制 Codex TOML"}
            </button>
          </div>
        </div>
      </div>

      <div className="card-section">
        <div className="row-actions" style={{ justifyContent: "space-between" }}>
          <span className="small muted">本机 CLI / MCP 写操作审计记录（最近 {logs.length} 条）</span>
          <div className="row-actions">
            <button
              className="btn subtle"
              onClick={() => {
                setShowLogs((v) => !v);
                void api.auditLogs(20).then(setLogs);
              }}
            >
              <RefreshCw size={13} />
              {showLogs ? "收起记录" : "查看记录"}
            </button>
          </div>
        </div>
        {showLogs && (
          <div style={{ marginTop: 8, maxHeight: 220, overflowY: "auto" }}>
            {logs.length === 0 ? (
              <p className="muted small">暂无外部写操作记录。</p>
            ) : (
              logs.map((item) => (
                <div key={item.id} className="small" style={{ padding: "6px 0", borderBottom: "1px solid var(--border)" }}>
                  <strong>[{item.channel.toUpperCase()}]</strong> {item.actor} · <code>{item.action}</code> ({item.resource}){" "}
                  <span className={item.allowed ? "muted" : "error-text"}>{item.allowed ? "已放行" : `已拦截：${item.error ?? ""}`}</span>
                  <div className="muted">
                    {formatTime(new Date(item.at).toISOString())} {item.detail ? `· ${item.detail}` : ""}
                  </div>
                </div>
              ))
            )}
          </div>
        )}
      </div>

      {error && <p className="notice error">{error}</p>}
    </div>
  );
}
