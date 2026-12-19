use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::{Error, Result, Service};

/// 持久化到磁盘的应用配置。Token 仅存放在系统钥匙串（或开发模式 0600 凭据文件）中。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppConfig {
    /// 形如 `http://127.0.0.1:7890` 或 `socks5://...`；为空时沿用系统代理。
    pub proxy: Option<String>,
    pub jira: Endpoint,
    pub confluence: Endpoint,
    pub gitlab: Endpoint,
    pub weekly: WeeklyConfig,
    pub workspace: WorkspaceConfig,
    pub jira_tools: JiraToolsConfig,
    pub wiki_tools: WikiToolsConfig,
    pub mcp: McpAccessConfig,
    pub webhooks: WebhookSettingsConfig,
    pub intelligence: IntelligenceConfig,
    pub updates: UpdateConfig,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Endpoint {
    pub base_url: String,
}

/// 周报所在的 Confluence 页面及人员名称。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WeeklyConfig {
    pub page_id: String,
    pub person_name: String,
}

/// 工作空间（待办、笔记、日记、知识库）的本机设置，不参与同步。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WorkspaceConfig {
    /// 同步文件夹（iCloud Drive、坚果云等）；为空表示不同步。
    pub sync_dir: String,
    /// 自动把分配给我的未解决 Jira 问题加入待办。
    pub jira_todos: bool,
    /// 在任何应用中打开“快速记录”的全局快捷键，例如 `Alt+Space`；为空表示不使用。
    pub capture_shortcut: String,
}

pub const DEFAULT_CAPTURE_SHORTCUT: &str = "Alt+Space";

impl Default for WorkspaceConfig {
    fn default() -> Self {
        Self {
            sync_dir: String::new(),
            jira_todos: true,
            capture_shortcut: DEFAULT_CAPTURE_SHORTCUT.into(),
        }
    }
}

/// Jira 本机增强配置。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct JiraToolsConfig {
    pub index_enabled: bool,
    pub index_jql: String,
    pub index_days: u32,
    pub due_field: String,
    pub due_soon_days: u32,
    pub stale_days: u32,
    pub remind: bool,
}

impl Default for JiraToolsConfig {
    fn default() -> Self {
        Self {
            index_enabled: true,
            index_jql: String::new(),
            index_days: 180,
            due_field: String::new(),
            due_soon_days: 2,
            stale_days: 7,
            remind: true,
        }
    }
}

/// Confluence / Wiki 本机增强配置。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WikiToolsConfig {
    pub index_enabled: bool,
    pub index_spaces: Vec<String>,
    pub task_todos: bool,
    pub activity: bool,
    pub muted_pages: Vec<String>,
}

impl Default for WikiToolsConfig {
    fn default() -> Self {
        Self {
            index_enabled: true,
            index_spaces: Vec::new(),
            task_todos: true,
            activity: true,
            muted_pages: Vec::new(),
        }
    }
}

/// CLI 与 MCP 外部接入控制策略。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct McpAccessConfig {
    /// 为真时 MCP 退化为纯只读模式，禁止修改本地工作空间与任何外部系统。
    pub read_only: bool,
    /// 允许通过 MCP 执行外部写入的连接器列表（默认为空：外部连接器默认只读）。
    pub allow_write_services: Vec<Service>,
    /// 默认启用的 MCP 工具集（为空表示启用全部标准工具集）。
    pub enabled_toolsets: Vec<String>,
}

/// MCP 启动参数传入的字段级增量覆盖：仅覆盖命令行显式指定的字段，其余继承已持久化的 `McpAccessConfig`。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct McpPolicyOverride {
    pub read_only: Option<bool>,
    pub allow_write_services: Option<Vec<Service>>,
    pub enabled_toolsets: Option<Vec<String>>,
}

impl McpAccessConfig {
    pub fn with_override(&self, ov: Option<&McpPolicyOverride>) -> Self {
        let Some(ov) = ov else {
            return self.clone();
        };
        Self {
            read_only: ov.read_only.unwrap_or(self.read_only),
            allow_write_services: ov
                .allow_write_services
                .clone()
                .unwrap_or_else(|| self.allow_write_services.clone()),
            enabled_toolsets: ov
                .enabled_toolsets
                .clone()
                .unwrap_or_else(|| self.enabled_toolsets.clone()),
        }
    }
}

/// 出站 Webhook 与事件联动全局轮询设置（保存在本机 `config.json`，不参与跨设备同步）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WebhookSettingsConfig {
    /// 是否启用后台定时增量检查并触发出站 Webhook 与本机联动规则。
    pub enabled: bool,
    /// 后台增量轮询间隔（秒，允许范围 60..=1800，默认 180 秒）。
    pub poll_interval_seconds: u32,
}

