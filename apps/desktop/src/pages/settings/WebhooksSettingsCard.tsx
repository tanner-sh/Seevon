import { useCallback, useEffect, useMemo, useState } from "react";
import { confirm as confirmDialog } from "@tauri-apps/plugin-dialog";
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
import { Badge, ErrorBox, Modal, SettingsCardSkeleton, SettingsDisclosure, SettingsRow, SettingsSectionHeader, SwitchRow, type SemanticTone } from "../../components/common";
import { Time } from "../../components/Time";
import { useSettings } from "../../state/settings";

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

const DELIVERY_STATUS_LABELS: Record<string, string> = {
  delivered: "已送达",
  retrying: "重试中",
  failed: "失败",
  pending: "待发送",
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

function isDraftChanged(current: EndpointDraft, initial: EndpointDraft): boolean {
  return JSON.stringify(current) !== JSON.stringify(initial);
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
  const { intelligenceEnabled } = useSettings();
  const [settings, setSettings] = useState<WebhookSettingsConfig | null>(null);
  const [catalog, setCatalog] = useState<WebhookEventCatalogItem[]>([]);
  const [endpoints, setEndpoints] = useState<WebhookEndpointView[]>([]);
  const [deliveries, setDeliveries] = useState<WebhookDeliveryRecord[]>([]);
  const [showDeliveries, setShowDeliveries] = useState(false);
  const [editing, setEditing] = useState<{ draft: EndpointDraft; initial: EndpointDraft } | null>(null);
  const [modalError, setModalError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [polling, setPolling] = useState(false);
  const [testingId, setTestingId] = useState<string | null>(null);
  const [testResults, setTestResults] = useState<Record<string, WebhookTestResult>>({});
  const [pollSummary, setPollSummary] = useState<string | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);

  const loadAll = useCallback(async () => {
    setLoadError(null);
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
      setLoadError(errorMessage(e));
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

  const openEditor = (draft: EndpointDraft) => {
    setModalError(null);
    setEditing({ draft, initial: draft });
  };

  const patchDraft = (patch: Partial<EndpointDraft>) => {
    setEditing((prev) => (prev ? { ...prev, draft: { ...prev.draft, ...patch } } : null));
  };

  const saveGlobalSettings = async (next: WebhookSettingsConfig) => {
    setBusy(true);
    setActionError(null);
    try {
      const res = await api.webhookSettingsSave(next);
      setSettings(res.settings);
    } catch (e) {
      setActionError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  const triggerPollNow = async () => {
    setPolling(true);
    setActionError(null);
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
      setActionError(errorMessage(e));
    } finally {
      setPolling(false);
    }
  };

  const toggleEndpointEnabled = async (ep: WebhookEndpointView, enabled: boolean) => {
    setBusy(true);
    setActionError(null);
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
      setActionError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  const runTest = async (ep: WebhookEndpointView) => {
    setTestingId(ep.id);
    setActionError(null);
    try {
      const sampleEvent = ep.events.find((e) => !e.includes("*")) ?? null;
      const res = await api.webhookEndpointTest(ep.id, sampleEvent);
      setTestResults((prev) => ({ ...prev, [ep.id]: res }));
      await loadAll();
    } catch (e) {
      setActionError(errorMessage(e));
    } finally {
      setTestingId(null);
    }
  };

  const removeEndpoint = async (ep: WebhookEndpointView) => {
    const confirmed = await confirmDialog(
      `确定永久删除 Webhook 端点「${ep.name}」吗？\n删除后将同时清理本机保存的签名密钥、自定义请求头和关联投递记录，此操作不可撤销。`,
      { title: "删除 Webhook 端点", kind: "warning", okLabel: "确认删除", cancelLabel: "取消" },
    );
    if (!confirmed) return;
    setBusy(true);
    setActionError(null);
    try {
      await api.webhookEndpointDelete(ep.id);
      if (editing?.draft.id === ep.id) setEditing(null);
      await loadAll();
    } catch (e) {
      setActionError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  const submitDraft = async () => {
    if (!editing) return;
    const draft = editing.draft;
    setBusy(true);
    setModalError(null);
    try {
      const secretHeaders = parseHeadersInput(draft.headersText);
      const input: SaveWebhookEndpointInput = {
        id: draft.id,
        name: draft.name,
        url: draft.url,
        enabled: draft.enabled,
        payloadFormat: draft.payloadFormat,
        customTemplate: draft.payloadFormat === "custom_template" ? draft.customTemplate : null,
        events: draft.events,
        filters: {
          projects: splitCsv(draft.projectsText),
          keywords: splitCsv(draft.keywordsText),
          ignoreSelfActions: draft.ignoreSelfActions,
        },
        localAction: intelligenceEnabled
          ? {
              autoCreateTodo: draft.autoCreateTodo,
              autoCreateTask: draft.autoCreateTask,
              autoTaskMode: draft.autoTaskMode,
              autoTaskWorkspacePath: draft.autoTaskWorkspacePath.trim() || null,
            }
          : {
              autoCreateTodo: draft.autoCreateTodo,
            },
        proxyMode: draft.proxyMode,
        signingSecret: draft.signingSecret.trim() || null,
        clearSigningSecret: draft.clearSigningSecret,
        secretHeaders,
        clearSecretHeaders: draft.clearSecretHeaders,
      };
      await api.webhookEndpointSave(input);
      setEditing(null);
      await loadAll();
    } catch (e) {
      setModalError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  const retryDelivery = async (d: WebhookDeliveryRecord) => {
    if (d.status === "delivered") {
      const confirmed = await confirmDialog(
        `记录「${d.endpointName || d.endpointId} · ${d.eventType}」此前已成功送达（HTTP ${d.httpStatus ?? 200}）。\n再次发送将向外部地址重复发起 POST 请求，且无法撤回。确定重新发送吗？`,
        { title: "重复发送已送达的 Webhook", kind: "warning", okLabel: "重新发送", cancelLabel: "取消" },
      );
      if (!confirmed) return;
    }
    setBusy(true);
    setActionError(null);
    try {
      await api.webhookDeliveryRetry(d.id);
      await loadAll();
    } catch (e) {
      setActionError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  const description =
    "当收到新指派的 Jira 问题、待我审核的 GitLab 合并请求或 Wiki 互动时，主动请求外部 Webhook（如本机 Agent、自动化服务或飞书/钉钉/企微机器人）。签名密钥仅保存在系统钥匙串。";

  if (!settings) {
    return (
      <div className="card">
        <SettingsSectionHeader icon={<Webhook size={16} />} title="Webhook 与自动化" description={description} />
        {loadError ? <ErrorBox message={loadError} onRetry={() => void loadAll()} /> : <SettingsCardSkeleton rows={3} />}
      </div>
    );
  }

  const editingDraft = editing?.draft ?? null;
  const editingDirty = editing ? isDraftChanged(editing.draft, editing.initial) : false;
  const activeFormatMeta =
    FORMAT_OPTIONS.find((f) => f.value === editingDraft?.payloadFormat) ?? FORMAT_OPTIONS[0];

  return (
    <div className="card">
      <SettingsSectionHeader
        icon={<Webhook size={16} />}
        title="Webhook 与自动化"
        description={description}
        actions={
          <>
            <button type="button" className="btn subtle" disabled={polling || busy} onClick={() => void triggerPollNow()}>
              <RefreshCw size={13} className={polling ? "spin" : undefined} />
              {polling ? "检查中…" : "立即检查"}
            </button>
            <button type="button" className="btn" disabled={busy} onClick={() => openEditor(emptyDraft())}>
              <Plus size={14} />
              新建 Webhook
            </button>
          </>
        }
      />

      {pollSummary && <p className="muted small">{pollSummary}</p>}

      <SwitchRow
        title="启用后台增量监控与 Webhook 推送"
        description="后台定期检查已连接服务的增量动态，命中订阅规则时自动推送（网络异常按指数退避自动重试）"
        checked={settings.enabled}
        disabled={busy}
        onChange={(enabled) => void saveGlobalSettings({ ...settings, enabled })}
      />

      <SettingsRow
        title="检查间隔"
        description="后台增量轮询间隔；修改后立即生效"
        control={
          <div className="segmented" role="group" aria-label="检查间隔">
            {POLL_INTERVAL_OPTIONS.map((opt) => (
              <button
                key={opt.seconds}
                type="button"
                disabled={busy || !settings.enabled}
                aria-pressed={settings.pollIntervalSeconds === opt.seconds}
                className={settings.pollIntervalSeconds === opt.seconds ? "active" : ""}
                onClick={() => void saveGlobalSettings({ ...settings, pollIntervalSeconds: opt.seconds })}
              >
                {opt.label}
              </button>
            ))}
          </div>
        }
      />

      {/* 端点列表 */}
      <div className="card-section">
        <h3>已配置的端点（{endpoints.length}）</h3>
        {endpoints.length === 0 ? (
          <p className="muted small">
            尚未添加 Webhook。点击右上角「新建 Webhook」，或通过终端运行 <code>seevon webhook add</code> 快速配置。
          </p>
        ) : (
          <ul className="audit-list settings-webhook-list">
            {endpoints.map((ep) => {
              const testRes = testResults[ep.id];
              return (
                <li key={ep.id}>
                  <div className="audit-line settings-webhook-line">
                    <Badge size="sm" tone={ep.enabled ? "ok" : "neutral"}>
                      {ep.enabled ? "启用中" : "已暂停"}
                    </Badge>
                    <strong className="settings-webhook-name">{ep.name}</strong>
                    <Badge size="sm" tone="info">{FORMAT_SHORT_LABELS[ep.payloadFormat]}</Badge>
                    {ep.hasSigningSecret && <Badge size="sm">已配密钥</Badge>}
                    {ep.localAction.autoCreateTodo && <Badge size="sm">自动转待办</Badge>}
                    {intelligenceEnabled && ep.localAction.autoCreateTask && (
                      <Badge size="sm" tone="info">自动建任务 ({ep.localAction.autoTaskMode ?? "plan"})</Badge>
                    )}
                    {ep.consecutiveFailures > 0 && (
                      <span title={ep.lastError ?? undefined}>
                        <Badge size="sm" tone="error">连续失败 {ep.consecutiveFailures} 次</Badge>
                      </span>
                    )}
                    <span className="grow" />
                    <div className="row-actions">
                      <button
                        type="button"
                        className="btn subtle small-btn"
                        disabled={testingId === ep.id || busy}
                        onClick={() => void runTest(ep)}
                      >
                        <Play size={12} />
                        {testingId === ep.id ? "发送中…" : "发送测试"}
                      </button>
                      <button
                        type="button"
                        className="btn subtle small-btn"
                        disabled={busy}
                        onClick={() => void toggleEndpointEnabled(ep, !ep.enabled)}
                      >
                        {ep.enabled ? "暂停" : "启用"}
                      </button>
                      <button
                        type="button"
                        className="btn subtle small-btn"
                        disabled={busy}
                        onClick={() => openEditor(draftFromEndpoint(ep))}
                      >
                        <Pencil size={12} />
                        编辑
                      </button>
                      <button
                        type="button"
                        className="btn subtle icon small-icon"
                        disabled={busy}
                        title={`删除 Webhook 端点 ${ep.name}`}
                        aria-label={`删除 Webhook 端点 ${ep.name}`}
                        onClick={() => void removeEndpoint(ep)}
                      >
                        <Trash2 size={13} />
                      </button>
                    </div>
                  </div>
                  <div className="muted small settings-break-all">
                    <code>{ep.url}</code> · 订阅 {ep.events.length} 项事件
                    {ep.filters.projects.length > 0 && ` · 项目过滤：${ep.filters.projects.join(", ")}`}
                    {ep.lastError && ` · 最近错误：${ep.lastError}`}
                  </div>
                  {testRes && (
                    <div className="muted small">
                      {testRes.ok ? (
                        <Badge size="sm" tone="ok">
                          ✓ 测试成功（HTTP {testRes.httpStatus ?? 200} · {testRes.durationMs} ms）
                        </Badge>
                      ) : (
                        <Badge size="sm" tone="error">
                          ✗ 测试失败：{testRes.error ?? "未知错误"}
                        </Badge>
                      )}
                    </div>
                  )}
                </li>
              );
            })}
          </ul>
        )}
      </div>

      {/* 最近投递日志 */}
      <div className="card-section">
        <SettingsDisclosure
          title="最近投递记录"
          description="记录最近出站请求的 HTTP 状态码、耗时与响应摘要，支持失败重放"
          badge={<Badge size="sm">{deliveries.length} 条</Badge>}
          open={showDeliveries}
          onOpenChange={(next) => {
            setShowDeliveries(next);
            if (next) void api.webhookDeliveriesList(null, 30).then(setDeliveries, (e) => setActionError(errorMessage(e)));
          }}
          actions={
            showDeliveries ? (
              <button
                type="button"
                className="btn subtle small-btn"
                onClick={() =>
                  void api.webhookDeliveriesList(null, 30).then(setDeliveries, (e) => setActionError(errorMessage(e)))
                }
              >
                <RefreshCw size={13} />
                刷新
              </button>
            ) : undefined
          }
        >
          <ul className="audit-list">
            {deliveries.length === 0 ? (
              <li className="muted small">暂无投递记录。</li>
            ) : (
              deliveries.map((d) => {
                const statusTone: SemanticTone =
                  d.status === "delivered"
                    ? "ok"
                    : d.status === "retrying"
                      ? "warn"
                      : d.status === "failed"
                        ? "error"
                        : "neutral";
                return (
                  <li key={d.id}>
                    <div className="audit-line">
                      <Badge size="sm" tone={statusTone}>
                        {DELIVERY_STATUS_LABELS[d.status] ?? d.status}
                      </Badge>
                      <strong>{d.endpointName || d.endpointId}</strong>
                      <code>{d.eventType}</code>
                      <span className="ellipsis grow muted small">
                        {d.objectKey ? `[${d.objectKey}] ` : ""}
                        {d.title}
                      </span>
                      {d.httpStatus && <Badge size="sm">HTTP {d.httpStatus}</Badge>}
                      <button
                        type="button"
                        className="btn subtle small-btn"
                        disabled={busy}
                        title={d.status === "delivered" ? "重新发送此条已送达请求（需确认）" : "重新发送此条请求"}
                        onClick={() => void retryDelivery(d)}
                      >
                        <RotateCcw size={12} />
                        {d.status === "delivered" ? "重发" : "重试"}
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
        </SettingsDisclosure>
      </div>

      {actionError && <ErrorBox message={actionError} />}

      {/* 新建 / 编辑 Webhook 弹窗 */}
      {editingDraft && (
        <Modal
          wide
          title={editingDraft.id ? `编辑 Webhook：${editingDraft.name || editingDraft.id}` : "新建出站 Webhook"}
          icon={<Webhook size={17} />}
          dirty={editingDirty}
          busy={busy}
          onClose={() => setEditing(null)}
          notice={modalError && <ErrorBox message={modalError} />}
          footer={
            <>
              <button type="button" className="btn subtle" disabled={busy} onClick={() => setEditing(null)}>
                取消
              </button>
              <button
                type="button"
                className="btn primary"
                disabled={busy || !editingDraft.name.trim() || !editingDraft.url.trim()}
                onClick={() => void submitDraft()}
              >
                {busy ? "保存中…" : "保存 Webhook"}
              </button>
            </>
          }
        >
          <label className="field">
            <span>名称</span>
            <input
              value={editingDraft.name}
              placeholder="例如：本机 OpenClaw 助手 / 研发组飞书提醒"
              onChange={(e) => patchDraft({ name: e.target.value })}
            />
          </label>
          <label className="field">
            <span>消息格式</span>
            <select
              value={editingDraft.payloadFormat}
              onChange={(e) => patchDraft({ payloadFormat: e.target.value as WebhookPayloadFormat })}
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
              value={editingDraft.url}
              placeholder={activeFormatMeta.urlPlaceholder}
              onChange={(e) => patchDraft({ url: e.target.value })}
            />
          </label>
          <div className="field settings-field-top">
            <span>签名密钥</span>
            <div className="grow">
              <input
                type="password"
                autoComplete="new-password"
                value={editingDraft.signingSecret}
                placeholder={
                  editingDraft.hasSigningSecret && !editingDraft.clearSigningSecret
                    ? "已保存在钥匙串（留空保持不变）"
                    : activeFormatMeta.secretHint
                }
                onChange={(e) =>
                  patchDraft({
                    signingSecret: e.target.value,
                    clearSigningSecret: false,
                  })
                }
              />
              {editingDraft.hasSigningSecret && (
                <div className="settings-clear-check">
                  <label className="checkbox small muted">
                    <input
                      type="checkbox"
                      checked={editingDraft.clearSigningSecret}
                      onChange={(e) =>
                        patchDraft({
                          clearSigningSecret: e.target.checked,
                          signingSecret: e.target.checked ? "" : editingDraft.signingSecret,
                        })
                      }
                    />
                    保存时清除已配置的签名密钥
                  </label>
                </div>
              )}
            </div>
          </div>

          {editingDraft.payloadFormat === "custom_template" && (
            <label className="field settings-field-top">
              <span>JSON 模板</span>
              <div className="grow">
                <textarea
                  rows={7}
                  className="settings-code-block"
                  value={editingDraft.customTemplate}
                  onChange={(e) => patchDraft({ customTemplate: e.target.value })}
                />
                <p className="muted small settings-clear-check">
                  可用变量：<code>{"{{event.type}}"}</code>、<code>{"{{object.key}}"}</code>、
                  <code>{"{{object.title}}"}</code>、<code>{"{{object.url}}"}</code>、
                  <code>{"{{object.project}}"}</code>、<code>{"{{actor.displayName}}"}</code>、
                  <code>{"{{detail.summary}}"}</code>、<code>{"{{detail.text}}"}</code>、
                  <code>{"{{seevon.cliCommand}}"}</code>（自动安全转义 JSON 特殊字符）。
                </p>
              </div>
            </label>
          )}

          <div className="field settings-field-top">
            <span>触发事件</span>
            <div className="grow settings-webhook-events">
              {groupedCatalog.map(([groupName, groupItems]) => {
                const allSelected = groupItems.every((it) => editingDraft.events.includes(it.eventType));
                return (
                  <div key={groupName}>
                    <div className="row-actions settings-webhook-group-head">
                      <strong className="settings-webhook-group-title">{groupName}</strong>
                      <button
                        type="button"
                        className="link-btn small"
                        onClick={() => {
                          const set = new Set(editingDraft.events);
                          if (allSelected) {
                            for (const it of groupItems) set.delete(it.eventType);
                          } else {
                            for (const it of groupItems) set.add(it.eventType);
                          }
                          patchDraft({ events: [...set] });
                        }}
                      >
                        {allSelected ? "取消全选" : "全选本组"}
                      </button>
                    </div>
                    <div className="settings-webhook-event-grid">
                      {groupItems.map((it) => {
                        const checked = editingDraft.events.includes(it.eventType);
                        return (
                          <label key={it.eventType} title={it.description} className="checkbox small">
                            <input
                              type="checkbox"
                              checked={checked}
                              onChange={(e) => {
                                const set = new Set(editingDraft.events);
                                if (e.target.checked) set.add(it.eventType);
                                else set.delete(it.eventType);
                                patchDraft({ events: [...set] });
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
              value={editingDraft.projectsText}
              placeholder="可选：如 AUTH, DEMO, team/core（逗号分隔，留空则匹配全部项目）"
              onChange={(e) => patchDraft({ projectsText: e.target.value })}
            />
          </label>
          <label className="field">
            <span>关键词过滤</span>
            <input
              value={editingDraft.keywordsText}
              placeholder="可选：标题或摘要包含任一词才触发（逗号分隔，留空不过滤）"
              onChange={(e) => patchDraft({ keywordsText: e.target.value })}
            />
          </label>
          <div className="field">
            <span>代理策略</span>
            <div className="segmented" role="group" aria-label="代理策略">
              {[
                { id: "auto", label: "自动（本机 127.0.0.1 直连）" },
                { id: "direct", label: "强制直连" },
                { id: "app_proxy", label: "使用应用代理" },
              ].map((m) => (
                <button
                  key={m.id}
                  type="button"
                  aria-pressed={editingDraft.proxyMode === m.id}
                  className={editingDraft.proxyMode === m.id ? "active" : ""}
                  onClick={() => patchDraft({ proxyMode: m.id })}
                >
                  {m.label}
                </button>
              ))}
            </div>
          </div>
          <div className="field settings-field-top">
            <span>自定义头</span>
            <div className="grow">
              <textarea
                rows={2}
                className="settings-code-block"
                value={editingDraft.headersText}
                placeholder={
                  editingDraft.existingHeaderNames.length > 0 && !editingDraft.clearSecretHeaders
                    ? `已保存请求头：${editingDraft.existingHeaderNames.join(", ")}（留空保持不变，每行一个 Header-Name: value）`
                    : "可选，每行一个，如 Authorization: Bearer xxx（安全保存在钥匙串）"
                }
                onChange={(e) =>
                  patchDraft({
                    headersText: e.target.value,
                    clearSecretHeaders: false,
                  })
                }
              />
              {editingDraft.existingHeaderNames.length > 0 && (
                <div className="settings-clear-check">
                  <label className="checkbox small muted">
                    <input
                      type="checkbox"
                      checked={editingDraft.clearSecretHeaders}
                      onChange={(e) =>
                        patchDraft({
                          clearSecretHeaders: e.target.checked,
                          headersText: e.target.checked ? "" : editingDraft.headersText,
                        })
                      }
                    />
                    保存时清空已保存的自定义请求头
                  </label>
                </div>
              )}
            </div>
          </div>

          <div className="settings-form-checks">
            <div className="settings-check-item">
              <label className="checkbox">
                <input
                  type="checkbox"
                  checked={editingDraft.ignoreSelfActions}
                  onChange={(e) => patchDraft({ ignoreSelfActions: e.target.checked })}
                />
                <span>忽略我自己触发的变更</span>
              </label>
              <span className="muted small">防止自己发表评论或发起合并请求时反向触发自己的 Webhook</span>
            </div>

            <div className="settings-check-item">
              <label className="checkbox">
                <input
                  type="checkbox"
                  checked={editingDraft.autoCreateTodo}
                  onChange={(e) => patchDraft({ autoCreateTodo: e.target.checked })}
                />
                <span>命中时自动加入我的待办</span>
              </label>
              <span className="muted small">按来源引用自动去重创建未完成待办，不重复建项</span>
            </div>

            {intelligenceEnabled && (
              <>
                <div className="settings-check-item">
                  <label className="checkbox">
                    <input
                      type="checkbox"
                      checked={editingDraft.autoCreateTask}
                      onChange={(e) => patchDraft({ autoCreateTask: e.target.checked })}
                    />
                    <span>命中时自动在智能工作台建立任务</span>
                  </label>
                  <span className="muted small">自动关联来源上下文，强制保留人工交付确认门禁且自动拦截自触发环路</span>
                </div>
                {editingDraft.autoCreateTask && (
                  <>
                    <div className="field">
                      <span>任务启动模式</span>
                      <div className="segmented" role="group" aria-label="任务启动模式">
                        {[
                          { id: "plan", label: "只读规划待审批（推荐）" },
                          { id: "review", label: "只读代码审查" },
                          { id: "draft", label: "仅保存草稿" },
                        ].map((m) => (
                          <button
                            key={m.id}
                            type="button"
                            aria-pressed={editingDraft.autoTaskMode === m.id}
                            className={editingDraft.autoTaskMode === m.id ? "active" : ""}
                            onClick={() => patchDraft({ autoTaskMode: m.id })}
                          >
                            {m.label}
                          </button>
                        ))}
                      </div>
                    </div>
                    <label className="field">
                      <span>绑定仓库目录</span>
                      <input
                        value={editingDraft.autoTaskWorkspacePath}
                        placeholder="可选：本地 Git 仓库绝对路径，留空使用默认工作区或独立沙箱"
                        onChange={(e) => patchDraft({ autoTaskWorkspacePath: e.target.value })}
                      />
                    </label>
                  </>
                )}
              </>
            )}
          </div>
        </Modal>
      )}
    </div>
  );
}
