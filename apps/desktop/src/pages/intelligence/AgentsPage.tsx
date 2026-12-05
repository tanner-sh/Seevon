import { useCallback, useEffect, useState } from "react";
import {
  Activity,
  Bot,
  Check,
  KeyRound,
  Loader2,
  Pencil,
  Plus,
  Radar,
  RefreshCw,
  ShieldAlert,
  ShieldCheck,
  Trash2,
  X,
} from "lucide-react";
import {
  api,
  errorMessage,
  type AgentProfile,
  type AuthKind,
  type DiscoveredProvider,
  type InteractionMode,
  type PermissionMode,
  type PolicyDecision,
  type ProviderCompliancePolicy,
  type ProviderProbeResult,
  type ProviderType,
} from "../../api";
import { ErrorBox } from "../../components/common";
import { toast } from "../../components/Toast";
import {
  INTERACTION_MODE_LABELS,
  PERMISSION_MODE_LABELS,
  PROVIDER_LABELS,
  ROLE_LABELS,
} from "./taskPresentation";

const DECISION_LABELS: Record<PolicyDecision, string> = {
  allow: "允许",
  conditional: "条件允许",
  deny: "默认禁用",
};

const DECISION_TONES: Record<PolicyDecision, string> = {
  allow: "ok",
  conditional: "warn",
  deny: "error",
};

const AUTH_KIND_LABELS: Record<AuthKind, string> = {
  official_api_key: "官方 API Key",
  enterprise_credentials: "企业授权凭据",
  consumer_oauth: "个人订阅登录",
  unknown: "未知认证方式",
};

const REVIEW_STATUS_LABELS: Record<string, string> = {
  verified_for_official_acp: "已核验 · 官方 ACP 协议允许",
  verified_official_api_conditional: "已核验 · 官方接口条件允许",
  pending_provider_verification: "待核验底层 Provider 条款",
  pending_vendor_verification: "待厂商条款核验",
};

const PROFILE_ROLES = ["developer", "planner", "qa", "reviewer"] as const;

