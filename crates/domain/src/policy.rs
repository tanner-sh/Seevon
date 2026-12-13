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
    DeepseekHarness,
    Custom,
}

impl ProviderType {
    pub const ALL: [ProviderType; 8] = [
        Self::CodexCli,
        Self::ClaudeCode,
        Self::AcpGeneric,
        Self::OpenCode,
        Self::GeminiCli,
        Self::Antigravity,
        Self::DeepseekHarness,
        Self::Custom,
    ];

    pub fn display_name(self) -> &'static str {
        match self {
            Self::CodexCli => "Codex CLI",
            Self::ClaudeCode => "Claude Code",
            Self::AcpGeneric => "ACP 兼容 Agent",
            Self::OpenCode => "OpenCode",
            Self::GeminiCli => "Gemini CLI",
            Self::Antigravity => "Antigravity",
            Self::DeepseekHarness => "DeepSeek Harness (dsh)",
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

/// 四点合规策略检查点（PRD §8.2 / SEC-01：启动会话、恢复会话、线程中途切换 Provider、调度新 DAG 节点）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComplianceCheckpoint {
    SessionOpen,
    SessionResume,
    ProviderSwitch,
    NodeSchedule,
}

impl ComplianceCheckpoint {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SessionOpen => "session_open",
            Self::SessionResume => "session_resume",
            Self::ProviderSwitch => "provider_switch",
            Self::NodeSchedule => "node_schedule",
        }
    }
}

/// 单次四点合规门禁评估报告（用于审计落盘与界面阻断说明，不含任何密钥明文）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComplianceCheckReport {
    pub checkpoint: ComplianceCheckpoint,
    pub provider: ProviderType,
    pub auth_kind: AuthKind,
    pub decision: PolicyDecision,
    pub policy_version: u32,
    pub allowed: bool,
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
    #[serde(default)]
    pub reviewed_on: String,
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
            return (
                PolicyDecision::Deny,
                "合规策略已过期，需重新复核厂商条款后才能自动调度".into(),
            );
        }
        if auth == AuthKind::Unknown && self.fail_on_unknown_auth {
            return (
                PolicyDecision::Deny,
                "认证方式未知，按安全底线阻断自动编排".into(),
            );
        }
        if let Some(scope) = self.scopes.iter().find(|s| s.auth_kind == auth) {
            return (scope.automated_orchestration, scope.reason.clone());
        }
        (
            PolicyDecision::Deny,
            "未命中允许策略，默认拒绝自动调度".into(),
        )
    }

    /// 在指定检查点执行合规评估；本地个人版用户显式发起的任务对 `Allow` 与 `Conditional` 放行，对 `Deny` 硬性阻断（PRD §8.1 / SEC-01）。
    pub fn evaluate_checkpoint(
        &self,
        checkpoint: ComplianceCheckpoint,
        auth: AuthKind,
        user_confirmed_conditional: bool,
        now_ms: i64,
    ) -> ComplianceCheckReport {
        let (decision, reason) = self.evaluate(auth, now_ms);
        let allowed = match decision {
            PolicyDecision::Allow => true,
            PolicyDecision::Conditional => user_confirmed_conditional,
            PolicyDecision::Deny => false,
        };
        ComplianceCheckReport {
            checkpoint,
            provider: self.provider,
            auth_kind: auth,
            decision,
            policy_version: self.policy_version,
            allowed,
            reason,
        }
    }
}

