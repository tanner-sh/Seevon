//! 本机 Agent CLI 发现、真实官方认证类型探测与四检查点合规门禁（PRD §7.3 / §8.1–8.2 / AG-01 / SEC-01）。
//! 严禁读取第三方私有 OAuth Token 文件，严禁静默安装或修改用户全局 Agent 配置。

use std::path::{Path, PathBuf};
use std::time::Duration;

use seevon_domain::{
    AgentProfile, AuthKind, ComplianceCheckReport, ComplianceCheckpoint, PolicyDecision,
    ProviderCompliancePolicy, ProviderType, default_provider_policies,
};
use tokio::process::Command;

use crate::adapter::{
    AgentCapabilities, DiscoveredProvider, GatewayError, GatewayResult, ProviderProbeResult,
};

const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(3);

/// 合成修正后的 GUI 登录 PATH（解决 macOS 桌面应用启动缺少 `~/.local/bin`、`/opt/homebrew/bin` 等路径问题）。
pub fn augmented_search_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(env_path) = std::env::var_os("PATH") {
        for p in std::env::split_paths(&env_path) {
            if !p.as_os_str().is_empty() && !dirs.contains(&p) {
                dirs.push(p);
            }
        }
    }
    if let Some(home) = dirs::home_dir() {
        for rel in [
            ".local/bin",
            ".cargo/bin",
            ".bun/bin",
            ".npm-global/bin",
            "bin",
        ] {
            let candidate = home.join(rel);
            if !dirs.contains(&candidate) {
                dirs.push(candidate);
            }
        }
    }
    for sys in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"] {
        let p = PathBuf::from(sys);
        if !dirs.contains(&p) {
            dirs.push(p);
        }
    }
    dirs
}

pub fn resolve_binary(explicit: Option<&str>, default_names: &[&str]) -> Option<PathBuf> {
    if let Some(exp) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        let p = PathBuf::from(exp);
        if p.is_file() {
            return Some(p);
        }
        for dir in augmented_search_dirs() {
            let joined = dir.join(exp);
            if joined.is_file() {
                return Some(joined);
            }
        }
        return None;
    }

    for name in default_names {
        for dir in augmented_search_dirs() {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
            #[cfg(windows)]
            for ext in ["exe", "cmd", "bat"] {
                let with_ext = dir.join(format!("{name}.{ext}"));
                if with_ext.is_file() {
                    return Some(with_ext);
                }
            }
        }
    }
    None
}

pub fn default_binary_names(provider: ProviderType) -> &'static [&'static str] {
    match provider {
        ProviderType::CodexCli => &["codex"],
        ProviderType::ClaudeCode => &["claude"],
        ProviderType::Antigravity => &["agy", "antigravity"],
        ProviderType::GeminiCli => &["gemini"],
        ProviderType::OpenCode => &["opencode"],
        ProviderType::DeepseekHarness => &["dsh"],
        ProviderType::AcpGeneric | ProviderType::Custom => &[],
    }
}

