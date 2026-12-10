import { useCallback, useEffect, useMemo, useState } from "react";
import { Pencil, Play, Plus, RefreshCw, RotateCcw, Trash2, Webhook } from "lucide-react";
import {
  api,
  errorMessage,
  SETTINGS_CHANGED_EVENT,
  WEBHOOKS_CHANGED_EVENT,
  type SaveWebhookEndpointInput,
  type WebhookDeliveryRecord,
  type WebhookEndpointView,
  type WebhookEventCatalogItem,
  type WebhookPayloadFormat,
  type WebhookSettingsConfig,
  type WebhookTestResult,
} from "../../api";
import { ErrorBox, SwitchRow } from "../../components/common";
import { Time } from "../../components/Time";

const POLL_INTERVAL_OPTIONS: { seconds: number; label: string }[] = [
  { seconds: 60, label: "1 分钟" },
  { seconds: 180, label: "3 分钟" },
  { seconds: 300, label: "5 分钟" },
  { seconds: 900, label: "15 分钟" },
];

const FORMAT_OPTIONS: { value: WebhookPayloadFormat; label: string; urlPlaceholder: string; secretHint: string }[] = [
  {
    value: "json",
    label: "标准 JSON（OpenClaw / Agent / n8n）",
    urlPlaceholder: "http://127.0.0.1:18789/hooks/seevon 或 https://example.com/webhook",
    secretHint: "可选：填写后自动附加 X-Seevon-Signature-256 (HMAC-SHA256) 请求头",
  },
  {
    value: "feishu",
    label: "飞书群机器人",
    urlPlaceholder: "https://open.feishu.cn/open-apis/bot/v2/hook/...",
    secretHint: "若机器人开启了「签名校验」，请填入飞书签名密钥",
  },
  {
    value: "dingtalk",
    label: "钉钉群机器人",
    urlPlaceholder: "https://oapi.dingtalk.com/robot/send?access_token=...",
    secretHint: "若机器人开启了「加签」，请填入 SEC 开头的钉钉加签密钥",
  },
  {
    value: "wecom",
    label: "企业微信群机器人",
    urlPlaceholder: "https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=...",
    secretHint: "企业微信机器人默认通过 URL key 鉴权，一般可留空",
  },
  {
    value: "slack",
    label: "Slack Incoming Webhook",
    urlPlaceholder: "https://hooks.slack.com/services/...",
    secretHint: "可选：填写后附加 X-Seevon-Signature-256 签名头",
  },
  {
    value: "custom_template",
    label: "自定义 JSON 模板",
    urlPlaceholder: "http://127.0.0.1:8080/api/hooks",
    secretHint: "可选：填写后附加 X-Seevon-Signature-256 签名头",
  },
];

const FORMAT_SHORT_LABELS: Record<WebhookPayloadFormat, string> = {
  json: "标准 JSON",
  feishu: "飞书",
  dingtalk: "钉钉",
  wecom: "企业微信",
  slack: "Slack",
  custom_template: "自定义模板",
};

const DEFAULT_CUSTOM_TEMPLATE = `{
  "event": "{{event.type}}",
  "key": "{{object.key}}",
  "title": "{{object.title}}",
  "summary": "{{detail.summary}}",
  "url": "{{object.url}}",
  "cli": "{{seevon.cliCommand}}"
}`;

const DEFAULT_EVENTS = ["jira.issue.assigned", "jira.issue.mentioned", "gitlab.mr.review_requested"];

interface EndpointDraft {
  id: string | null;
  name: string;
  url: string;
  enabled: boolean;
  payloadFormat: WebhookPayloadFormat;
  customTemplate: string;
  events: string[];
  projectsText: string;
  keywordsText: string;
  ignoreSelfActions: boolean;
  autoCreateTodo: boolean;
  autoCreateTask: boolean;
  autoTaskMode: string;
  autoTaskWorkspacePath: string;
  proxyMode: string;
  signingSecret: string;
  hasSigningSecret: boolean;
  clearSigningSecret: boolean;
  headersText: string;
  existingHeaderNames: string[];
  clearSecretHeaders: boolean;
}

