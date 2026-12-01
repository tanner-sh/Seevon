import { useCallback, useEffect, useState } from "react";
import { Bot, Plus, ShieldAlert, ShieldCheck, Trash2 } from "lucide-react";
import {
  api,
  errorMessage,
  type AgentProfile,
  type PolicyDecision,
  type ProviderCompliancePolicy,
  type ProviderType,
} from "../../api";
import { toast } from "../../components/Toast";

const PROVIDER_LABELS: Record<ProviderType, string> = {
  codex_cli: "Codex CLI",
  claude_code: "Claude Code",
  acp_generic: "ACP 兼容 Agent",
  open_code: "OpenCode",
  gemini_cli: "Gemini CLI",
  antigravity: "Antigravity",
  custom: "自定义适配器",
};

const DECISION_LABELS: Record<PolicyDecision, string> = {
  allow: "允许",
  conditional: "条件允许",
  deny: "默认禁用",
};

/** Agents 与 Provider 合规管理页（PRD §7 / §8 / D-04 / D-09 / SEC-01）。 */
export function AgentsPage() {
  const [policies, setPolicies] = useState<ProviderCompliancePolicy[]>([]);
  const [profiles, setProfiles] = useState<AgentProfile[]>([]);
  const [name, setName] = useState("");
  const [providerType, setProviderType] = useState<ProviderType>("codex_cli");
  const [roleDefault, setRoleDefault] = useState("developer");
  const [model, setModel] = useState("");
  const [executablePath, setExecutablePath] = useState("");
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    try {
      const [pol, prof] = await Promise.all([api.providerPolicies(), api.agentProfiles()]);
      setPolicies(pol);
      setProfiles(prof);
      setError(null);
    } catch (e) {
      setError(errorMessage(e));
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  const addProfile = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!name.trim()) return;
    try {
      await api.agentProfileSave({
        name: name.trim(),
        providerType,
        roleDefault: roleDefault || null,
        model: model.trim() || null,
        executablePath: executablePath.trim() || null,
        enabled: true,
      });
      setName("");
      setModel("");
      setExecutablePath("");
      toast("已保存 Agent Profile");
      await load();
    } catch (err) {
      setError(errorMessage(err));
    }
  };

  return (
    <section className="page">
      <header className="page-header">
        <div>
          <h1>Agents（BYOA / BYOK）</h1>
          <p className="muted small">管理本机或授权部署的第三方 Agent Profile，执行严格的 Provider 合规门禁，绝不提取或转发私有 OAuth 凭据。</p>
        </div>
      </header>

      {error && <p className="notice error">{error}</p>}

      <div className="home-grid">
        <div className="card wide-card">
          <div className="card-title">
            <h2 style={{ display: "flex", alignItems: "center", gap: 8 }}>
              <ShieldCheck size={16} />
              内置 Provider 合规策略基线（PRD §8 / D-09）
            </h2>
          </div>
          <p className="muted small" style={{ marginBottom: 10 }}>
            未知认证方式、过期策略与未授权个人订阅（含 Antigravity 个人 OAuth）均默认阻断自动编排。M2 将在此接入无副作用本机安装探测与健康检查。
          </p>
          <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(260px, 1fr))", gap: 10 }}>
            {policies.map((p) => (
              <div key={p.provider} className="card" style={{ padding: 12 }}>
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between" }}>
                  <b>{PROVIDER_LABELS[p.provider]}</b>
                  <span className="pill small">v{p.policyVersion}</span>
                </div>
                <div className="muted small" style={{ marginTop: 4 }}>状态：{p.reviewStatus}</div>
                <ul className="muted small" style={{ marginTop: 8, paddingLeft: 16 }}>
                  {p.scopes.map((s) => (
                    <li key={s.authKind}>
                      <b>{s.authKind}</b>：{DECISION_LABELS[s.automatedOrchestration]} — {s.reason}
                    </li>
                  ))}
                </ul>
              </div>
            ))}
          </div>
        </div>

        <div className="card wide-card">
          <div className="card-title">
            <h2 style={{ display: "flex", alignItems: "center", gap: 8 }}>
              <Bot size={16} />
              已配置的 Agent Profiles {profiles.length > 0 && <span className="count">{profiles.length}</span>}
            </h2>
          </div>

          <form onSubmit={addProfile} style={{ display: "grid", gridTemplateColumns: "1.2fr 1fr 0.9fr 1fr auto", gap: 8, marginBottom: 14 }}>
            <input value={name} placeholder="Profile 名称（如 Codex 主力开发）" onChange={(e) => setName(e.target.value)} />
            <select value={providerType} onChange={(e) => setProviderType(e.target.value as ProviderType)}>
              {(Object.keys(PROVIDER_LABELS) as ProviderType[]).map((k) => (
                <option key={k} value={k}>{PROVIDER_LABELS[k]}</option>
              ))}
            </select>
            <select value={roleDefault} onChange={(e) => setRoleDefault(e.target.value)}>
              <option value="planner">Planner</option>
              <option value="developer">Developer</option>
              <option value="qa">QA</option>
              <option value="reviewer">Reviewer</option>
            </select>
            <input value={model} placeholder="模型名（可选）" onChange={(e) => setModel(e.target.value)} />
            <button className="btn primary" type="submit" disabled={!name.trim()}>
              <Plus size={14} /> 添加
            </button>
          </form>

          {profiles.length === 0 ? (
            <p className="muted small">暂未添加 Agent Profile。可先登记默认逻辑角色映射，M2 将自动探测本机 CLI 路径与认证状态。</p>
          ) : (
            <ul className="home-list">
              {profiles.map((p) => (
                <li key={p.id} style={{ display: "flex", alignItems: "center", gap: 10, padding: "8px 4px" }}>
                  <Bot size={15} className="muted" />
                  <b className="ellipsis">{p.name}</b>
                  <span className="pill small">{PROVIDER_LABELS[p.providerType]}</span>
                  {p.roleDefault && <span className="pill small">{p.roleDefault}</span>}
                  {p.model && <span className="muted small">{p.model}</span>}
                  {p.providerType === "antigravity" && (
                    <span className="due-chip overdue" style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
                      <ShieldAlert size={12} /> 个人 OAuth 默认禁用
                    </span>
                  )}
                  <span className="spacer" />
                  <button
                    className="btn subtle icon"
                    title="删除"
                    onClick={() => void api.agentProfileDelete(p.id).then(load, (e) => setError(errorMessage(e)))}
                  >
                    <Trash2 size={14} />
                  </button>
                </li>
              ))}
            </ul>
          )}
        </div>
      </div>
    </section>
  );
}