pub const MIN_WEBHOOK_POLL_SECONDS: u32 = 60;
pub const MAX_WEBHOOK_POLL_SECONDS: u32 = 1800;
pub const DEFAULT_WEBHOOK_POLL_SECONDS: u32 = 180;

impl WebhookSettingsConfig {
    pub fn normalized(mut self) -> Self {
        self.poll_interval_seconds = self
            .poll_interval_seconds
            .clamp(MIN_WEBHOOK_POLL_SECONDS, MAX_WEBHOOK_POLL_SECONDS);
        self
    }
}

impl Default for WebhookSettingsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            poll_interval_seconds: DEFAULT_WEBHOOK_POLL_SECONDS,
        }
    }
}

/// 本机智能工作空间与守护进程运行配置（本地保存于 `config.json`，严禁参与跨设备同步）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct IntelligenceConfig {
    /// 是否启用「智能工作（Beta）」实验性功能（默认关闭；关闭时前后端与 CLI/MCP 均停用智能工作入口与执行）。
    pub enabled: bool,
    /// 默认启用 `seevon daemon serve` 保障关闭窗口或重启 GUI 时任务连续运行（PRD D-14 / §16）。
    pub daemon_enabled: bool,
    /// 默认授权代码工作区路径（可选）。
    pub default_workspace_path: String,
    /// 默认工作区检出模式（`isolated_worktree` / `in_place_local` / `scratch_workspace`）。
    pub default_checkout_mode: String,
    /// 默认权限模式（`auto_edit` / `supervised` / `auto`）。
    pub default_permission_mode: String,
    /// 任务交付完成后是否自动将来源待办标记为完成（PRD §4.2）。
    pub auto_complete_source_todo: bool,
    /// 用户显式批准可用于 D-10 独立验收的结构化命令列表（每项为参数数组，非任意拼接 Shell）。
    pub approved_validation_commands: Vec<Vec<String>>,
}

impl Default for IntelligenceConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            daemon_enabled: true,
            default_workspace_path: String::new(),
            default_checkout_mode: "isolated_worktree".into(),
            default_permission_mode: "auto".into(),
            auto_complete_source_todo: true,
            approved_validation_commands: Vec::new(),
        }
    }
}

/// 客户端版本检测与在线升级配置（本地保存于 `config.json`，严禁参与跨设备同步）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UpdateConfig {
    /// 启动后及运行期定期静默检测新版本（默认开启）。
    pub auto_check: bool,
    /// 发现新版本后自动在后台下载并验签（默认关闭，需用户点击下载）。
    pub auto_download: bool,
    /// 用户选择跳过轻提示的版本号（例如 `"0.1.13"`）。
    pub skipped_version: Option<String>,
    /// 可选自定义更新清单地址（仅允许 `https://`；留空时使用官方 GitHub Releases）。
    pub custom_endpoint: Option<String>,
}

impl Default for UpdateConfig {
    fn default() -> Self {
        Self {
            auto_check: true,
            auto_download: false,
            skipped_version: None,
            custom_endpoint: None,
        }
    }
}