function emptyDraft(): EndpointDraft {
  return {
    id: null,
    name: "",
    url: "",
    enabled: true,
    payloadFormat: "json",
    customTemplate: DEFAULT_CUSTOM_TEMPLATE,
    events: [...DEFAULT_EVENTS],
    projectsText: "",
    keywordsText: "",
    ignoreSelfActions: true,
    autoCreateTodo: false,
    autoCreateTask: false,
    autoTaskMode: "plan",
    autoTaskWorkspacePath: "",
    proxyMode: "auto",
    signingSecret: "",
    hasSigningSecret: false,
    clearSigningSecret: false,
    headersText: "",
    existingHeaderNames: [],
    clearSecretHeaders: false,
  };
}

function draftFromEndpoint(ep: WebhookEndpointView): EndpointDraft {
  return {
    id: ep.id,
    name: ep.name,
    url: ep.url,
    enabled: ep.enabled,
    payloadFormat: ep.payloadFormat,
    customTemplate: ep.customTemplate ?? DEFAULT_CUSTOM_TEMPLATE,
    events: [...ep.events],
    projectsText: ep.filters.projects.join(", "),
    keywordsText: ep.filters.keywords.join(", "),
    ignoreSelfActions: ep.filters.ignoreSelfActions,
    autoCreateTodo: ep.localAction.autoCreateTodo,
    autoCreateTask: Boolean(ep.localAction.autoCreateTask),
    autoTaskMode: ep.localAction.autoTaskMode ?? "plan",
    autoTaskWorkspacePath: ep.localAction.autoTaskWorkspacePath ?? "",
    proxyMode: ep.proxyMode || "auto",
    signingSecret: "",
    hasSigningSecret: ep.hasSigningSecret,
    clearSigningSecret: false,
    headersText: "",
    existingHeaderNames: ep.secretHeaderNames,
    clearSecretHeaders: false,
  };
}

function splitCsv(raw: string): string[] {
  return raw
    .split(/[,，\n]/)
    .map((s) => s.trim())
    .filter(Boolean);
}

function parseHeadersInput(raw: string): Record<string, string> | null {
  const lines = raw
    .split("\n")
    .map((l) => l.trim())
    .filter(Boolean);
  if (lines.length === 0) return null;
  const out: Record<string, string> = {};
  for (const line of lines) {
    const idx = line.indexOf(":");
    if (idx <= 0) {
      throw new Error(`自定义请求头格式有误：${line}（应为 Header-Name: value）`);
    }
    const key = line.slice(0, idx).trim();
    const val = line.slice(idx + 1).trim();
    if (!key || !val) {
      throw new Error(`请求头名称与值均不能为空：${line}`);
    }
    out[key] = val;
  }
  return out;
}

