//! 本机 Agent CLI 发现、二进制路径解析与协议能力探测（PRD §7.3 / AG-01）。
//! 严禁静默安装或修改用户全局 Agent 配置。

use std::path::{Path, PathBuf};
use std::time::Duration;

use seevon_core::AppPaths;
use seevon_domain::{AgentProfile, ProviderType};
use tokio::process::Command;

use crate::adapter::{
    AgentCapabilities, DiscoveredProvider, GatewayError, GatewayResult, ProviderModelCatalog,
    ProviderProbeResult,
};

const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(5);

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

/// 扫描本机可见的第三方 Agent 工具、版本与协议能力矩阵（AG-01）。
pub async fn discover_local_providers() -> Vec<DiscoveredProvider> {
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
        let (installed, executable_path, version, app_server_ok) = match bin {
            Some(path) => {
                let ver = probe_version(&path).await;
                let app_srv = if provider == ProviderType::CodexCli {
                    probe_subcommand_help(&path, &["app-server", "--help"]).await
                } else {
                    false
                };
                (
                    true,
                    Some(path.to_string_lossy().to_string()),
                    ver,
                    app_srv,
                )
            }
            None => (false, None, None, false),
        };

        out.push(DiscoveredProvider {
            provider_type: provider,
            display_name: provider.display_name().into(),
            installed,
            executable_path,
            version,
            capabilities: capabilities_for(provider, app_server_ok),
        });
    }
    out
}

/// 对已保存的 `AgentProfile` 执行无副作用可执行程序与协议能力探测（`agent_profile_probe`）。
pub async fn probe_agent_profile(profile: &AgentProfile) -> ProviderProbeResult {
    let resolved = resolve_binary(
        profile.executable_path.as_deref(),
        default_binary_names(profile.provider_type),
    );

    let Some(bin_path) = resolved else {
        return ProviderProbeResult {
            profile_id: profile.id.clone(),
            provider_type: profile.provider_type,
            executable_path: profile.executable_path.clone(),
            version: None,
            capabilities: capabilities_for(profile.provider_type, false),
            ready_for_execution: false,
            message: "探测失败：未找到可执行程序，请检查安装路径或 PATH".into(),
        };
    };

    let version = probe_version(&bin_path).await;
    let app_srv = if profile.provider_type == ProviderType::CodexCli {
        probe_subcommand_help(&bin_path, &["app-server", "--help"]).await
    } else {
        false
    };
    let capabilities = capabilities_for(profile.provider_type, app_srv);
    let agy_keychain_blocked = cfg!(target_os = "macos")
        && profile.provider_type == ProviderType::Antigravity
        && !profile.has_api_key
        && std::env::var("GEMINI_API_KEY")
            .ok()
            .is_none_or(|v| v.trim().is_empty())
        && matches!(
            seevon_execution::SandboxPolicy::available_os_sandbox_backend(),
            Some("macos-seatbelt")
        );
    let ready = profile.enabled && !agy_keychain_blocked;
    let message = if !profile.enabled {
        "该 Profile 当前处于停用状态".into()
    } else if agy_keychain_blocked {
        "已检测到 Antigravity，但 macOS 安全沙箱禁止读取系统钥匙串（~/Library/Keychains），无法复用本机 OAuth 登录态；请为此 Profile 配置独立的 Gemini API Key（BYOK），或改用其他已就绪的 Agent。".into()
    } else {
        format!(
            "探测通过：{}，协议 {}",
            version.as_deref().unwrap_or("未知版本"),
            capabilities.protocol
        )
    };

    ProviderProbeResult {
        profile_id: profile.id.clone(),
        provider_type: profile.provider_type,
        executable_path: Some(bin_path.to_string_lossy().to_string()),
        version,
        capabilities,
        ready_for_execution: ready,
        message,
    }
}

