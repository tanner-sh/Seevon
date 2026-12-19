import { Time } from "../../components/Time";
import { useCallback, useEffect, useMemo, useState } from "react";
import { Blocks, RefreshCw, ShieldCheck, Terminal } from "lucide-react";
import { api, errorMessage, SETTINGS_CHANGED_EVENT, type AuditLogEntry, type CliMcpStatus, type McpAccessConfig, type Service } from "../../api";
import { Badge, CodeSnippet, ErrorBox, SettingsCardSkeleton, SettingsDisclosure, SettingsRow, SettingsSectionHeader, StatusBadge, SwitchRow } from "../../components/common";
import { useSettings } from "../../state/settings";

const WRITE_SERVICES: { service: Service; title: string; description: string }[] = [
  { service: "jira", title: "允许写入 Jira", description: "建单、流转、评论、记工时" },
  { service: "confluence", title: "允许写入 Confluence", description: "编辑和新建页面、发布知识库文档" },
  { service: "gitlab", title: "允许写入 GitLab", description: "创建和更新合并请求、评审评论、Approve；合并分支始终不允许" },
];

type ToolsetDef = { id: string; aliases?: string[]; title: string; description: string };

function buildToolsets(intelligenceEnabled: boolean): ToolsetDef[] {
  return [
    { id: "core", aliases: ["today"], title: "今天与全局核心（core / today）", description: "今日关注、全局搜索、工作记录与互动动态" },
    { id: "workspace", title: "工作空间（workspace）", description: "待办、笔记、知识库文档、标签与反向链接" },
    ...(intelligenceEnabled
      ? [{ id: "tasks", title: "自主任务（tasks）", description: "任务创建与流转、工作流模板、审批与关联对象" }]
      : []),
    { id: "jira", title: "Jira（jira）", description: "问题检索、详情、流转、评论、工时与个人统计" },
    { id: "wiki", title: "Confluence（wiki）", description: "空间浏览、本机索引检索与双步安全编辑" },
    { id: "weekly", title: "周报（weekly）", description: "周报读取、草稿汇总与保存" },
    { id: "gitlab", title: "GitLab（gitlab）", description: "项目、代码树、流水线与合并请求评审" },
  ];
}

function resolveActiveToolsets(configured: string[], toolsets: ToolsetDef[]): Set<string> {
  if (configured.length === 0) {
    return new Set(toolsets.map((t) => t.id));
  }
  const active = new Set<string>();
  for (const raw of configured) {
    const lower = raw.trim().toLowerCase();
    const matched = toolsets.find((t) => t.id === lower || t.aliases?.includes(lower));
    if (matched) active.add(matched.id);
  }
  return active;
}