/** Agents 自动探测、隔离 BYOK 密钥与 Provider 四道合规门禁管理页（PRD §7 / §8 / D-04 / D-09 / SEC-01）。 */
export function AgentsPage() {
  const [policies, setPolicies] = useState<ProviderCompliancePolicy[]>([]);
  const [discovered, setDiscovered] = useState<DiscoveredProvider[]>([]);
  const [profiles, setProfiles] = useState<AgentProfile[]>([]);
  const [scanning, setScanning] = useState(false);

  const [probingId, setProbingId] = useState<string | null>(null);
  const [probeResults, setProbeResults] = useState<Record<string, ProviderProbeResult>>({});

  const [editingId, setEditingId] = useState<string | null>(null);
  const [name, setName] = useState("");
  const [providerType, setProviderType] = useState<ProviderType>("codex_cli");
  const [roleDefault, setRoleDefault] = useState("developer");
  const [model, setModel] = useState("");
  const [executablePath, setExecutablePath] = useState("");
  const [defaultInteractionMode, setDefaultInteractionMode] = useState<InteractionMode>("build");
  const [defaultPermissionMode, setDefaultPermissionMode] = useState<PermissionMode>("auto_edit");
  const [apiKey, setApiKey] = useState("");
  const [clearApiKey, setClearApiKey] = useState(false);
  const [editingHasApiKey, setEditingHasApiKey] = useState(false);
  const [enabled, setEnabled] = useState(true);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    try {
      const [pol, prof, disc] = await Promise.all([
        api.providerPolicies(),
        api.agentProfiles(),
        api.agentProvidersDiscover(),
      ]);
      setPolicies(pol);
      setProfiles(prof);
      setDiscovered(disc);
      setError(null);
    } catch (e) {
      setError(errorMessage(e));
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  const rescanProviders = async () => {
    setScanning(true);
    try {
      setDiscovered(await api.agentProvidersDiscover());
      setError(null);
      toast("已完成本机 Agent CLI 扫描");
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setScanning(false);
    }
  };

  const resetForm = () => {
    setEditingId(null);
    setName("");
    setProviderType("codex_cli");
    setRoleDefault("developer");
    setModel("");
    setExecutablePath("");
    setDefaultInteractionMode("build");
    setDefaultPermissionMode("auto_edit");
    setApiKey("");
    setClearApiKey(false);
    setEditingHasApiKey(false);
    setEnabled(true);
  };

  const startEdit = (p: AgentProfile) => {
    setEditingId(p.id);
    setName(p.name);
    setProviderType(p.providerType);
    setRoleDefault(p.roleDefault ?? "developer");
    setModel(p.model ?? "");
    setExecutablePath(p.executablePath ?? "");
    setDefaultInteractionMode(p.defaultInteractionMode ?? "build");
    setDefaultPermissionMode(p.defaultPermissionMode ?? "auto_edit");
    setApiKey("");
    setClearApiKey(false);
    setEditingHasApiKey(Boolean(p.hasApiKey));
    setEnabled(p.enabled);
  };

  const adoptDiscovered = async (d: DiscoveredProvider) => {
    try {
      const existing = profiles.find((p) => p.providerType === d.providerType && p.executablePath === d.executablePath);
      if (existing) {
        startEdit(existing);
        toast(`已定位现有配置「${existing.name}」`);
        return;
      }
      await api.agentProfileSave({
        name: `${d.displayName}（本机）`,
        providerType: d.providerType,
        roleDefault: "developer",
        executablePath: d.executablePath,
        defaultInteractionMode: "build",
        defaultPermissionMode: "auto_edit",
        enabled: true,
      });
      toast(`已将 ${d.displayName} 登记为可用 Agent Profile`);
      await load();
    } catch (e) {
      setError(errorMessage(e));
    }
  };

  const saveProfile = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!name.trim()) return;
    try {
      await api.agentProfileSave({
        id: editingId,
        name: name.trim(),
        providerType,
        roleDefault: roleDefault || null,
        model: model.trim() || null,
        executablePath: executablePath.trim() || null,
        defaultInteractionMode,
        defaultPermissionMode,
        apiKey: apiKey.trim() || null,
        clearApiKey,
        enabled,
      });
      toast(editingId ? "已更新 Agent Profile" : "已添加 Agent Profile");
      resetForm();
      await load();
    } catch (err) {
      setError(errorMessage(err));
    }
  };

  const toggleProfileEnabled = async (p: AgentProfile) => {
    try {
      await api.agentProfileSave({
        id: p.id,
        name: p.name,
        providerType: p.providerType,
        roleDefault: p.roleDefault,
        model: p.model,
        executablePath: p.executablePath,
        defaultInteractionMode: p.defaultInteractionMode,
        defaultPermissionMode: p.defaultPermissionMode,
        enabled: !p.enabled,
      });
      toast(!p.enabled ? "已启用 Agent" : "已停用 Agent");
      await load();
    } catch (err) {
      setError(errorMessage(err));
    }
  };

  const runProbe = async (profileId: string) => {
    setProbingId(profileId);
    try {
      const result = await api.agentProfileProbe(profileId);
      setProbeResults((prev) => ({ ...prev, [profileId]: result }));
      toast(result.healthy ? "连接与合规探测通过" : "探测发现异常，请查看详情");
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setProbingId(null);
    }
  };

  return (
    <section className="page">
      <header className="page-header">
        <div>
          <h1>Agents</h1>
          <p className="muted small">
            探测本机已安装的官方 CLI 并管理隔离 BYOK 密钥。Seevon 仅在子进程启动时注入你显式配置的专属 API Key，绝不修改 ~/.claude/* 或 ~/.codex/* 全局配置，也不提取任何私有订阅登录态。
          </p>
        </div>
      </header>

      {error && <ErrorBox message={error} />}

      {/* 本机 Agent CLI 自动探测 */}
      <div className="card">
        <div className="card-title">
          <h2>
            <Radar size={16} />
            本机 Agent CLI 自动探测
          </h2>
          <button type="button" className="btn subtle small-btn" disabled={scanning} onClick={() => void rescanProviders()}>
            <RefreshCw size={13} className={scanning ? "spin" : ""} />
            {scanning ? "扫描中…" : "重新扫描本机"}
          </button>
        </div>
        <p className="card-note">
          自动检查 PATH 与常用安装目录中的官方 CLI 版本、会话能力矩阵与当前认证合规结论。Antigravity 默认通过官方 <code>agy acp --stdio</code> 协议接入。
        </p>

        <div className="policy-grid">
          {discovered.map((d) => (
            <div key={d.providerType} className="policy-card">
              <div className="policy-card-head">
                <b>{d.displayName}</b>
                <span className={`tone-chip ${d.installed ? "ok" : ""}`}>
                  {d.installed ? "已安装" : "未检测到"}
                </span>
              </div>
              {d.version && <div className="muted small">版本：{d.version}</div>}
              {d.executablePath && (
                <code className="path-code" title={d.executablePath}>{d.executablePath}</code>
              )}
              <div className="policy-scope-head" style={{ marginTop: 4 }}>
                <span className="small">{AUTH_KIND_LABELS[d.authKind] ?? d.authKind}</span>
                <span className={`tone-chip ${DECISION_TONES[d.automatedAllowed]}`}>
                  {DECISION_LABELS[d.automatedAllowed]}
                </span>
              </div>
              <div className="muted small">{d.authDetail || d.complianceReason}</div>

              <div className="composer-chips" style={{ marginTop: 4 }}>
                <span className="pill small">{d.capabilities.protocol}</span>
                {d.capabilities.statefulSession && <span className="pill small">有状态会话</span>}
                {d.capabilities.liveSteer && <span className="pill small">实时 Steer</span>}
                {d.capabilities.resumeSession && <span className="pill small">断线恢复</span>}
                {d.capabilities.planModeSwitch && <span className="pill small">Plan 模式</span>}
              </div>

              {d.installed && (
                <div className="row-actions" style={{ marginTop: "auto", paddingTop: 6 }}>
                  <button type="button" className="btn small-btn" onClick={() => void adoptDiscovered(d)}>
                    <Plus size={13} /> 一键采纳为 Profile
                  </button>
                </div>
              )}
            </div>
          ))}
        </div>
      </div>

      {/* 我的 Agent Profiles 与隔离 BYOK */}
      <div className="card">
        <div className="card-title">
          <h2>
            <Bot size={16} />
            我的 Agent Profiles {profiles.length > 0 && <span className="count">{profiles.length}</span>}
          </h2>
        </div>
        <p className="card-note">
          在此配置的专属 API Key 仅加密保存在 Seevon 独立凭据存储中（钥匙串 / 0600 隔离文件），并在日志与事件流中强制脱敏（SEC-05）。
        </p>

        <form onSubmit={saveProfile} className="agent-profile-editor">
          <div className="delegate-field-grid">
            <label className="form-field">
              <span>Profile 名称 *</span>
              <input
                value={name}
                placeholder="例如：Codex 主力开发 / Claude 架构评审"
                onChange={(e) => setName(e.target.value)}
              />
            </label>
            <label className="form-field">
              <span>Provider 类型</span>
              <select value={providerType} onChange={(e) => setProviderType(e.target.value as ProviderType)}>
                {(Object.keys(PROVIDER_LABELS) as ProviderType[]).map((k) => (
                  <option key={k} value={k}>{PROVIDER_LABELS[k]}</option>
                ))}
              </select>
            </label>
            <label className="form-field">
              <span>默认分工角色</span>
              <select value={roleDefault} onChange={(e) => setRoleDefault(e.target.value)}>
                {PROFILE_ROLES.map((r) => (
                  <option key={r} value={r}>{ROLE_LABELS[r] ?? r}</option>
                ))}
              </select>
            </label>
          </div>

          <div className="delegate-field-grid">
            <label className="form-field">
              <span>指定模型 <small className="muted">可选</small></span>
              <input value={model} placeholder="例如：gpt-5-codex / claude-sonnet-4-5" onChange={(e) => setModel(e.target.value)} />
            </label>
            <label className="form-field">
              <span>可执行文件路径 <small className="muted">留空自动按 PATH 查找</small></span>
              <input value={executablePath} placeholder="/usr/local/bin/codex" onChange={(e) => setExecutablePath(e.target.value)} />
            </label>
            <label className="form-field">
              <span>隔离 BYOK API Key <small className="muted">可选，官方 API 计费</small></span>
              <input
                type="password"
                autoComplete="new-password"
                value={apiKey}
                placeholder={editingHasApiKey ? "已保存专属密钥（留空不修改）" : "输入官方 API Key（仅注入此 Profile 子进程）"}
                onChange={(e) => {
                  setApiKey(e.target.value);
                  if (e.target.value) setClearApiKey(false);
                }}
              />
            </label>
          </div>

          <div className="row-actions" style={{ flexWrap: "wrap" }}>
            <label className="composer-profile-select">
              <span className="muted small">默认模式：</span>
              <select
                value={defaultInteractionMode}
                onChange={(e) => setDefaultInteractionMode(e.target.value as InteractionMode)}
              >
                {(Object.keys(INTERACTION_MODE_LABELS) as InteractionMode[]).map((m) => (
                  <option key={m} value={m}>{INTERACTION_MODE_LABELS[m]}</option>
                ))}
              </select>
            </label>

            <label className="composer-profile-select">
              <span className="muted small">默认权限：</span>
              <select
                value={defaultPermissionMode}
                onChange={(e) => setDefaultPermissionMode(e.target.value as PermissionMode)}
              >
                {(Object.keys(PERMISSION_MODE_LABELS) as PermissionMode[]).map((m) => (
                  <option key={m} value={m}>{PERMISSION_MODE_LABELS[m]}</option>
                ))}
              </select>
            </label>

            {editingId && editingHasApiKey && (
              <label className="checkbox small">
                <input
                  type="checkbox"
                  checked={clearApiKey}
                  onChange={(e) => setClearApiKey(e.target.checked)}
                />
                清除已保存的 API Key
              </label>
            )}

            <span className="spacer" />

            {editingId && (
              <button type="button" className="btn subtle small-btn" onClick={resetForm}>
                <X size={13} /> 取消编辑
              </button>
            )}
            <button className="btn primary small-btn" type="submit" disabled={!name.trim()}>
              {editingId ? <Check size={14} /> : <Plus size={14} />}
              {editingId ? "保存修改" : "添加 Profile"}
            </button>
          </div>
        </form>

        {profiles.length === 0 ? (
          <p className="muted small">
            还没有登记自定义 Agent Profile。你可以点击上方“一键采纳为 Profile”，或直接在此填写并绑定官方 API Key。
          </p>
        ) : (
          <ul className="home-list">
            {profiles.map((p) => {
              const probe = probeResults[p.id];
              const isProbing = probingId === p.id;
              return (
                <li key={p.id} className="profile-item-block" style={{ opacity: p.enabled ? 1 : 0.68 }}>
                  <div className="profile-row">
                    <Bot size={15} className="muted" />
                    <b className="ellipsis">{p.name}</b>
                    <span className="pill small">{PROVIDER_LABELS[p.providerType]}</span>
                    {p.roleDefault && <span className="pill small">{ROLE_LABELS[p.roleDefault] ?? p.roleDefault}</span>}
                    {p.model && <span className="muted small">{p.model}</span>}
                    {p.hasApiKey && (
                      <span className="tone-chip ok" title="已绑定隔离 BYOK 官方 API Key">
                        <KeyRound size={11} /> 已配专属密钥
                      </span>
                    )}
                    {p.executablePath && (
                      <code className="muted small ellipsis" title={p.executablePath} style={{ maxWidth: 200 }}>
                        {p.executablePath}
                      </code>
                    )}
                    <span className="spacer" />
                    <button
                      type="button"
                      className="btn small-btn"
                      disabled={isProbing}
                      onClick={() => void runProbe(p.id)}
                    >
                      {isProbing ? <Loader2 size={12} className="spin" /> : <Activity size={12} />}
                      健康检查
                    </button>
                    <button
                      type="button"
                      className={`btn small-btn${p.enabled ? "" : " subtle"}`}
                      onClick={() => void toggleProfileEnabled(p)}
                    >
                      {p.enabled ? "已启用" : "已停用"}
                    </button>
                    <button
                      type="button"
                      className="btn subtle icon"
                      title="编辑"
                      aria-label="编辑"
                      onClick={() => startEdit(p)}
                    >
                      <Pencil size={14} />
                    </button>
                    <button
                      type="button"
                      className="btn subtle icon"
                      title="删除"
                      aria-label="删除"
                      onClick={() => {
                        if (editingId === p.id) resetForm();
                        void api.agentProfileDelete(p.id).then(load, (e) => setError(errorMessage(e)));
                      }}
                    >
                      <Trash2 size={14} />
                    </button>
                  </div>

                  {probe && (
                    <div className={`probe-banner ${probe.healthy ? "ok" : "error"}`}>
                      {probe.healthy ? <ShieldCheck size={14} /> : <ShieldAlert size={14} />}
                      <span className="small grow">
                        <strong>{probe.healthy ? "探测通过" : "探测未通过"}</strong>
                        {" · "}
                        协议 <code>{probe.capabilities.protocol}</code>
                        {probe.version ? ` · ${probe.version}` : ""}
                        {" · "}
                        {probe.latencyMs}ms
                        {" · "}
                        {probe.compliance.reason}
                        {probe.error ? `（${probe.error}）` : ""}
                      </span>
                    </div>
                  )}
                </li>
              );
            })}
          </ul>
        )}
      </div>

      {/* 四道 Provider 合规策略矩阵 */}
      <div className="card">
        <div className="card-title">
          <h2>
            <ShieldCheck size={16} />
            Provider 四道合规门禁策略
          </h2>
        </div>
        <p className="card-note">
          在绑定 Profile、启动会话、恢复/切换会话及多节点并发调度四个阶段执行强制合规校验：认证方式未知、策略过期或个人订阅未获官方自动化授权时一律拦截（SEC-01）。
        </p>
        <div className="policy-grid">
          {policies.map((p) => (
            <div key={p.provider} className="policy-card">
              <div className="policy-card-head">
                <b>{PROVIDER_LABELS[p.provider]}</b>
                <span className="pill small">策略 v{p.policyVersion}</span>
              </div>
              <div className="muted small">{REVIEW_STATUS_LABELS[p.reviewStatus] ?? p.reviewStatus}</div>
              <ul className="policy-scopes">
                {p.scopes.map((s) => (
                  <li key={s.authKind}>
                    <span className="policy-scope-head">
                      <span className="ellipsis">{AUTH_KIND_LABELS[s.authKind] ?? s.authKind}</span>
                      <span className={`tone-chip ${DECISION_TONES[s.automatedOrchestration]}`}>
                        {DECISION_LABELS[s.automatedOrchestration]}
                      </span>
                    </span>
                    <span className="muted small">{s.reason}</span>
                  </li>
                ))}
              </ul>
            </div>
          ))}
        </div>
      </div>
    </section>
  );
}