export function WebhooksSettingsCard() {
  const [settings, setSettings] = useState<WebhookSettingsConfig | null>(null);
  const [catalog, setCatalog] = useState<WebhookEventCatalogItem[]>([]);
  const [endpoints, setEndpoints] = useState<WebhookEndpointView[]>([]);
  const [deliveries, setDeliveries] = useState<WebhookDeliveryRecord[]>([]);
  const [showDeliveries, setShowDeliveries] = useState(false);
  const [editing, setEditing] = useState<EndpointDraft | null>(null);
  const [busy, setBusy] = useState(false);
  const [polling, setPolling] = useState(false);
  const [testingId, setTestingId] = useState<string | null>(null);
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);
  const [testResults, setTestResults] = useState<Record<string, WebhookTestResult>>({});
  const [pollSummary, setPollSummary] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const loadAll = useCallback(async () => {
    try {
      const [st, eps, delivs] = await Promise.all([
        api.webhookSettingsGet(),
        api.webhookEndpointsList(),
        api.webhookDeliveriesList(null, 30),
      ]);
      setSettings(st.settings);
      setCatalog(st.catalog);
      setEndpoints(eps);
      setDeliveries(delivs);
    } catch (e) {
      setError(errorMessage(e));
    }
  }, []);

  useEffect(() => {
    void loadAll();
    const unsub1 = api.subscribe(WEBHOOKS_CHANGED_EVENT, () => {
      void loadAll();
    });
    const unsub2 = api.subscribe(SETTINGS_CHANGED_EVENT, () => {
      void loadAll();
    });
    return () => {
      unsub1();
      unsub2();
    };
  }, [loadAll]);

  const groupedCatalog = useMemo(() => {
    const map = new Map<string, WebhookEventCatalogItem[]>();
    for (const item of catalog) {
      const list = map.get(item.group) ?? [];
      list.push(item);
      map.set(item.group, list);
    }
    return [...map.entries()];
  }, [catalog]);

  const saveGlobalSettings = async (next: WebhookSettingsConfig) => {
    setBusy(true);
    setError(null);
    try {
      const res = await api.webhookSettingsSave(next);
      setSettings(res.settings);
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  const triggerPollNow = async () => {
    setPolling(true);
    setError(null);
    setPollSummary(null);
    try {
      const rep = await api.webhookPollNow();
      setPollSummary(
        `检查完成：新事件 ${rep.eventsDetected} 条，投递成功 ${rep.deliveriesSucceeded} 条` +
          (rep.deliveriesFailed > 0 ? `，失败 ${rep.deliveriesFailed} 条` : "") +
          (rep.todosCreated > 0 ? `，新建待办 ${rep.todosCreated} 项` : ""),
      );
      await loadAll();
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setPolling(false);
    }
  };

  const toggleEndpointEnabled = async (ep: WebhookEndpointView, enabled: boolean) => {
    setBusy(true);
    setError(null);
    try {
      await api.webhookEndpointSave({
        id: ep.id,
        name: ep.name,
        url: ep.url,
        enabled,
        payloadFormat: ep.payloadFormat,
        customTemplate: ep.customTemplate,
        events: ep.events,
        filters: ep.filters,
        localAction: ep.localAction,
        proxyMode: ep.proxyMode,
        timeoutMs: ep.timeoutMs,
        maxRetries: ep.maxRetries,
      });
      await loadAll();
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  const runTest = async (ep: WebhookEndpointView) => {
    setTestingId(ep.id);
    setError(null);
    try {
      const sampleEvent = ep.events.find((e) => !e.includes("*")) ?? null;
      const res = await api.webhookEndpointTest(ep.id, sampleEvent);
      setTestResults((prev) => ({ ...prev, [ep.id]: res }));
      await loadAll();
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setTestingId(null);
    }
  };

  const removeEndpoint = async (ep: WebhookEndpointView) => {
    setBusy(true);
    setError(null);
    try {
      await api.webhookEndpointDelete(ep.id);
      setConfirmDeleteId(null);
      if (editing?.id === ep.id) setEditing(null);
      await loadAll();
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  const submitDraft = async () => {
    if (!editing) return;
    setBusy(true);
    setError(null);
    try {
      const secretHeaders = parseHeadersInput(editing.headersText);
      const input: SaveWebhookEndpointInput = {
        id: editing.id,
        name: editing.name,
        url: editing.url,
        enabled: editing.enabled,
        payloadFormat: editing.payloadFormat,
        customTemplate: editing.payloadFormat === "custom_template" ? editing.customTemplate : null,
        events: editing.events,
        filters: {
          projects: splitCsv(editing.projectsText),
          keywords: splitCsv(editing.keywordsText),
          ignoreSelfActions: editing.ignoreSelfActions,
        },
        localAction: __SEEVON_INTELLIGENCE__
          ? {
              autoCreateTodo: editing.autoCreateTodo,
              autoCreateTask: editing.autoCreateTask,
              autoTaskMode: editing.autoTaskMode,
              autoTaskWorkspacePath: editing.autoTaskWorkspacePath.trim() || null,
            }
          : {
              autoCreateTodo: editing.autoCreateTodo,
            },
        proxyMode: editing.proxyMode,
        signingSecret: editing.signingSecret.trim() || null,
        clearSigningSecret: editing.clearSigningSecret,
        secretHeaders,
        clearSecretHeaders: editing.clearSecretHeaders,
      };
      await api.webhookEndpointSave(input);
      setEditing(null);
      await loadAll();
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  const retryDelivery = async (id: string) => {
    setBusy(true);
    setError(null);
    try {
      await api.webhookDeliveryRetry(id);
      await loadAll();
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  if (!settings) {
    return error ? <ErrorBox message={error} /> : null;
  }

  const activeFormatMeta =
    FORMAT_OPTIONS.find((f) => f.value === editing?.payloadFormat) ?? FORMAT_OPTIONS[0];

  return (
    <div className="card">
      <div className="card-title">
        <div className="service-head">
          <span className="service-icon">
            <Webhook size={16} />
          </span>
          <div>
            <h2>Webhook 与自动化</h2>
            <p className="muted small">
              当收到新指派的 Jira 问题、待我审核的 GitLab 合并请求或 Wiki 互动时，主动请求外部 Webhook（如本机 Agent、自动化服务或飞书/钉钉/企微机器人）。签名密钥仅保存在系统钥匙串。
            </p>
          </div>
        </div>
        <div className="row-actions">
          <button className="btn subtle" disabled={polling || busy} onClick={() => void triggerPollNow()}>
            <RefreshCw size={13} className={polling ? "spin" : undefined} />
            {polling ? "检查中…" : "立即检查"}
          </button>
          <button className="btn primary" disabled={busy} onClick={() => setEditing(emptyDraft())}>
            <Plus size={14} />
            新建 Webhook
          </button>
        </div>
      </div>

      {pollSummary && <p className="muted small">{pollSummary}</p>}

      <SwitchRow
        title="启用后台增量监控与 Webhook 推送"
        description="后台定期检查已连接服务的增量动态，命中订阅规则时自动推送（网络异常按指数退避自动重试）"
        checked={settings.enabled}
        disabled={busy}
        onChange={(enabled) => void saveGlobalSettings({ ...settings, enabled })}
      />

      <div className="field">
        <span>检查间隔</span>
        <div className="segmented">
          {POLL_INTERVAL_OPTIONS.map((opt) => (
            <button
              key={opt.seconds}
              type="button"
              disabled={busy || !settings.enabled}
              className={settings.pollIntervalSeconds === opt.seconds ? "active" : ""}
              onClick={() => void saveGlobalSettings({ ...settings, pollIntervalSeconds: opt.seconds })}
            >
              {opt.label}
            </button>
          ))}
        </div>
      </div>

      {/* 端点列表 */}
      <div className="card-section">
        <h3>已配置的端点（{endpoints.length}）</h3>
        {endpoints.length === 0 ? (
          <p className="muted small">
            尚未添加 Webhook。点击右上角「新建 Webhook」，或通过终端运行 <code>seevon webhook add</code> 快速配置。
          </p>
        ) : (
          <ul className="audit-list" style={{ maxHeight: "none" }}>
            {endpoints.map((ep) => {
              const testRes = testResults[ep.id];
              return (
                <li key={ep.id}>
                  <div className="audit-line" style={{ flexWrap: "wrap" }}>
                    <span className={`tone-chip ${ep.enabled ? "ok" : ""}`}>
                      {ep.enabled ? "启用中" : "已暂停"}
                    </span>
                    <strong style={{ fontSize: 13.5 }}>{ep.name}</strong>
                    <span className="tone-chip info">{FORMAT_SHORT_LABELS[ep.payloadFormat]}</span>
                    {ep.hasSigningSecret && <span className="tone-chip">已配密钥</span>}
                    {ep.localAction.autoCreateTodo && <span className="tone-chip">自动转待办</span>}
                    {__SEEVON_INTELLIGENCE__ && ep.localAction.autoCreateTask && (
                      <span className="tone-chip info">自动建任务 ({ep.localAction.autoTaskMode ?? "plan"})</span>
                    )}
                    {ep.consecutiveFailures > 0 && (
                      <span className="tone-chip error" title={ep.lastError ?? undefined}>
                        连续失败 {ep.consecutiveFailures} 次
                      </span>
                    )}
                    <span className="grow" />
                    <div className="row-actions">
                      <button
                        type="button"
                        className="btn subtle"
                        disabled={testingId === ep.id || busy}
                        onClick={() => void runTest(ep)}
                      >
                        <Play size={12} />
                        {testingId === ep.id ? "发送中…" : "发送测试"}
                      </button>
                      <button
                        type="button"
                        className="btn subtle"
                        disabled={busy}
                        onClick={() => void toggleEndpointEnabled(ep, !ep.enabled)}
                      >
                        {ep.enabled ? "暂停" : "启用"}
                      </button>
                      <button
                        type="button"
                        className="btn subtle"
                        disabled={busy}
                        onClick={() => {
                          setConfirmDeleteId(null);
                          setEditing(draftFromEndpoint(ep));
                        }}
                      >
                        <Pencil size={12} />
                        编辑
                      </button>
                      {confirmDeleteId === ep.id ? (
                        <>
                          <button
                            type="button"
                            className="btn danger"
                            disabled={busy}
                            onClick={() => void removeEndpoint(ep)}
                          >
                            确认删除
                          </button>
                          <button
                            type="button"
                            className="btn subtle"
                            disabled={busy}
                            onClick={() => setConfirmDeleteId(null)}
                          >
                            取消
                          </button>
                        </>
                      ) : (
                        <button
                          type="button"
                          className="btn subtle"
                          disabled={busy}
                          title="删除此 Webhook 端点"
                          onClick={() => setConfirmDeleteId(ep.id)}
                        >
                          <Trash2 size={12} />
                        </button>
                      )}
                    </div>
                  </div>
                  <div className="muted small" style={{ wordBreak: "break-all" }}>
                    <code>{ep.url}</code> · 订阅 {ep.events.length} 项事件
                    {ep.filters.projects.length > 0 && ` · 项目过滤：${ep.filters.projects.join(", ")}`}
                    {ep.lastError && ` · 最近错误：${ep.lastError}`}
                  </div>
                  {testRes && (
                    <div className="muted small">
                      {testRes.ok ? (
                        <span className="tone-chip ok">
                          ✓ 测试成功（HTTP {testRes.httpStatus ?? 200} · {testRes.durationMs} ms）
                        </span>
                      ) : (
                        <span className="tone-chip error">
                          ✗ 测试失败：{testRes.error ?? "未知错误"}
                        </span>
                      )}
                    </div>
                  )}
                </li>
              );
            })}
          </ul>
        )}
      </div>

      {/* 新建 / 编辑表单 */}
      {editing && (
        <div className="card-section">
          <h3>{editing.id ? `编辑 Webhook：${editing.name || editing.id}` : "新建出站 Webhook"}</h3>
          <label className="field">
            <span>名称</span>
            <input
              value={editing.name}
              placeholder="例如：本机 OpenClaw 助手 / 研发组飞书提醒"
              onChange={(e) => setEditing({ ...editing, name: e.target.value })}
            />
          </label>
          <label className="field">
            <span>消息格式</span>
            <select
              value={editing.payloadFormat}
              onChange={(e) =>
                setEditing({ ...editing, payloadFormat: e.target.value as WebhookPayloadFormat })
              }
            >
              {FORMAT_OPTIONS.map((opt) => (
                <option key={opt.value} value={opt.value}>
                  {opt.label}
                </option>
              ))}
            </select>
          </label>
          <label className="field">
            <span>目标 URL</span>
            <input
              value={editing.url}
              placeholder={activeFormatMeta.urlPlaceholder}
              onChange={(e) => setEditing({ ...editing, url: e.target.value })}
            />
          </label>
          <div className="field">
            <span>签名密钥</span>
            <div className="grow">
              <input
                type="password"
                autoComplete="new-password"
                value={editing.signingSecret}
                placeholder={
                  editing.hasSigningSecret && !editing.clearSigningSecret
                    ? "已保存在钥匙串（留空保持不变）"
                    : activeFormatMeta.secretHint
                }
                onChange={(e) =>
                  setEditing({
                    ...editing,
                    signingSecret: e.target.value,
                    clearSigningSecret: false,
                  })
                }
              />
              {editing.hasSigningSecret && (
                <div className="muted small" style={{ marginTop: 4 }}>
                  <label style={{ display: "inline-flex", alignItems: "center", gap: 6, cursor: "pointer" }}>
                    <input
                      type="checkbox"
                      checked={editing.clearSigningSecret}
                      onChange={(e) =>
                        setEditing({
                          ...editing,
                          clearSigningSecret: e.target.checked,
                          signingSecret: e.target.checked ? "" : editing.signingSecret,
                        })
                      }
                    />
                    保存时清除已配置的签名密钥
                  </label>
                </div>
              )}
            </div>
          </div>

          {editing.payloadFormat === "custom_template" && (
            <label className="field">
              <span>JSON 模板</span>
              <div className="grow">
                <textarea
                  rows={7}
                  value={editing.customTemplate}
                  onChange={(e) => setEditing({ ...editing, customTemplate: e.target.value })}
                  style={{ width: "100%", fontFamily: "var(--mono)" }}
                />
                <p className="muted small" style={{ marginTop: 4 }}>
                  可用变量：<code>{"{{event.type}}"}</code>、<code>{"{{object.key}}"}</code>、
                  <code>{"{{object.title}}"}</code>、<code>{"{{object.url}}"}</code>、
                  <code>{"{{object.project}}"}</code>、<code>{"{{actor.displayName}}"}</code>、
                  <code>{"{{detail.summary}}"}</code>、<code>{"{{detail.text}}"}</code>、
                  <code>{"{{seevon.cliCommand}}"}</code>（自动安全转义 JSON 特殊字符）。
                </p>
              </div>
            </label>
          )}

          <div className="field" style={{ alignItems: "flex-start" }}>
            <span style={{ paddingTop: 4 }}>触发事件</span>
            <div className="grow" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
              {groupedCatalog.map(([groupName, groupItems]) => {
                const allSelected = groupItems.every((it) => editing.events.includes(it.eventType));
                return (
                  <div key={groupName}>
                    <div className="row-actions" style={{ marginBottom: 4 }}>
                      <strong style={{ fontSize: 12.5 }}>{groupName}</strong>
                      <button
                        type="button"
                        className="link-btn"
                        style={{ fontSize: 12 }}
                        onClick={() => {
                          const set = new Set(editing.events);
                          if (allSelected) {
                            for (const it of groupItems) set.delete(it.eventType);
                          } else {
                            for (const it of groupItems) set.add(it.eventType);
                          }
                          setEditing({ ...editing, events: [...set] });
                        }}
                      >
                        {allSelected ? "取消全选" : "全选本组"}
                      </button>
                    </div>
                    <div
                      style={{
                        display: "grid",
                        gridTemplateColumns: "repeat(auto-fill, minmax(210px, 1fr))",
                        gap: "6px 12px",
                      }}
                    >
                      {groupItems.map((it) => {
                        const checked = editing.events.includes(it.eventType);
                        return (
                          <label
                            key={it.eventType}
                            title={it.description}
                            style={{
                              display: "inline-flex",
                              alignItems: "center",
                              gap: 6,
                              fontSize: 12.5,
                              cursor: "pointer",
                            }}
                          >
                            <input
                              type="checkbox"
                              checked={checked}
                              onChange={(e) => {
                                const set = new Set(editing.events);
                                if (e.target.checked) set.add(it.eventType);
                                else set.delete(it.eventType);
                                setEditing({ ...editing, events: [...set] });
                              }}
                            />
                            <span>{it.label}</span>
                          </label>
                        );
                      })}
                    </div>
                  </div>
                );
              })}
            </div>
          </div>

          <label className="field">
            <span>项目过滤</span>
            <input
              value={editing.projectsText}
              placeholder="可选：如 AUTH, DEMO, team/core（逗号分隔，留空则匹配全部项目）"
              onChange={(e) => setEditing({ ...editing, projectsText: e.target.value })}
            />
          </label>
          <label className="field">
            <span>关键词过滤</span>
            <input
              value={editing.keywordsText}
              placeholder="可选：标题或摘要包含任一词才触发（逗号分隔，留空不过滤）"
              onChange={(e) => setEditing({ ...editing, keywordsText: e.target.value })}
            />
          </label>
          <div className="field">
            <span>代理策略</span>
            <div className="segmented">
              {[
                { id: "auto", label: "自动（本机 127.0.0.1 直连）" },
                { id: "direct", label: "强制直连" },
                { id: "app_proxy", label: "使用应用代理" },
              ].map((m) => (
                <button
                  key={m.id}
                  type="button"
                  className={editing.proxyMode === m.id ? "active" : ""}
                  onClick={() => setEditing({ ...editing, proxyMode: m.id })}
                >
                  {m.label}
                </button>
              ))}
            </div>
          </div>
          <div className="field" style={{ alignItems: "flex-start" }}>
            <span style={{ paddingTop: 6 }}>自定义头</span>
            <div className="grow">
              <textarea
                rows={2}
                value={editing.headersText}
                placeholder={
                  editing.existingHeaderNames.length > 0 && !editing.clearSecretHeaders
                    ? `已保存请求头：${editing.existingHeaderNames.join(", ")}（留空保持不变，每行一个 Header-Name: value）`
                    : "可选，每行一个，如 Authorization: Bearer xxx（安全保存在钥匙串）"
                }
                onChange={(e) =>
                  setEditing({
                    ...editing,
                    headersText: e.target.value,
                    clearSecretHeaders: false,
                  })
                }
                style={{ width: "100%", fontFamily: "var(--mono)" }}
              />
              {editing.existingHeaderNames.length > 0 && (
                <div className="muted small" style={{ marginTop: 4 }}>
                  <label style={{ display: "inline-flex", alignItems: "center", gap: 6, cursor: "pointer" }}>
                    <input
                      type="checkbox"
                      checked={editing.clearSecretHeaders}
                      onChange={(e) =>
                        setEditing({
                          ...editing,
                          clearSecretHeaders: e.target.checked,
                          headersText: e.target.checked ? "" : editing.headersText,
                        })
                      }
                    />
                    保存时清空已保存的自定义请求头
                  </label>
                </div>
              )}
            </div>
          </div>

          <SwitchRow
            title="忽略我自己触发的变更"
            description="防止自己发表评论或发起合并请求时反向触发自己的 Webhook"
            checked={editing.ignoreSelfActions}
            onChange={(ignoreSelfActions) => setEditing({ ...editing, ignoreSelfActions })}
          />
          <SwitchRow
            title="命中时自动加入我的待办"
            description="按来源引用自动去重创建未完成待办，不重复建项"
            checked={editing.autoCreateTodo}
            onChange={(autoCreateTodo) => setEditing({ ...editing, autoCreateTodo })}
          />

          {__SEEVON_INTELLIGENCE__ && (
            <>
              <SwitchRow
                title="命中时自动在智能工作台建立任务"
                description="自动关联来源上下文，强制保留人工交付确认门禁且自动拦截自触发环路"
                checked={editing.autoCreateTask}
                onChange={(autoCreateTask) => setEditing({ ...editing, autoCreateTask })}
              />
              {editing.autoCreateTask && (
                <>
                  <div className="field">
                    <span>任务启动模式</span>
                    <div className="segmented">
                      {[
                        { id: "plan", label: "只读规划待审批（推荐）" },
                        { id: "review", label: "只读代码审查" },
                        { id: "draft", label: "仅保存草稿" },
                      ].map((m) => (
                        <button
                          key={m.id}
                          type="button"
                          className={editing.autoTaskMode === m.id ? "active" : ""}
                          onClick={() => setEditing({ ...editing, autoTaskMode: m.id })}
                        >
                          {m.label}
                        </button>
                      ))}
                    </div>
                  </div>
                  <label className="field">
                    <span>绑定仓库目录</span>
                    <input
                      value={editing.autoTaskWorkspacePath}
                      placeholder="可选：本地 Git 仓库绝对路径，留空使用默认工作区或独立沙箱"
                      onChange={(e) =>
                        setEditing({ ...editing, autoTaskWorkspacePath: e.target.value })
                      }
                    />
                  </label>
                </>
              )}
            </>
          )}

          <div className="card-actions" style={{ marginTop: 10 }}>
            <button
              type="button"
              className="btn primary"
              disabled={busy || !editing.name.trim() || !editing.url.trim()}
              onClick={() => void submitDraft()}
            >
              {busy ? "保存中…" : "保存 Webhook"}
            </button>
            <button type="button" className="btn subtle" disabled={busy} onClick={() => setEditing(null)}>
              取消
            </button>
          </div>
        </div>
      )}

      {/* 最近投递日志 */}
      <div className="card-section">
        <div className="session-row">
          <div>
            <h3>最近投递记录</h3>
            <p className="muted small">记录最近出站请求的 HTTP 状态码、耗时与响应摘要，支持一键失败重放。</p>
          </div>
          <button
            type="button"
            className="btn subtle"
            onClick={() => {
              setShowDeliveries((v) => !v);
              void api.webhookDeliveriesList(null, 30).then(setDeliveries);
            }}
          >
            <RefreshCw size={13} />
            {showDeliveries ? "收起" : `查看最近 ${deliveries.length} 条`}
          </button>
        </div>

        {showDeliveries && (
          <ul className="audit-list">
            {deliveries.length === 0 ? (
              <li className="muted small">暂无投递记录。</li>
            ) : (
              deliveries.map((d) => {
                const statusChip =
                  d.status === "delivered"
                    ? "ok"
                    : d.status === "retrying"
                      ? "warn"
                      : d.status === "failed"
                        ? "error"
                        : "";
                return (
                  <li key={d.id}>
                    <div className="audit-line">
                      <span className={`tone-chip ${statusChip}`}>{d.status}</span>
                      <strong>{d.endpointName || d.endpointId}</strong>
                      <code>{d.eventType}</code>
                      <span className="ellipsis grow muted small">
                        {d.objectKey ? `[${d.objectKey}] ` : ""}
                        {d.title}
                      </span>
                      {d.httpStatus && <span className="tone-chip">HTTP {d.httpStatus}</span>}
                      <button
                        type="button"
                        className="btn subtle"
                        disabled={busy}
                        title="重新发送此条请求"
                        onClick={() => void retryDelivery(d.id)}
                      >
                        <RotateCcw size={12} />
                        重试
                      </button>
                    </div>
                    <div className="muted small">
                      <Time value={d.updatedAt} /> · 尝试 {d.attempt}/{d.maxAttempts}
                      {d.durationMs !== null ? ` · ${d.durationMs} ms` : ""}
                      {d.error ? ` · ${d.error}` : ""}
                    </div>
                  </li>
                );
              })
            )}
          </ul>
        )}
      </div>

      {error && <ErrorBox message={error} />}
    </div>
  );
}