pub fn capabilities_for(
    provider: ProviderType,
    supports_codex_app_server: bool,
) -> AgentCapabilities {
    match provider {
        ProviderType::CodexCli if supports_codex_app_server => AgentCapabilities {
            protocol: "codex-app-server".into(),
            stateful_multi_turn: true,
            steer_turn: true,
            interrupt_turn: true,
            plan_mode: true,
            structured_questions: true,
            dynamic_permissions: true,
            resume_session: true,
            usage_telemetry: true,
        },
        ProviderType::CodexCli => AgentCapabilities {
            protocol: "codex-exec-jsonl".into(),
            stateful_multi_turn: true,
            steer_turn: false,
            interrupt_turn: true,
            plan_mode: true,
            structured_questions: false,
            dynamic_permissions: false,
            resume_session: true,
            usage_telemetry: true,
        },
        ProviderType::ClaudeCode => AgentCapabilities {
            protocol: "claude-stream-json".into(),
            stateful_multi_turn: true,
            steer_turn: true,
            interrupt_turn: true,
            plan_mode: true,
            structured_questions: true,
            dynamic_permissions: true,
            resume_session: true,
            usage_telemetry: true,
        },
        ProviderType::Antigravity
        | ProviderType::GeminiCli
        | ProviderType::OpenCode
        | ProviderType::DeepseekHarness
        | ProviderType::AcpGeneric => AgentCapabilities {
            protocol: "acp-stdio-v1".into(),
            stateful_multi_turn: true,
            steer_turn: false,
            interrupt_turn: true,
            plan_mode: true,
            structured_questions: false,
            dynamic_permissions: true,
            resume_session: true,
            usage_telemetry: false,
        },
        ProviderType::Custom => AgentCapabilities {
            protocol: "acp-stdio-v1".into(),
            stateful_multi_turn: true,
            steer_turn: false,
            interrupt_turn: true,
            plan_mode: false,
            structured_questions: false,
            dynamic_permissions: true,
            resume_session: false,
            usage_telemetry: false,
        },
    }
}

/// 扫描本机可见的第三方 Agent 工具、版本、能力矩阵与合规决策（AG-01）。
pub async fn discover_local_providers(
    policies: &[ProviderCompliancePolicy],
) -> Vec<DiscoveredProvider> {
    let effective_policies = if policies.is_empty() {
        default_provider_policies()
    } else {
        policies.to_vec()
    };
    let now = chrono::Utc::now().timestamp_millis();

    let mut out = Vec::new();
    for provider in [
        ProviderType::CodexCli,
        ProviderType::ClaudeCode,
        ProviderType::Antigravity,
        ProviderType::GeminiCli,
        ProviderType::OpenCode,
        ProviderType::DeepseekHarness,
    ] {
        let bin = resolve_binary(None, default_binary_names(provider));
        let (installed, executable_path, version, auth_kind, auth_detail, app_server_ok) = match bin
        {
            Some(path) => {
                let ver = probe_version(&path).await;
                let (auth, detail) = probe_official_auth(provider, &path, false).await;
                let app_srv = if provider == ProviderType::CodexCli {
                    probe_subcommand_help(&path, &["app-server", "--help"]).await
                } else {
                    false
                };
                (
                    true,
                    Some(path.to_string_lossy().to_string()),
                    ver,
                    auth,
                    detail,
                    app_srv,
                )
            }
            None => (
                false,
                None,
                None,
                AuthKind::Unknown,
                "本机未检测到已安装的可执行文件".into(),
                false,
            ),
        };

        let policy = find_policy(&effective_policies, provider);
        let compliance = if installed {
            policy.evaluate_checkpoint(ComplianceCheckpoint::SessionOpen, auth_kind, true, now)
        } else {
            ComplianceCheckReport {
                checkpoint: ComplianceCheckpoint::SessionOpen,
                provider,
                auth_kind: AuthKind::Unknown,
                decision: PolicyDecision::Deny,
                policy_version: policy.policy_version,
                allowed: false,
                reason: "尚未安装对应官方 CLI 工具".into(),
            }
        };

        out.push(DiscoveredProvider {
            provider_type: provider,
            display_name: provider.display_name().into(),
            installed,
            executable_path,
            version,
            auth_kind,
            auth_detail,
            capabilities: capabilities_for(provider, app_server_ok),
            compliance,
        });
    }
    out
}

