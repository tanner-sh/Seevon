import { useEffect, useState } from "react";
import { RefreshCw, ShieldCheck, Terminal } from "lucide-react";
import { api, errorMessage, type AuditLogEntry, type CliMcpStatus, type McpAccessConfig, type Service } from "../../api";
import { CodeSnippet, ErrorBox, SwitchRow } from "../../components/common";
import { formatTime } from "../../lib/format";

const WRITE_SERVICES: { service: Service; title: string; description: string }[] = [
  { service: "jira", title: "允许写入 Jira", description: "建单、流转、评论、记工时" },
  { service: "confluence", title: "允许写入 Confluence", description: "编辑和新建页面、发布知识库文档" },
  { service: "gitlab", title: "允许写入 GitLab", description: "创建和更新合并请求、评审评论、Approve；合并分支始终不允许" },
];

export function CliMcpSettingsCard() {
  const [status, setStatus] = useState<CliMcpStatus | null>(null);
  const [mcp, setMcp] = useState<McpAccessConfig | null>(null);
  const [logs, setLogs] = useState<AuditLogEntry[]>([]);
  const [showLogs, setShowLogs] = useState(false);
  const [busy, setBusy] = useState(false);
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

  if (!status || !mcp) {
    return error ? <ErrorBox message={error} /> : null;
  }

  return (
    <div className="card">
      <div className="service-head">
        <span className="service-icon">
          <Terminal size={16} />
        </span>
        <div>
          <h2>命令行与 MCP</h2>
          <p className="muted small">
            通过 <code>seevon</code> 命令和标准 MCP 协议，把工作空间、本机索引和企业连接器提供给终端脚本与外部 Agent（Claude Code、Codex、Antigravity、Cursor 等）。
          </p>
        </div>
      </div>

      <div className="field">
        <span>桌面协同</span>
        <span className="session-state">
          <span className={`dot ${status.ipcOnline ? "ok" : ""}`} />
          {status.ipcOnline ? "在线：命令行和 MCP 的调用会通过桌面端执行，界面实时刷新；桌面端关闭时自动改为直连本机数据" : "未启动"}
        </span>
      </div>

      <div className="field">
        <span>命令行工具</span>
        <div className="grow">
          <div className="row-actions">
            <code className="path-code grow">{status.installedInLocalBin ? status.symlinkPath : status.binaryPath ?? "尚未构建 seevon"}</code>
            <button className="btn" disabled={busy || !status.binaryPath} onClick={installCli}>
              {status.installedInLocalBin ? "更新链接" : "安装到 ~/.local/bin"}
            </button>
          </div>
          {status.installedInLocalBin && !status.localBinInPath && (
            <p className="muted small">
              请在 Shell 配置中加入 <code>export PATH="$HOME/.local/bin:$PATH"</code>，之后就可以直接运行 <code>seevon doctor</code>。
            </p>
          )}
        </div>
      </div>

      <div className="card-section">
        <div className="settings-subhead">
          <ShieldCheck size={15} />
          <h3>MCP 写权限</h3>
        </div>
        <SwitchRow
          title="只读模式"
          description="外部 Agent 不能修改本地待办、笔记和知识库，也不能写入任何外部系统"
          checked={mcp.readOnly}
          disabled={busy}
          onChange={(checked) => void updatePolicy({ ...mcp, readOnly: checked })}
        />
        {!mcp.readOnly &&
          WRITE_SERVICES.map(({ service, title, description }) => (
            <SwitchRow
              key={service}
              title={title}
              description={description}
              checked={mcp.allowWriteServices.includes(service)}
              disabled={busy}
              onChange={(checked) => toggleService(service, checked)}
            />
          ))}
      </div>

      <div className="card-section">
        <h3>接入外部 Agent</h3>
        <CodeSnippet label="Claude Code" code={status.claudeCodeCommand} />
        <CodeSnippet label="Codex（~/.codex/config.toml）" code={status.codexTomlSnippet} />
        <CodeSnippet label="通用 MCP 配置（Cursor、Antigravity 等）" code={status.mcpJsonSnippet} />
      </div>

      <div className="card-section">
        <div className="session-row">
          <div>
            <h3>审计记录</h3>
            <p className="muted small">命令行和 MCP 发起的写操作都会记录在本机，包括被拦截的操作。</p>
          </div>
          <button
            className="btn subtle"
            onClick={() => {
              setShowLogs((v) => !v);
              void api.auditLogs(20).then(setLogs);
            }}
          >
            <RefreshCw size={13} />
            {showLogs ? "收起" : `查看最近 ${logs.length} 条`}
          </button>
        </div>
        {showLogs && (
          <ul className="audit-list">
            {logs.length === 0 ? (
              <li className="muted small">暂无写操作记录。</li>
            ) : (
              logs.map((item) => (
                <li key={item.id}>
                  <div className="audit-line">
                    <span className="tone-chip">{item.channel.toUpperCase()}</span>
                    <code>{item.action}</code>
                    <span className="ellipsis grow muted small">{item.resource}</span>
                    <span className={`tone-chip ${item.allowed ? "ok" : "error"}`}>{item.allowed ? "已放行" : "已拦截"}</span>
                  </div>
                  <div className="muted small">
                    {formatTime(new Date(item.at).toISOString())} · {item.actor}
                    {item.detail ? ` · ${item.detail}` : ""}
                    {!item.allowed && item.error ? ` · ${item.error}` : ""}
                  </div>
                </li>
              ))
            )}
          </ul>
        )}
      </div>

      {error && <ErrorBox message={error} />}
    </div>
  );
}