impl AppConfig {
    /// 应用当前进程环境变量中的地址与代理覆盖（不写回磁盘，供无头 CLI/CI 临时覆盖）。
    pub fn with_env_overrides(mut self) -> Self {
        if let Ok(proxy) = std::env::var("SEEVON_PROXY") {
            let trimmed = proxy.trim();
            self.proxy = (!trimmed.is_empty()).then(|| trimmed.to_string());
        }
        for (env_keys, service) in [
            (&["SEEVON_JIRA_URL"][..], Service::Jira),
            (
                &["SEEVON_CONFLUENCE_URL", "SEEVON_WIKI_URL"][..],
                Service::Confluence,
            ),
            (&["SEEVON_GITLAB_URL"][..], Service::Gitlab),
        ] {
            if let Some(raw) = env_keys
                .iter()
                .find_map(|k| std::env::var(k).ok())
                .filter(|v| !v.trim().is_empty())
                && let Ok(normalized) = normalize_base_url(&raw)
            {
                self.endpoint_mut(service).base_url = normalized;
            }
        }
        self
    }
    pub fn load(path: &Path) -> Result<Self> {
        match fs::read_to_string(path) {
            Ok(text) => Ok(serde_json::from_str(&text)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_string_pretty(self)?)?;
        fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn endpoint(&self, service: Service) -> &Endpoint {
        match service {
            Service::Jira => &self.jira,
            Service::Confluence => &self.confluence,
            Service::Gitlab => &self.gitlab,
        }
    }

    pub fn endpoint_mut(&mut self, service: Service) -> &mut Endpoint {
        match service {
            Service::Jira => &mut self.jira,
            Service::Confluence => &mut self.confluence,
            Service::Gitlab => &mut self.gitlab,
        }
    }

    pub fn base_url(&self, service: Service) -> Result<&str> {
        let url = self.endpoint(service).base_url.as_str();
        if url.is_empty() {
            Err(Error::NotConfigured(service))
        } else {
            Ok(url)
        }
    }
}

pub fn parse_page_id(input: &str) -> Option<String> {
    let input = input.trim();
    if !input.is_empty() && input.chars().all(|c| c.is_ascii_digit()) {
        return Some(input.to_string());
    }
    let url = url::Url::parse(input).ok()?;
    if let Some((_, id)) = url.query_pairs().find(|(k, _)| k == "pageId") {
        return Some(id.into_owned());
    }
    let segments: Vec<_> = url.path_segments()?.collect();
    segments
        .windows(2)
        .find(|w| w[0] == "pages" && w[1].chars().all(|c| c.is_ascii_digit()) && !w[1].is_empty())
        .map(|w| w[1].to_string())
}

const UI_PATH_SEGMENTS: &[&str] = &[
    "secure",
    "browse",
    "projects",
    "issues",
    "login.jsp",
    "pages",
    "display",
    "spaces",
    "login.action",
    "index.action",
    "dashboard",
    "users",
    "-",
    "explore",
];

pub fn normalize_base_url(input: &str) -> Result<String> {
    let input = input.trim();
    if input.is_empty() {
        return Ok(String::new());
    }
    let with_scheme = if input.contains("://") {
        input.to_string()
    } else {
        format!("https://{input}")
    };
    let url = url::Url::parse(&with_scheme).map_err(|_| Error::InvalidUrl(input.to_string()))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(Error::InvalidUrl(input.to_string()));
    }

    let mut context_path = Vec::new();
    for segment in url.path_segments().into_iter().flatten() {
        if segment.is_empty() || UI_PATH_SEGMENTS.contains(&segment) {
            break;
        }
        context_path.push(segment);
    }

    let mut base = url.origin().ascii_serialization();
    for segment in context_path {
        base.push('/');
        base.push_str(segment);
    }
    Ok(base)
}

#[cfg(test)]
mod tests {
    use super::{normalize_base_url, parse_page_id};

    #[test]
    fn strips_ui_pages_and_trailing_slash() {
        let cases = [
            (
                "https://jira.example.com/secure/Dashboard.jspa",
                "https://jira.example.com",
            ),
            ("https://wiki.example.com/", "https://wiki.example.com"),
            (
                "https://wiki.example.com/pages/viewpage.action?pageId=1#x",
                "https://wiki.example.com",
            ),
            ("git.example.com", "https://git.example.com"),
            (
                "https://git.example.com/users/sign_in",
                "https://git.example.com",
            ),
            (
                "https://host:8443/jira/browse/ABC-1",
                "https://host:8443/jira",
            ),
            ("", ""),
        ];
        for (input, expected) in cases {
            assert_eq!(
                normalize_base_url(input).unwrap(),
                expected,
                "input: {input}"
            );
        }
    }

    #[test]
    fn parses_page_id() {
        assert_eq!(
            parse_page_id("https://wiki.x.com/pages/viewpage.action?pageId=123456789#expand-")
                .as_deref(),
            Some("123456789")
        );
        assert_eq!(
            parse_page_id("https://wiki.x.com/pages/123/Title").as_deref(),
            Some("123")
        );
        assert_eq!(parse_page_id(" 42 ").as_deref(), Some("42"));
        assert_eq!(parse_page_id("https://wiki.x.com/display/ABC/Title"), None);
    }

    #[test]
    fn rejects_invalid() {
        assert!(normalize_base_url("ftp://host").is_err());
        assert!(normalize_base_url("http://").is_err());
    }

    #[test]
    fn default_task_permissions_preserve_existing_preferences() {
        let config: super::IntelligenceConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(config.default_permission_mode, "auto");
        assert_eq!(config.default_checkout_mode, "isolated_worktree");
        for mode in ["supervised", "auto_edit", "auto"] {
            let saved: super::IntelligenceConfig =
                serde_json::from_value(serde_json::json!({"defaultPermissionMode":mode})).unwrap();
            assert_eq!(saved.default_permission_mode, mode);
        }
    }

    #[test]
    fn ignores_legacy_tools_field_in_config_json() {
        let legacy = r#"{
            "jira": { "baseUrl": "https://jira.example.com" },
            "tools": { "hidden": ["clipboard"], "pinnedNav": ["weekly"] },
            "mcp": { "readOnly": true }
        }"#;
        let cfg: super::AppConfig = serde_json::from_str(legacy).unwrap();
        assert_eq!(cfg.jira.base_url, "https://jira.example.com");
        assert!(cfg.mcp.read_only);
        assert_eq!(cfg.jira_tools.index_days, 180);
    }
}
