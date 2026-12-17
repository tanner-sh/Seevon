use serde::{Deserialize, Serialize};

/// 第三方 Agent Provider 类型（PRD §7.2）。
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