/// 探测单个 Provider / Profile 的可用模型与思考深度目录（无副作用，仅沙箱内握手，绝不改写全局配置）。
pub async fn discover_provider_models(
    provider: ProviderType,
    executable_path: Option<&str>,
    custom_args: &[String],
    api_key: Option<&str>,
    profile_id: Option<String>,
    app_paths: AppPaths,
) -> ProviderModelCatalog {
    let fetched_at = chrono::Utc::now().timestamp_millis();
    let unavailable = |message: String| ProviderModelCatalog {
        provider_type: provider,
        profile_id: profile_id.clone(),
        source: "unavailable".into(),
        models: Vec::new(),
        reasoning_efforts: Vec::new(),
        current_model: None,
        current_reasoning_effort: None,
        fetched_at,
        message: Some(message),
    };

    if provider == ProviderType::ClaudeCode {
        return crate::claude::claude_preset_model_catalog(profile_id);
    }

    let Some(bin_path) = resolve_binary(executable_path, default_binary_names(provider)) else {
        return unavailable("未检测到可执行程序，无法探测可用模型；仍可手动输入模型标识或留空跟随默认。".into());
    };

    let has_byok = api_key.is_some_and(|k| !k.trim().is_empty());
    if cfg!(target_os = "macos")
        && provider == ProviderType::Antigravity
        && !has_byok
        && std::env::var("GEMINI_API_KEY")
            .ok()
            .is_none_or(|v| v.trim().is_empty())
        && matches!(
            seevon_execution::SandboxPolicy::available_os_sandbox_backend(),
            Some("macos-seatbelt")
        )
    {
        return unavailable(
            "Antigravity 在 macOS 沙箱下无法读取系统钥匙串，请先配置隔离 Gemini API Key（BYOK）后再刷新模型列表，或手动输入模型名称。".into(),
        );
    }

    match provider {
        ProviderType::CodexCli => {
            let app_srv = probe_subcommand_help(&bin_path, &["app-server", "--help"]).await;
            if !app_srv {
                return unavailable(
                    "当前 Codex CLI 不支持 `app-server` 模型列表探测，请手动输入模型标识或升级 Codex CLI。".into(),
                );
            }
            match crate::codex::probe_codex_models(
                &bin_path,
                app_paths,
                custom_args,
                api_key,
                profile_id.clone(),
            )
            .await
            {
                Ok(mut cat) => {
                    if cat.models.is_empty() && cat.message.is_none() {
                        cat.message = Some("Codex 未返回可用模型列表，可手动输入模型标识。".into());
                    }
                    cat
                }
                Err(e) => unavailable(format!("探测 Codex 模型列表失败：{e}")),
            }
        }
        ProviderType::Antigravity
        | ProviderType::GeminiCli
        | ProviderType::OpenCode
        | ProviderType::DeepseekHarness
        | ProviderType::AcpGeneric
        | ProviderType::Custom => {
            match crate::acp::probe_acp_models(
                provider,
                &bin_path,
                app_paths,
                custom_args,
                api_key,
                profile_id.clone(),
            )
            .await
            {
                Ok(mut cat) => {
                    if cat.models.is_empty() && cat.message.is_none() {
                        cat.message = Some(
                            "该 ACP Agent 未返回可选模型列表，仍可手动输入模型标识或留空跟随默认。".into(),
                        );
                    }
                    cat
                }
                Err(e) => unavailable(format!("探测 ACP 模型列表失败：{e}")),
            }
        }
        ProviderType::ClaudeCode => crate::claude::claude_preset_model_catalog(profile_id),
    }
}

/// 解析 `AgentProfile` 对应的本机可执行文件与实际协议能力。
pub async fn resolve_profile_runtime(
    profile: &AgentProfile,
) -> GatewayResult<(PathBuf, AgentCapabilities)> {
    let Some(bin_path) = resolve_binary(
        profile.executable_path.as_deref(),
        default_binary_names(profile.provider_type),
    ) else {
        return Err(GatewayError::BinaryNotFound(format!(
            "未找到 {} 可执行二进制文件",
            profile.provider_type.display_name()
        )));
    };

    let app_srv = if profile.provider_type == ProviderType::CodexCli {
        probe_subcommand_help(&bin_path, &["app-server", "--help"]).await
    } else {
        false
    };
    Ok((bin_path, capabilities_for(profile.provider_type, app_srv)))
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

struct ProbeCmdOut {
    ok: bool,
    stdout: String,
    stderr: String,
}

async fn run_probe_cmd(bin: &Path, args: &[&str]) -> Option<ProbeCmdOut> {
    let mut cmd = Command::new(bin);
    if let Ok(joined) = std::env::join_paths(augmented_search_dirs()) {
        cmd.env("PATH", joined);
    }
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
