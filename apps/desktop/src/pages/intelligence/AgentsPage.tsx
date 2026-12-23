import "./intelligence.css";
import { PageHeader } from "../../components/PageHeader";
import { useCallback, useEffect, useState } from "react";
import { confirm as confirmDialog } from "@tauri-apps/plugin-dialog";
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
  type DiscoveredProvider,
  type InteractionMode,
  type PermissionMode,
  type ProviderProbeResult,
  type ProviderType,
} from "../../api";
import { ErrorBox, Skeleton } from "../../components/common";
import { toast } from "../../components/Toast";
import {
  INTERACTION_MODE_LABELS,
  PERMISSION_MODE_LABELS,
  PROVIDER_LABELS,
  ROLE_LABELS,
} from "./taskPresentation";
import { formatEffortLabel } from "./modelOptions";
import {
  ModelCombobox,
  ReasoningEffortSelect,
  useProviderModelCatalog,
} from "./ModelOptionPicker";

const PROFILE_ROLES = ["developer", "planner", "qa", "reviewer"] as const;

/** Agents 自动探测与隔离 BYOK 密钥管理页。 */
export function AgentsPage() {
  const [discovered, setDiscovered] = useState<DiscoveredProvider[] | null>(null);
  const [profiles, setProfiles] = useState<AgentProfile[] | null>(null);
  const [scanning, setScanning] = useState(false);

  const [probingId, setProbingId] = useState<string | null>(null);
  const [probeResults, setProbeResults] = useState<Record<string, ProviderProbeResult>>({});

  const [editingId, setEditingId] = useState<string | null>(null);
  const [name, setName] = useState("");
  const [providerType, setProviderType] = useState<ProviderType>("codex_cli");
  const [roleDefault, setRoleDefault] = useState("developer");
  const [model, setModel] = useState("");
  const [reasoningEffort, setReasoningEffort] = useState("");
  const [executablePath, setExecutablePath] = useState("");
  const [defaultInteractionMode, setDefaultInteractionMode] = useState<InteractionMode>("build");
  const [defaultPermissionMode, setDefaultPermissionMode] = useState<PermissionMode>("auto_edit");
  const [apiKey, setApiKey] = useState("");
  const [clearApiKey, setClearApiKey] = useState(false);
  const [editingHasApiKey, setEditingHasApiKey] = useState(false);
  const [enabled, setEnabled] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);

  const modelCatalog = useProviderModelCatalog(
    {
      profileId: editingId,
      providerType,
      executablePath: executablePath.trim() || null,
      apiKey: apiKey.trim() || null,
    },
    true,
  );

  const load = useCallback(async () => {
    setLoadError(null);
    try {
      const [prof, disc] = await Promise.all([
        api.agentProfiles(),
        api.agentProvidersDiscover(),
      ]);
      setProfiles(prof);
      setDiscovered(disc);
    } catch (e) {
      setLoadError(errorMessage(e));
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  const rescanProviders = async () => {
    setScanning(true);
    setActionError(null);
    try {
      setDiscovered(await api.agentProvidersDiscover());
      toast("已完成本机 Agent CLI 扫描");
    } catch (e) {
      setActionError(errorMessage(e));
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
    setReasoningEffort("");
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
    setReasoningEffort(p.reasoningEffort ?? "");
    setExecutablePath(p.executablePath ?? "");
    setDefaultInteractionMode(p.defaultInteractionMode ?? "build");
    setDefaultPermissionMode(p.defaultPermissionMode ?? "auto_edit");
    setApiKey("");
    setClearApiKey(false);
    setEditingHasApiKey(Boolean(p.hasApiKey));
    setEnabled(p.enabled);
  };

  const adoptDiscovered = async (d: DiscoveredProvider) => {
    setActionError(null);
    try {
      const existing = (profiles ?? []).find((p) => p.providerType === d.providerType && p.executablePath === d.executablePath);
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
      setActionError(errorMessage(e));
    }
  };

  const saveProfile = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!name.trim()) return;
    setActionError(null);
    try {
      await api.agentProfileSave({
        id: editingId,
        name: name.trim(),
        providerType,
        roleDefault: roleDefault || null,
        model: model.trim() || null,
        reasoningEffort: reasoningEffort.trim() || null,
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
      setActionError(errorMessage(err));
    }
  };

  const toggleProfileEnabled = async (p: AgentProfile) => {
    setActionError(null);
    try {
      await api.agentProfileSave({
        id: p.id,
        name: p.name,
        providerType: p.providerType,
        roleDefault: p.roleDefault,
        model: p.model,
        reasoningEffort: p.reasoningEffort ?? null,
        executablePath: p.executablePath,
        defaultInteractionMode: p.defaultInteractionMode,
        defaultPermissionMode: p.defaultPermissionMode,
        enabled: !p.enabled,
      });
      toast(!p.enabled ? "已启用 Agent" : "已停用 Agent");
      await load();
    } catch (err) {
      setActionError(errorMessage(err));
    }
  };

  const deleteProfile = async (p: AgentProfile) => {
    const confirmed = await confirmDialog(
      `确定永久删除 Agent Profile「${p.name}」吗？${p.hasApiKey ? "\n其绑定的专属 BYOK API Key 也会一并清除。" : ""}\n此操作不可撤销。`,
      { title: "删除 Agent Profile", kind: "warning", okLabel: "确认删除", cancelLabel: "取消" },
    );
    if (!confirmed) return;
    setActionError(null);
    try {
      if (editingId === p.id) resetForm();
      await api.agentProfileDelete(p.id);
      toast(`已删除 Agent Profile「${p.name}」`);
      await load();
    } catch (e) {
      setActionError(errorMessage(e));
    }
  };

  const runProbe = async (profileId: string) => {
    setProbingId(profileId);
    setActionError(null);
    try {
      const result = await api.agentProfileProbe(profileId);
      setProbeResults((prev) => ({ ...prev, [profileId]: result }));
      toast(result.readyForExecution ? "探测通过，可执行就绪" : "探测发现异常，请查看详情");
    } catch (err) {
      setActionError(errorMessage(err));
    } finally {
      setProbingId(null);
    }
  };

  return (
    <section className="page">
      <PageHeader
        title="Agents"
        description="探测本机已安装的官方 CLI 并管理隔离 BYOK 密钥。Seevon 仅在子进程启动时注入你显式配置的专属 API Key，绝不修改 ~/.claude/* 或 ~/.codex/* 全局配置，也不提取任何私有订阅登录态。"
      />

      {loadError && <ErrorBox message={loadError} onRetry={() => void load()} />}
      {actionError && <ErrorBox message={actionError} />}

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
          自动检查 PATH 与常用安装目录中的本机 CLI 版本与协议能力矩阵。Antigravity 默认通过官方 <code>agy acp --stdio</code> 协议接入。
        </p>

        {!discovered && !loadError ? (
          <Skeleton lines={3} />
        ) : (
          <div className="policy-grid">
            {(discovered ?? []).map((d) => (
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
                {!d.installed && <div className="muted small">本机未检测到已安装的可执行文件</div>}

                <div className="composer-chips">
                  <span className="pill small">{d.capabilities.protocol}</span>
                  {d.capabilities.statefulMultiTurn && <span className="pill small">有状态会话</span>}
                  {d.capabilities.steerTurn && <span className="pill small">实时 Steer</span>}
                  {d.capabilities.resumeSession && <span className="pill small">断线恢复</span>}
                  {d.capabilities.planMode && <span className="pill small">Plan 模式</span>}
                </div>

                {d.installed && (
                  <div className="row-actions policy-card-actions">
                    <button type="button" className="btn small-btn" onClick={() => void adoptDiscovered(d)}>
                      <Plus size={13} /> 一键采纳为 Profile
                    </button>
                  </div>
                )}
              </div>
            ))}
          </div>
        )}
      </div>

      {/* 我的 Agent Profiles 与隔离 BYOK */}
      <div className="card">
        <div className="card-title">
          <h2>
            <Bot size={16} />
            我的 Agent Profiles {profiles && profiles.length > 0 && <span className="count">{profiles.length}</span>}
          </h2>
        </div>
        <p className="card-note">
          在此配置的专属 API Key 仅加密保存在 Seevon 独立凭据存储中（钥匙串 / 0600 隔离文件），并在日志与事件流中强制脱敏。
        </p>

        <form onSubmit={saveProfile} className="agent-profile-editor">
          <div className="agents-form-grid">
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
              <select
                value={providerType}
                onChange={(e) => {
                  const next = e.target.value as ProviderType;
                  setProviderType(next);
                  if (!editingId) {
                    setModel("");
                    setReasoningEffort("");
                  }
                }}
              >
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

          <div className="agents-form-grid">
            <div className="form-field">
              <span>指定模型 <small className="muted">可选，下拉选择或直接输入</small></span>
              <ModelCombobox
                value={model}
                onChange={setModel}
                catalog={modelCatalog.catalog}
                loading={modelCatalog.loading}
                error={modelCatalog.error}
                onRefresh={() => void modelCatalog.refresh()}
                emptyOptionLabel="跟随 Agent 默认（留空）"
                placeholder="例如：gpt-5-codex / deepseek-v4-pro"
                ariaLabel="指定默认模型"
              />
            </div>
            <label className="form-field">
              <span>默认思考深度 <small className="muted">可选</small></span>
              <ReasoningEffortSelect
                value={reasoningEffort}
                onChange={setReasoningEffort}
                catalog={modelCatalog.catalog}
                selectedModel={model}
                emptyOptionLabel="跟随 Agent 默认（留空）"
                ariaLabel="默认思考深度"
              />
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

          <div className="agents-form-footer">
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

        {!profiles && !loadError ? (
          <Skeleton lines={3} />
        ) : profiles && profiles.length === 0 ? (
          <p className="muted small">
            还没有登记自定义 Agent Profile。你可以点击上方“一键采纳为 Profile”，或直接在此填写并绑定官方 API Key。
          </p>
        ) : (
          <ul className="home-list">
            {(profiles ?? []).map((p) => {
              const probe = probeResults[p.id];
              const isProbing = probingId === p.id;
              return (
                <li key={p.id} className={`profile-item-block${p.enabled ? "" : " disabled"}`}>
                  <div className="profile-row">
                    <Bot size={15} className="muted" />
                    <b className="ellipsis">{p.name}</b>
                    <span className="pill small">{PROVIDER_LABELS[p.providerType]}</span>
                    {p.roleDefault && <span className="pill small">{ROLE_LABELS[p.roleDefault] ?? p.roleDefault}</span>}
                    {p.model && <span className="muted small">{p.model}</span>}
                    {p.reasoningEffort && (
                      <span className="pill small">思考：{formatEffortLabel(p.reasoningEffort)}</span>
                    )}
                    {p.hasApiKey && (
                      <span className="tone-chip ok" title="已绑定隔离 BYOK 官方 API Key">
                        <KeyRound size={11} /> 已配专属密钥
                      </span>
                    )}
                    {p.executablePath && (
                      <code className="muted small ellipsis profile-path" title={p.executablePath}>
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
                      aria-pressed={p.enabled}
                      className={`btn small-btn${p.enabled ? " on" : " subtle"}`}
                      onClick={() => void toggleProfileEnabled(p)}
                    >
                      {p.enabled ? "已启用" : "已停用"}
                    </button>
                    <button
                      type="button"
                      className="btn subtle icon"
                      title={`编辑 ${p.name}`}
                      aria-label={`编辑 ${p.name}`}
                      onClick={() => startEdit(p)}
                    >
                      <Pencil size={14} />
                    </button>
                    <button
                      type="button"
                      className="btn subtle icon"
                      title={`删除 ${p.name}`}
                      aria-label={`删除 ${p.name}`}
                      onClick={() => void deleteProfile(p)}
                    >
                      <Trash2 size={14} />
                    </button>
                  </div>

                  {probe && (
                    <div className={`probe-banner ${probe.readyForExecution ? "ok" : "error"}`}>
                      {probe.readyForExecution ? <ShieldCheck size={14} /> : <ShieldAlert size={14} />}
                      <span className="small grow">
                        <strong>{probe.readyForExecution ? "可执行就绪" : "暂不可执行"}</strong>
                        {" · "}
                        协议 <code>{probe.capabilities.protocol}</code>
                        {probe.version ? ` · ${probe.version}` : ""}
                        {" · "}
                        {probe.message}
                      </span>
                    </div>
                  )}
                </li>
              );
            })}
          </ul>
        )}
      </div>
    </section>
  );
}