/// 对已保存的 `AgentProfile` 执行无副作用健康探测与四点合规策略评估（`agent_profile_probe`）。
pub async fn probe_agent_profile(
    profile: &AgentProfile,
    policies: &[ProviderCompliancePolicy],
    has_byok_key: bool,
) -> ProviderProbeResult {
    let effective_policies = if policies.is_empty() {
        default_provider_policies()
    } else {
        policies.to_vec()
    };
    let policy = find_policy(&effective_policies, profile.provider_type);
    let now = chrono::Utc::now().timestamp_millis();

    let resolved = resolve_binary(
        profile.executable_path.as_deref(),
        default_binary_names(profile.provider_type),
    );

    let Some(bin_path) = resolved else {
        let compliance = ComplianceCheckReport {
            checkpoint: ComplianceCheckpoint::SessionOpen,
            provider: profile.provider_type,
            auth_kind: AuthKind::Unknown,
            decision: PolicyDecision::Deny,
            policy_version: policy.policy_version,
            allowed: false,
            reason: "找不到指定的 Agent 可执行程序，请检查安装路径或 PATH".into(),
        };
        return ProviderProbeResult {
            profile_id: profile.id.clone(),
            provider_type: profile.provider_type,
            executable_path: profile.executable_path.clone(),
            version: None,
            auth_kind: AuthKind::Unknown,
            auth_detail: "未找到可执行文件".into(),
            capabilities: capabilities_for(profile.provider_type, false),
            compliance,
            ready_for_execution: false,
            message: "探测失败：未找到可执行程序".into(),
        };
    };

    let version = probe_version(&bin_path).await;
    let (auth_kind, auth_detail) =
        probe_official_auth(profile.provider_type, &bin_path, has_byok_key).await;
    let app_srv = if profile.provider_type == ProviderType::CodexCli {
        probe_subcommand_help(&bin_path, &["app-server", "--help"]).await
    } else {
        false
    };
    let capabilities = capabilities_for(profile.provider_type, app_srv);
    let compliance =
        policy.evaluate_checkpoint(ComplianceCheckpoint::SessionOpen, auth_kind, true, now);
    let ready = profile.enabled && compliance.allowed;
    let message = if !profile.enabled {
        "该 Profile 当前处于停用状态".into()
    } else if compliance.allowed {
        format!(
            "探测通过：{}（{}），协议 {}",
            version.as_deref().unwrap_or("未知版本"),
            auth_detail,
            capabilities.protocol
        )
    } else {
        format!("合规门禁阻断：{}", compliance.reason)
    };

    ProviderProbeResult {
        profile_id: profile.id.clone(),
        provider_type: profile.provider_type,
        executable_path: Some(bin_path.to_string_lossy().to_string()),
        version,
        auth_kind,
        auth_detail,
        capabilities,
        compliance,
        ready_for_execution: ready,
        message,
    }
}

/// 在启动、恢复、中途切换 Provider 与调度新节点四个关键检查点强制执行合规评估（PRD §8.2 / SEC-01）。
pub async fn enforce_compliance_checkpoint(
    profile: &AgentProfile,
    checkpoint: ComplianceCheckpoint,
    policies: &[ProviderCompliancePolicy],
    has_byok_key: bool,
) -> GatewayResult<(PathBuf, AgentCapabilities, ComplianceCheckReport)> {
    let effective_policies = if policies.is_empty() {
        default_provider_policies()
    } else {
        policies.to_vec()
    };
    let policy = find_policy(&effective_policies, profile.provider_type);
    let now = chrono::Utc::now().timestamp_millis();

    let Some(bin_path) = resolve_binary(
        profile.executable_path.as_deref(),
        default_binary_names(profile.provider_type),
    ) else {
        let rep = ComplianceCheckReport {
            checkpoint,
            provider: profile.provider_type,
            auth_kind: AuthKind::Unknown,
            decision: PolicyDecision::Deny,
            policy_version: policy.policy_version,
            allowed: false,
            reason: format!(
                "未找到 {} 可执行二进制文件",
                profile.provider_type.display_name()
            ),
        };
        return Err(GatewayError::ComplianceDenied(rep));
    };

    let (auth_kind, _detail) =
        probe_official_auth(profile.provider_type, &bin_path, has_byok_key).await;
    let report = policy.evaluate_checkpoint(checkpoint, auth_kind, true, now);
    if !report.allowed {
        return Err(GatewayError::ComplianceDenied(report));
    }

    let app_srv = if profile.provider_type == ProviderType::CodexCli {
        probe_subcommand_help(&bin_path, &["app-server", "--help"]).await
    } else {
        false
    };
    Ok((
        bin_path,
        capabilities_for(profile.provider_type, app_srv),
        report,
    ))
}

