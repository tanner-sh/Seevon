use serde::{Deserialize, Serialize};

/// 第三方 Agent Provider 类型（PRD §7.2 / §8）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderType {
    CodexCli,
    ClaudeCode,
    AcpGeneric,
    OpenCode,
    GeminiCli,
    Antigravity,
    Custom,
}

impl ProviderType {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::CodexCli => "Codex CLI",
            Self::ClaudeCode => "Claude Code",
            Self::AcpGeneric => "ACP 兼容 Agent",
            Self::OpenCode => "OpenCode",
            Self::GeminiCli => "Gemini CLI",
            Self::Antigravity => "Antigravity",
            Self::Custom => "自定义适配器",
        }
    }
}

/// Provider 认证方式分类（PRD §8.1）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthKind {
    OfficialApiKey,
    EnterpriseCredentials,
    ConsumerOauth,
    Unknown,
}

/// 合规审查决策。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyDecision {
    Allow,
    Conditional,
    Deny,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComplianceScope {
    pub auth_kind: AuthKind,
    pub automated_orchestration: PolicyDecision,
    pub reason: String,
}

/// 每个 Provider 的独立版本化合规策略记录（PRD §8.2 / SEC-01）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderCompliancePolicy {
    pub provider: ProviderType,
    pub policy_version: u32,
    pub terms_url: String,
    pub review_status: String,
    pub expires_at: Option<i64>,
    pub scopes: Vec<ComplianceScope>,
    pub allow_token_extraction: bool,
    pub allow_account_rotation: bool,
    pub allow_shared_credentials: bool,
    pub fail_on_unknown_auth: bool,
}

impl ProviderCompliancePolicy {
    /// 评估指定认证方式在当前时间点是否允许自动编排（默认拒绝原则）。
    pub fn evaluate(&self, auth: AuthKind, now_ms: i64) -> (PolicyDecision, String) {
        if let Some(exp) = self.expires_at
            && now_ms > exp
        {
            return (PolicyDecision::Deny, "合规策略已过期，需重新复核厂商条款后才能自动调度".into());
        }
        if auth == AuthKind::Unknown && self.fail_on_unknown_auth {
            return (PolicyDecision::Deny, "认证方式未知，按安全底线阻断自动编排".into());
        }
        if let Some(scope) = self.scopes.iter().find(|s| s.auth_kind == auth) {
            return (scope.automated_orchestration, scope.reason.clone());
        }
        (PolicyDecision::Deny, "未命中允许策略，默认拒绝自动调度".into())
    }
}