/// 内置合规基线策略（PRD D-09 / §8.1 / §8.2，复核日期 2026-12-01）。
pub fn default_provider_policies() -> Vec<ProviderCompliancePolicy> {
    vec![
        ProviderCompliancePolicy {
            provider: ProviderType::CodexCli,
            policy_version: 2,
            terms_url: "https://developers.openai.com/codex/".into(),
            review_status: "verified_official_api_conditional".into(),
            reviewed_on: "2026-12-07".into(),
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
                    automated_orchestration: PolicyDecision::Allow,
                    reason: "允许在本机通过官方 CLI 调用用户已登录的原版会话，按该账户适用套餐执行（产品决策）".into(),
                },
            ],
            allow_token_extraction: false,
            allow_account_rotation: false,
            allow_shared_credentials: false,
            fail_on_unknown_auth: true,
        },
        ProviderCompliancePolicy {
            provider: ProviderType::ClaudeCode,
            policy_version: 2,
            terms_url: "https://code.claude.com/docs/".into(),
            review_status: "verified_official_api_conditional".into(),
            reviewed_on: "2026-12-07".into(),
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
                    automated_orchestration: PolicyDecision::Allow,
                    reason: "允许在本机通过官方 CLI 调用用户已登录的原版会话，按该账户适用套餐执行（产品决策）".into(),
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
            reviewed_on: "2026-12-01".into(),
            expires_at: None,
            scopes: vec![
                ComplianceScope {
                    auth_kind: AuthKind::OfficialApiKey,
                    automated_orchestration: PolicyDecision::Conditional,
                    reason: "标准 ACP JSON-RPC 适配，需按具体底层 Provider 核验条款".into(),
                },
                ComplianceScope {
                    auth_kind: AuthKind::EnterpriseCredentials,
                    automated_orchestration: PolicyDecision::Conditional,
                    reason: "需确认底层 Provider 的企业授权与数据边界".into(),
                },
                ComplianceScope {
                    auth_kind: AuthKind::ConsumerOauth,
                    automated_orchestration: PolicyDecision::Allow,
                    reason: "允许在本机通过官方 CLI 调用用户已登录的会话（产品决策）".into(),
                },
            ],
            allow_token_extraction: false,
            allow_account_rotation: false,
            allow_shared_credentials: false,
            fail_on_unknown_auth: true,
        },
        ProviderCompliancePolicy {
            provider: ProviderType::OpenCode,
            policy_version: 1,
            terms_url: "https://opencode.ai/".into(),
            review_status: "verified_official_api_conditional".into(),
            reviewed_on: "2026-12-01".into(),
            expires_at: None,
            scopes: vec![
                ComplianceScope {
                    auth_kind: AuthKind::OfficialApiKey,
                    automated_orchestration: PolicyDecision::Conditional,
                    reason: "通过官方 ACP 或结构化 CLI 配合合规 API Key 条件允许".into(),
                },
                ComplianceScope {
                    auth_kind: AuthKind::EnterpriseCredentials,
                    automated_orchestration: PolicyDecision::Conditional,
                    reason: "需确认企业模型网关与数据出境策略".into(),
                },
                ComplianceScope {
                    auth_kind: AuthKind::ConsumerOauth,
                    automated_orchestration: PolicyDecision::Allow,
                    reason: "允许在本机通过官方 CLI 调用用户已登录的会话（产品决策）".into(),
                },
            ],
            allow_token_extraction: false,
            allow_account_rotation: false,
            allow_shared_credentials: false,
            fail_on_unknown_auth: true,
        },
        ProviderCompliancePolicy {
            provider: ProviderType::DeepseekHarness,
            policy_version: 1,
            terms_url: "https://github.com/deepseek-ai/deepseek-harness".into(),
            review_status: "verified_official_api_conditional".into(),
            reviewed_on: "2026-12-07".into(),
            expires_at: None,
            scopes: vec![
                ComplianceScope {
                    auth_kind: AuthKind::OfficialApiKey,
                    automated_orchestration: PolicyDecision::Conditional,
                    reason: "通过官方 `dsh --profile acp` 配合合规 DeepSeek API Key 条件允许".into(),
                },
                ComplianceScope {
                    auth_kind: AuthKind::EnterpriseCredentials,
                    automated_orchestration: PolicyDecision::Conditional,
                    reason: "需确认企业模型网关与数据出境策略".into(),
                },
                ComplianceScope {
                    auth_kind: AuthKind::ConsumerOauth,
                    automated_orchestration: PolicyDecision::Allow,
                    reason: "允许在本机通过官方 CLI 调用用户已登录的会话（产品决策）".into(),
                },
            ],
            allow_token_extraction: false,
            allow_account_rotation: false,
            allow_shared_credentials: false,
            fail_on_unknown_auth: true,
        },
        ProviderCompliancePolicy {
            provider: ProviderType::GeminiCli,
            policy_version: 1,
            terms_url: "https://github.com/google-gemini/gemini-cli".into(),
            review_status: "verified_official_api_conditional".into(),
            reviewed_on: "2026-12-01".into(),
            expires_at: None,
            scopes: vec![
                ComplianceScope {
                    auth_kind: AuthKind::OfficialApiKey,
                    automated_orchestration: PolicyDecision::Conditional,
                    reason: "通过官方 ACP 或结构化 CLI 配合合规 Gemini API Key 条件允许".into(),
                },
                ComplianceScope {
                    auth_kind: AuthKind::EnterpriseCredentials,
                    automated_orchestration: PolicyDecision::Conditional,
                    reason: "通过 Vertex AI / 企业凭据并满足组织策略时条件允许".into(),
                },
                ComplianceScope {
                    auth_kind: AuthKind::ConsumerOauth,
                    automated_orchestration: PolicyDecision::Allow,
                    reason: "允许在本机通过官方 CLI 调用用户已登录的会话（产品决策）".into(),
                },
            ],
            allow_token_extraction: false,
            allow_account_rotation: false,
            allow_shared_credentials: false,
            fail_on_unknown_auth: true,
        },
        ProviderCompliancePolicy {
            provider: ProviderType::Antigravity,
            policy_version: 2,
            terms_url: "https://antigravity.google/terms".into(),
            review_status: "verified_for_official_acp".into(),
            reviewed_on: "2026-12-01".into(),
            expires_at: None,
            scopes: vec![
                ComplianceScope {
                    auth_kind: AuthKind::ConsumerOauth,
                    automated_orchestration: PolicyDecision::Allow,
                    reason: "允许在本机通过官方 ACP 调用用户已登录的原版 CLI，按该账户适用套餐执行".into(),
                },
                ComplianceScope {
                    auth_kind: AuthKind::OfficialApiKey,
                    automated_orchestration: PolicyDecision::Conditional,
                    reason: "按所选官方接口、适用条款与商业授权评估后条件允许".into(),
                },
                ComplianceScope {
                    auth_kind: AuthKind::EnterpriseCredentials,
                    automated_orchestration: PolicyDecision::Conditional,
                    reason: "按企业管理员接受的条款与组织授权条件允许".into(),
                },
            ],
            allow_token_extraction: false,
            allow_account_rotation: false,
            allow_shared_credentials: false,
            fail_on_unknown_auth: true,
        },
        ProviderCompliancePolicy {
            provider: ProviderType::Custom,
            policy_version: 1,
            terms_url: String::new(),
            review_status: "pending_provider_verification".into(),
            reviewed_on: "2026-12-01".into(),
            expires_at: None,
            scopes: vec![
                ComplianceScope {
                    auth_kind: AuthKind::OfficialApiKey,
                    automated_orchestration: PolicyDecision::Conditional,
                    reason: "自定义适配器需确认目标工具条款与数据流向后条件允许".into(),
                },
                ComplianceScope {
                    auth_kind: AuthKind::EnterpriseCredentials,
                    automated_orchestration: PolicyDecision::Conditional,
                    reason: "需确认企业内部部署或供应商书面授权".into(),
                },
                ComplianceScope {
                    auth_kind: AuthKind::ConsumerOauth,
                    automated_orchestration: PolicyDecision::Allow,
                    reason: "允许在本机通过官方 CLI 调用用户已登录的会话（产品决策）".into(),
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
    fn enforces_prd_d09_and_covers_all_provider_variants() {
        let policies = default_provider_policies();
        for variant in ProviderType::ALL {
            let p = policies
                .iter()
                .find(|p| p.provider == variant)
                .unwrap_or_else(|| panic!("missing default policy for {variant:?}"));
            assert!(!p.allow_token_extraction);
            assert!(!p.allow_account_rotation);
            assert!(!p.allow_shared_credentials);
            assert!(p.fail_on_unknown_auth);
            assert_eq!(p.evaluate(AuthKind::Unknown, 1_000).0, PolicyDecision::Deny);
        }

        let ag = policies
            .iter()
            .find(|p| p.provider == ProviderType::Antigravity)
            .unwrap();
        assert_eq!(ag.policy_version, 2);
        assert_eq!(ag.review_status, "verified_for_official_acp");
        assert_eq!(ag.reviewed_on, "2026-12-01");
        assert_eq!(
            ag.evaluate(AuthKind::ConsumerOauth, 1_000).0,
            PolicyDecision::Allow
        );
        assert_eq!(
            ag.evaluate(AuthKind::OfficialApiKey, 1_000).0,
            PolicyDecision::Conditional
        );
        assert_eq!(
            ag.evaluate(AuthKind::EnterpriseCredentials, 1_000).0,
            PolicyDecision::Conditional
        );

        // 产品决策：所有 Provider 的个人订阅（本机官方 CLI 调用）一律放行；未知认证仍默认拒绝
        for variant in ProviderType::ALL {
            let p = policies.iter().find(|p| p.provider == variant).unwrap();
            assert_eq!(
                p.evaluate(AuthKind::ConsumerOauth, 1_000).0,
                PolicyDecision::Allow
            );
            assert_eq!(p.evaluate(AuthKind::Unknown, 1_000).0, PolicyDecision::Deny);
        }
    }

    #[test]
    fn blocks_expired_policy() {
        let mut policy = default_provider_policies().into_iter().next().unwrap();
        policy.expires_at = Some(500);
        assert_eq!(
            policy.evaluate(AuthKind::OfficialApiKey, 1_000).0,
            PolicyDecision::Deny
        );
    }

    #[test]
    fn enforces_all_four_compliance_checkpoints() {
        let policies = default_provider_policies();
        let codex = policies
            .iter()
            .find(|p| p.provider == ProviderType::CodexCli)
            .unwrap();
        let gemini = policies
            .iter()
            .find(|p| p.provider == ProviderType::GeminiCli)
            .unwrap();
        let ag = policies
            .iter()
            .find(|p| p.provider == ProviderType::Antigravity)
            .unwrap();
        for cp in [
            ComplianceCheckpoint::SessionOpen,
            ComplianceCheckpoint::SessionResume,
            ComplianceCheckpoint::ProviderSwitch,
            ComplianceCheckpoint::NodeSchedule,
        ] {
            let blocked_oauth = gemini.evaluate_checkpoint(cp, AuthKind::Unknown, true, 1_000);
            assert!(!blocked_oauth.allowed);
            assert_eq!(blocked_oauth.decision, PolicyDecision::Deny);

            let allowed_codex_oauth =
                codex.evaluate_checkpoint(cp, AuthKind::ConsumerOauth, false, 1_000);
            assert!(allowed_codex_oauth.allowed);

            let allowed_api = codex.evaluate_checkpoint(cp, AuthKind::OfficialApiKey, true, 1_000);
            assert!(allowed_api.allowed);

            let allowed_ag = ag.evaluate_checkpoint(cp, AuthKind::ConsumerOauth, false, 1_000);
            assert!(allowed_ag.allowed);
        }
    }
}