fn find_policy(
    policies: &[ProviderCompliancePolicy],
    provider: ProviderType,
) -> ProviderCompliancePolicy {
    policies
        .iter()
        .find(|p| p.provider == provider)
        .cloned()
        .unwrap_or_else(|| {
            default_provider_policies()
                .into_iter()
                .find(|p| p.provider == provider)
                .expect("builtin policy exists for every ProviderType")
        })
}

async fn probe_version(bin: &Path) -> Option<String> {
    let out = run_probe_cmd(bin, &["--version"]).await?;
    let text = if !out.stdout.trim().is_empty() {
        out.stdout
    } else {
        out.stderr
    };
    text.lines()
        .next()
        .map(|l| l.trim().to_string())
        .filter(|s| !s.is_empty())
}

async fn probe_subcommand_help(bin: &Path, args: &[&str]) -> bool {
    run_probe_cmd(bin, args).await.is_some_and(|o| o.ok)
}

/// 仅通过官方只读状态命令、环境变量与受控 BYOK 标记判定 `AuthKind`（绝不读取私有 OAuth Token 文件）。
async fn probe_official_auth(
    provider: ProviderType,
    bin: &Path,
    has_byok_key: bool,
) -> (AuthKind, String) {
    if has_byok_key {
        return (
            AuthKind::OfficialApiKey,
            "已配置 Seevon 独立命名空间 BYOK API Key".into(),
        );
    }

    match provider {
        ProviderType::CodexCli => {
            if has_non_empty_env("OPENAI_API_KEY") || has_non_empty_env("CODEX_API_KEY") {
                return (AuthKind::OfficialApiKey, "检测到环境变量 API Key".into());
            }
            if let Some(res) = run_probe_cmd(bin, &["login", "status"]).await {
                let combined = format!("{}\n{}", res.stdout, res.stderr).to_lowercase();
                if combined.contains("api key") || combined.contains("apikey") {
                    return (
                        AuthKind::OfficialApiKey,
                        "Codex 官方 CLI 报告使用 API Key 认证".into(),
                    );
                }
                if combined.contains("chatgpt")
                    || combined.contains("logged in")
                    || combined.contains("signed in")
                {
                    return (
                        AuthKind::ConsumerOauth,
                        "Codex 官方 CLI 报告使用个人订阅 OAuth 会话".into(),
                    );
                }
            }
            (AuthKind::Unknown, "未检测到已登录凭据或合规 API Key".into())
        }
        ProviderType::ClaudeCode => {
            if has_non_empty_env("ANTHROPIC_BEDROCK_BASE_URL")
                || has_non_empty_env("CLAUDE_CODE_USE_BEDROCK")
                || has_non_empty_env("CLAUDE_CODE_USE_VERTEX")
                || has_non_empty_env("CLAUDE_CODE_USE_FOUNDRY")
            {
                return (
                    AuthKind::EnterpriseCredentials,
                    "检测到云厂商企业模型网关环境配置".into(),
                );
            }
            if has_non_empty_env("ANTHROPIC_API_KEY") {
                return (
                    AuthKind::OfficialApiKey,
                    "检测到 ANTHROPIC_API_KEY 环境变量".into(),
                );
            }
            if let Some(res) = run_probe_cmd(bin, &["auth", "status", "--json"]).await
                && let Ok(val) = serde_json::from_str::<serde_json::Value>(&res.stdout)
            {
                let logged_in = val
                    .get("loggedIn")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let method = val
                    .get("authMethod")
                    .or_else(|| val.get("apiProvider"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_lowercase();
                if logged_in {
                    if method.contains("api") || method.contains("key") {
                        return (
                            AuthKind::OfficialApiKey,
                            "Claude Code 报告使用官方 API Key".into(),
                        );
                    }
                    if method.contains("bedrock")
                        || method.contains("vertex")
                        || method.contains("foundry")
                        || method.contains("enterprise")
                    {
                        return (
                            AuthKind::EnterpriseCredentials,
                            format!("Claude Code 企业认证（{method}）"),
                        );
                    }
                    return (
                        AuthKind::ConsumerOauth,
                        "Claude Code 报告使用个人订阅登录会话".into(),
                    );
                }
            }
            (
                AuthKind::Unknown,
                "未检测到活跃认证或 ANTHROPIC_API_KEY".into(),
            )
        }
        ProviderType::Antigravity => {
            // Antigravity 官方 CLI 支持通过 `agy acp` 复用本机已授权会话（PRD D-09 / §8.1）
            if probe_subcommand_help(bin, &["acp", "--help"]).await {
                return (
                    AuthKind::ConsumerOauth,
                    "通过官方 `agy acp` 协议调用本机原版 CLI 会话（PRD D-09 允许）".into(),
                );
            }
            (
                AuthKind::Unknown,
                "当前版本不支持官方 `agy acp` 子命令".into(),
            )
        }
        ProviderType::GeminiCli => {
            if has_non_empty_env("GOOGLE_GENAI_USE_VERTEXAI") {
                return (
                    AuthKind::EnterpriseCredentials,
                    "检测到 Vertex AI 企业凭据配置".into(),
                );
            }
            if has_non_empty_env("GEMINI_API_KEY") || has_non_empty_env("GOOGLE_API_KEY") {
                return (
                    AuthKind::OfficialApiKey,
                    "检测到 GEMINI_API_KEY 环境变量".into(),
                );
            }
            (
                AuthKind::Unknown,
                "需配置合规 API Key 或企业 Vertex 凭据".into(),
            )
        }
        ProviderType::DeepseekHarness => {
            // dsh 按 process.env > ~/.dsh/.credentials.yaml > .env 的顺序读取模型密钥；此处仅检测环境变量，不读取凭据文件
            if has_non_empty_env("DEEPSEEK_API_KEY") {
                return (
                    AuthKind::OfficialApiKey,
                    "检测到 DEEPSEEK_API_KEY 环境变量（`dsh --profile acp`）".into(),
                );
            }
            (
                AuthKind::Unknown,
                "请为此 Profile 配置独立 BYOK DeepSeek API Key 后启用自动调度".into(),
            )
        }
        ProviderType::OpenCode | ProviderType::AcpGeneric | ProviderType::Custom => {
            if has_non_empty_env("OPENAI_API_KEY")
                || has_non_empty_env("ANTHROPIC_API_KEY")
                || has_non_empty_env("GEMINI_API_KEY")
            {
                return (
                    AuthKind::OfficialApiKey,
                    "检测到模型供应商 API Key 环境变量".into(),
                );
            }
            (
                AuthKind::Unknown,
                "请为此 Profile 配置独立 BYOK API Key 后启用自动调度".into(),
            )
        }
    }
}

fn has_non_empty_env(name: &str) -> bool {
    std::env::var(name)
        .ok()
        .is_some_and(|v| !v.trim().is_empty())
}

struct ProbeCmdOut {
    ok: bool,
    stdout: String,
    stderr: String,
}

async fn run_probe_cmd(bin: &Path, args: &[&str]) -> Option<ProbeCmdOut> {
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);

    let out = tokio::time::timeout(DISCOVERY_TIMEOUT, cmd.output())
        .await
        .ok()?
        .ok()?;
    Some(ProbeCmdOut {
        ok: out.status.success(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}