export function CliMcpSettingsCard() {
  const { intelligenceEnabled } = useSettings();
  const toolsets = useMemo(() => buildToolsets(intelligenceEnabled), [intelligenceEnabled]);
  const [status, setStatus] = useState<CliMcpStatus | null>(null);
  const [mcp, setMcp] = useState<McpAccessConfig | null>(null);
  const [logs, setLogs] = useState<AuditLogEntry[]>([]);
  const [showLogs, setShowLogs] = useState(false);
  const [busy, setBusy] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);

  const loadAll = useCallback(async () => {
    setLoadError(null);
    try {
      const [st, cfg, audit] = await Promise.all([api.cliMcpStatus(), api.mcpGetSettings(), api.auditLogs(20)]);
      setStatus(st);
      setMcp(cfg);
      setLogs(audit);
    } catch (e) {
      setLoadError(errorMessage(e));
    }
  }, []);

  useEffect(() => {
    void loadAll();
    return api.subscribe(SETTINGS_CHANGED_EVENT, () => {
      void loadAll();
    });
  }, [loadAll]);

  const updatePolicy = async (next: McpAccessConfig) => {
    setBusy(true);
    setActionError(null);
    try {
      setMcp(await api.mcpSaveSettings(next));
    } catch (e) {
      setActionError(errorMessage(e));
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

  const toggleToolset = (toolsetId: string, checked: boolean) => {
    if (!mcp) return;
    const next = resolveActiveToolsets(mcp.enabledToolsets, toolsets);
    if (checked) next.add(toolsetId);
    else next.delete(toolsetId);
    if (next.size === 0) return;
    // 全部启用时保存为空数组（与后端“空表示启用全部标准工具集”契约保持一致）
    const enabledToolsets =
      next.size === toolsets.length ? [] : toolsets.map((t) => t.id).filter((id) => next.has(id));
    void updatePolicy({ ...mcp, enabledToolsets });
  };

  const installCli = async () => {
    setBusy(true);
    setActionError(null);
    try {
      setStatus(await api.cliInstallPath());
    } catch (e) {
      setActionError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  const cardDescription = (
    <>
      通过 <code>seevon</code> 命令和标准 MCP 协议，把工作空间、本机索引和企业连接器提供给终端脚本与外部 Agent（Claude Code、Codex、Antigravity、Cursor 等）。
    </>
  );

  if (!status || !mcp) {
    return (
      <div className="card">
        <SettingsSectionHeader icon={<Terminal size={16} />} title="命令行与 MCP" description={cardDescription} />
        {loadError ? <ErrorBox message={loadError} onRetry={() => void loadAll()} /> : <SettingsCardSkeleton rows={4} />}
      </div>
    );
  }

  const activeToolsets = resolveActiveToolsets(mcp.enabledToolsets, toolsets);

  return (
    <div className="card">
      <SettingsSectionHeader
        icon={<Terminal size={16} />}
        title="命令行与 MCP"
        description={cardDescription}
        actions={
          <StatusBadge tone={status.ipcOnline ? "ok" : "neutral"}>
            {status.ipcOnline ? "桌面协同在线" : "未启动"}
          </StatusBadge>
        }
      />

      <SettingsRow
        title="桌面协同"
        description={
          status.ipcOnline
            ? "命令行和 MCP 的调用会通过桌面端执行，界面实时刷新；桌面端关闭时自动改为直连本机数据"
            : "桌面端 IPC 尚未就绪，命令行和 MCP 将自动改为直连本机数据"
        }
        control={
          <StatusBadge tone={status.ipcOnline ? "ok" : "neutral"}>
            {status.ipcOnline ? "在线" : "未启动"}
          </StatusBadge>
        }
      />

      <div className="field">
        <span>命令行工具</span>
        <div className="grow">
          <div className="settings-path-row">
            <code className="path-code grow">{status.installedInLocalBin ? status.symlinkPath : status.binaryPath ?? "尚未构建 seevon"}</code>
            <button type="button" className="btn" disabled={busy || !status.binaryPath} onClick={() => void installCli()}>
              {status.installedInLocalBin ? "更新命令" : `安装到 ${status.localBinDir || "~/.local/bin"}`}
            </button>
          </div>
          {status.installedInLocalBin && !status.localBinInPath && (
            <p className="muted small">
              请在终端环境配置中加入 <code>{status.pathHint || 'export PATH="$HOME/.local/bin:$PATH"'}</code>，之后就可以直接运行 <code>seevon doctor</code>。
            </p>
          )}
        </div>
      </div>

      <div className="card-section">
        <div className="settings-subhead">
          <ShieldCheck size={15} />
          <h3>MCP 写权限</h3>
        </div>
        <p className="settings-subnote">
          已启动的外部 MCP 会话在重连后刷新工具清单，实时门禁立即生效。
        </p>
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
        <div className="settings-subhead">
          <Blocks size={15} />
          <h3>启用的 MCP 工具集</h3>
        </div>
        <p className="settings-subnote">
          按需暴露工具集以减少外部 Agent 上下文占用（至少保留 1 个工具集；已启动的外部 MCP 会话在重连后刷新工具清单，实时门禁立即生效）。
        </p>
        {toolsets.map((ts) => {
          const checked = activeToolsets.has(ts.id);
          const lastRemaining = checked && activeToolsets.size <= 1;
          return (
            <SwitchRow
              key={ts.id}
              title={ts.title}
              description={ts.description}
              checked={checked}
              disabled={busy || lastRemaining}
              onChange={(nextChecked) => toggleToolset(ts.id, nextChecked)}
            />
          );
        })}
      </div>

      <div className="card-section">
        <SettingsDisclosure
          title="接入外部 Agent"
          description="复制对应客户端配置片段（Claude Code、Codex、Cursor / Antigravity 等）"
          badge={<Badge size="sm">3 份配置</Badge>}
        >
          <CodeSnippet label="Claude Code" code={status.claudeCodeCommand} />
          <CodeSnippet label="Codex（~/.codex/config.toml）" code={status.codexTomlSnippet} />
          <CodeSnippet label="通用 MCP 配置（Cursor、Antigravity 等）" code={status.mcpJsonSnippet} />
        </SettingsDisclosure>
      </div>

      <div className="card-section">
        <SettingsDisclosure
          title="审计记录"
          description="命令行和 MCP 发起的写操作都会记录在本机，包括被拦截的操作"
          badge={<Badge size="sm">{logs.length} 条</Badge>}
          open={showLogs}
          onOpenChange={(next) => {
            setShowLogs(next);
            if (next) void api.auditLogs(20).then(setLogs, (e) => setActionError(errorMessage(e)));
          }}
          actions={
            showLogs ? (
              <button
                type="button"
                className="btn subtle small-btn"
                onClick={() => void api.auditLogs(20).then(setLogs, (e) => setActionError(errorMessage(e)))}
              >
                <RefreshCw size={13} />
                刷新
              </button>
            ) : undefined
          }
        >
          <ul className="audit-list">
            {logs.length === 0 ? (
              <li className="muted small">暂无写操作记录。</li>
            ) : (
              logs.map((item) => (
                <li key={item.id}>
                  <div className="audit-line">
                    <Badge size="sm">{item.channel.toUpperCase()}</Badge>
                    <code>{item.action}</code>
                    <span className="ellipsis grow muted small">{item.resource}</span>
                    <Badge size="sm" tone={item.allowed ? "ok" : "error"}>{item.allowed ? "已放行" : "已拦截"}</Badge>
                  </div>
                  <div className="muted small">
                    <Time value={item.at} /> · {item.actor}
                    {item.detail ? ` · ${item.detail}` : ""}
                    {!item.allowed && item.error ? ` · ${item.error}` : ""}
                  </div>
                </li>
              ))
            )}
          </ul>
        </SettingsDisclosure>
      </div>

      {actionError && <ErrorBox message={actionError} />}
    </div>
  );
}