/// 内置保守合规基线策略（PRD D-09 / §8.1 / §8.2）。
pub fn default_provider_policies() -> Vec<ProviderCompliancePolicy> {
    vec![
        ProviderCompliancePolicy {
            provider: ProviderType::CodexCli,
            policy_version: 1,
            terms_url: "https://developers.openai.com/codex/".into(),
            review_status: "verified_official_api_conditional".into(),
            expires_at: None,
            scopes: vec![
                ComplianceScope {
                    auth_kind: AuthKind::OfficialApiKey,
                    automated_orchestration: PolicyDecision::Conditional,
                    reason: "通过官方 App Server / CLI 配合合规 API Key 条件允许".into(),
                },
                ComplianceScope {
                    auth_kind: AuthKind::EnterpriseCredentials,
                    automated_orchestration: PolicyDecision::Conditional,
                    reason: "需确认企业组织数据流向与模型授权".into(),
                },
                ComplianceScope {
                    auth_kind: AuthKind::ConsumerOauth,
                    automated_orchestration: PolicyDecision::Deny,
                    reason: "个人订阅账号默认不开放后台自动编排，需逐场景核查条款".into(),
                },
            ],
            allow_token_extraction: false,
            allow_account_rotation: false,
            allow_shared_credentials: false,
            fail_on_unknown_auth: true,
        },
        ProviderCompliancePolicy {
            provider: ProviderType::ClaudeCode,
            policy_version: 1,
            terms_url: "https://code.claude.com/docs/".into(),
            review_status: "verified_official_api_conditional".into(),
            expires_at: None,
            scopes: vec![
                ComplianceScope {
                    auth_kind: AuthKind::OfficialApiKey,
                    automated_orchestration: PolicyDecision::Conditional,
                    reason: "通过官方 Headless / Agent SDK 配合合规 API Key 条件允许".into(),
                },
                ComplianceScope {
                    auth_kind: AuthKind::EnterpriseCredentials,
                    automated_orchestration: PolicyDecision::Conditional,
                    reason: "需确认企业授权及数据分类约束".into(),
                },
                ComplianceScope {
                    auth_kind: AuthKind::ConsumerOauth,
                    automated_orchestration: PolicyDecision::Deny,
                    reason: "个人订阅账号默认不开放后台自动编排".into(),
                },
            ],
            allow_token_extraction: false,
            allow_account_rotation: false,
            allow_shared_credentials: false,
            fail_on_unknown_auth: true,
        },
        ProviderCompliancePolicy {
            provider: ProviderType::AcpGeneric,
            policy_version: 1,
            terms_url: "https://agentclientprotocol.com/".into(),
            review_status: "pending_provider_verification".into(),
            expires_at: None,
            scopes: vec![
                ComplianceScope {
                    auth_kind: AuthKind::OfficialApiKey,
                    automated_orchestration: PolicyDecision::Conditional,
                    reason: "标准 ACP JSON-RPC 适配，需按具体底层 Provider 核验条款".into(),
                },
                ComplianceScope {
                    auth_kind: AuthKind::ConsumerOauth,
                    automated_orchestration: PolicyDecision::Deny,
                    reason: "未经明确授权的个人订阅 ACP 编排默认禁用".into(),
                },
            ],
            allow_token_extraction: false,
            allow_account_rotation: false,
            allow_shared_credentials: false,
            fail_on_unknown_auth: true,
        },
        ProviderCompliancePolicy {
            provider: ProviderType::Antigravity,
            policy_version: 1,
            terms_url: "https://antigravity.google/terms".into(),
            review_status: "pending_vendor_verification".into(),
            expires_at: None,
            scopes: vec![
                ComplianceScope {
                    auth_kind: AuthKind::ConsumerOauth,
                    automated_orchestration: PolicyDecision::Deny,
                    reason: "Antigravity 个人订阅自动编排默认禁用（含未获明确授权的 ACP 场景）".into(),
                },
                ComplianceScope {
                    auth_kind: AuthKind::OfficialApiKey,
                    automated_orchestration: PolicyDecision::Conditional,
                    reason: "仅在确认官方接口、条款与商业授权后条件开放".into(),
                },
                ComplianceScope {
                    auth_kind: AuthKind::EnterpriseCredentials,
                    automated_orchestration: PolicyDecision::Conditional,
                    reason: "仅限经企业授权的官方凭据场景".into(),
                },
            ],
            allow_token_extraction: false,
            allow_account_rotation: false,
            allow_shared_credentials: false,
            fail_on_unknown_auth: true,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_conservative_compliance_baseline() {
        let policies = default_provider_policies();
        let ag = policies.iter().find(|p| p.provider == ProviderType::Antigravity).unwrap();
        assert_eq!(ag.evaluate(AuthKind::ConsumerOauth, 1_000).0, PolicyDecision::Deny);
        assert_eq!(ag.evaluate(AuthKind::Unknown, 1_000).0, PolicyDecision::Deny);
        assert_eq!(ag.evaluate(AuthKind::OfficialApiKey, 1_000).0, PolicyDecision::Conditional);
        assert!(!ag.allow_token_extraction);
        assert!(!ag.allow_account_rotation);
        assert!(!ag.allow_shared_credentials);
    }

    #[test]
    fn blocks_expired_policy() {
        let mut policy = default_provider_policies().into_iter().next().unwrap();
        policy.expires_at = Some(500);
        assert_eq!(policy.evaluate(AuthKind::OfficialApiKey, 1_000).0, PolicyDecision::Deny);
    }
}
