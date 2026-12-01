import { useCallback, useEffect, useState } from "react";
import { Bot, Plus, ShieldAlert, ShieldCheck, Trash2 } from "lucide-react";
import {
  api,
  errorMessage,
  type AgentProfile,
  type AuthKind,
  type PolicyDecision,
  type ProviderCompliancePolicy,
  type ProviderType,
} from "../../api";
import { toast } from "../../components/Toast";
import { ErrorBox } from "../../components/common";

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
  verified_official_api_conditional: "已核验 · 官方接口条件允许",
  pending_provider_verification: "待核验底层 Provider 条款",
  pending_vendor_verification: "待厂商条款核验",
};

const ROLE_LABELS: Record<string, string> = {
  planner: "规划",
  developer: "开发",
  qa: "测试",
  reviewer: "评审",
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
          <h1>Agents</h1>
          <p className="muted small">登记本机或经授权部署的第三方 Agent。Seevon 只通过官方接口调用，不读取、不转发任何私有登录凭据。</p>
        </div>
      </header>

      {error && <ErrorBox message={error} />}

      <div className="card">
        <div className="card-title">
          <h2>
            <ShieldCheck size={16} />
            Provider 合规策略
          </h2>
        </div>
        <p className="card-note">认证方式未知、策略已过期或个人订阅未获明确授权时，一律不参与自动编排。本机安装探测与健康检查将在后续版本提供。</p>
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
                      <span className={`tone-chip ${DECISION_TONES[s.automatedOrchestration]}`}>{DECISION_LABELS[s.automatedOrchestration]}</span>
                    </span>
                    <span className="muted small">{s.reason}</span>
                  </li>
                ))}
              </ul>
            </div>
          ))}
        </div>
      </div>

      <div className="card">
        <div className="card-title">
          <h2>
            <Bot size={16} />
            我的 Agent {profiles.length > 0 && <span className="count">{profiles.length}</span>}
          </h2>
        </div>

        <form onSubmit={addProfile} className="profile-form">
          <input value={name} aria-label="名称" placeholder="名称，例如：Codex 主力开发" onChange={(e) => setName(e.target.value)} />
          <select value={providerType} aria-label="Provider" onChange={(e) => setProviderType(e.target.value as ProviderType)}>
            {(Object.keys(PROVIDER_LABELS) as ProviderType[]).map((k) => (
              <option key={k} value={k}>{PROVIDER_LABELS[k]}</option>
            ))}
          </select>
          <select value={roleDefault} aria-label="默认角色" onChange={(e) => setRoleDefault(e.target.value)}>
            {Object.entries(ROLE_LABELS).map(([value, label]) => (
              <option key={value} value={value}>{label}</option>
            ))}
          </select>
          <input value={model} aria-label="模型" placeholder="模型（可选）" onChange={(e) => setModel(e.target.value)} />
          <button className="btn primary" type="submit" disabled={!name.trim()}>
            <Plus size={14} /> 添加
          </button>
        </form>

        {profiles.length === 0 ? (
          <p className="muted small">还没有登记 Agent。可以先为常用的 Provider 指定默认角色，后续版本会自动识别本机安装路径与认证状态。</p>
        ) : (
          <ul className="home-list">
            {profiles.map((p) => (
              <li key={p.id} className="profile-row">
                <Bot size={15} className="muted" />
                <b className="ellipsis">{p.name}</b>
                <span className="pill small">{PROVIDER_LABELS[p.providerType]}</span>
                {p.roleDefault && <span className="pill small">{ROLE_LABELS[p.roleDefault] ?? p.roleDefault}</span>}
                {p.model && <span className="muted small">{p.model}</span>}
                {p.providerType === "antigravity" && (
                  <span className="tone-chip error">
                    <ShieldAlert size={12} /> 个人订阅不参与自动编排
                  </span>
                )}
                <span className="spacer" />
                <button
                  className="btn subtle icon"
                  title="删除"
                  aria-label="删除"
                  onClick={() => void api.agentProfileDelete(p.id).then(load, (e) => setError(errorMessage(e)))}
                >
                  <Trash2 size={14} />
                </button>
              </li>
            ))}
          </ul>
        )}
      </div>
    </section>
  );
}
