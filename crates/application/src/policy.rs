//! 统一权限控制与外部写操作本地审计门禁（PRD §10.3 & §15）。

use seevon_core::{Error, McpPolicyOverride, Result, Service};
use seevon_workspace::AuditLogInput;
use serde::{Deserialize, Serialize};

use crate::context::AppContext;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    Desktop,
    Cli,
    Mcp,
}

impl Channel {
    pub fn as_str(&self) -> &'static str {
        match self {
            Channel::Desktop => "desktop",
            Channel::Cli => "cli",
            Channel::Mcp => "mcp",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallerInfo {
    pub channel: Channel,
    pub actor: String,
    /// MCP 启动参数传入的临时增量策略覆盖（仅覆盖显式传入的字段，不影响磁盘配置）。
    #[serde(default)]
    pub mcp_override: Option<McpPolicyOverride>,
    /// CLI 显式开启 `--read-only` 时的强制只读开关。
    #[serde(default)]
    pub force_read_only: bool,
}

impl CallerInfo {
    pub fn desktop() -> Self {
        Self {
            channel: Channel::Desktop,
            actor: "desktop-ui".into(),
            mcp_override: None,
            force_read_only: false,
        }
    }

    pub fn cli(read_only: bool) -> Self {
        Self {
            channel: Channel::Cli,
            actor: "seevon-cli".into(),
            mcp_override: None,
            force_read_only: read_only,
        }
    }

    pub fn mcp(client_name: impl Into<String>, policy_override: Option<McpPolicyOverride>) -> Self {
        Self {
            channel: Channel::Mcp,
            actor: client_name.into(),
            mcp_override: policy_override,
            force_read_only: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RiskLevel {
    /// L0：只读查询或纯本地计算。
    ReadOnly,
    /// L1：本地工作空间修改（待办、笔记、知识库草稿、自主任务草稿）。
    WorkspaceWrite,
    /// L2：外部企业系统写操作（Jira / Confluence / GitLab）。
    ExternalWrite(Service),
    /// L3：敏感配置管理或高危不可逆操作（如修改凭据、直接合并 MR）。
    PrivilegedAdmin,
}

impl RiskLevel {
    pub fn label(&self) -> &'static str {
        match self {
            RiskLevel::ReadOnly => "L0_READ",
            RiskLevel::WorkspaceWrite => "L1_WORKSPACE_WRITE",
            RiskLevel::ExternalWrite(Service::Jira) => "L2_JIRA_WRITE",
            RiskLevel::ExternalWrite(Service::Confluence) => "L2_WIKI_WRITE",
            RiskLevel::ExternalWrite(Service::Gitlab) => "L2_GITLAB_WRITE",
            RiskLevel::PrivilegedAdmin => "L3_PRIVILEGED",
        }
    }
}

/// 校验调用方是否有权执行目标动作；对所有非桌面端写操作自动记录本地审计日志。
pub fn enforce_and_audit(
    ctx: &AppContext,
    caller: &CallerInfo,
    action: &str,
    resource: &str,
    risk: RiskLevel,
    detail: &str,
) -> Result<()> {
    let decision = check_policy(ctx, caller, risk);
    if caller.channel != Channel::Desktop && risk != RiskLevel::ReadOnly {
        let _ = ctx.workspace.record_audit_log(AuditLogInput {
            channel: caller.channel.as_str().into(),
            actor: caller.actor.clone(),
            action: action.to_string(),
            resource: resource.to_string(),
            risk_level: risk.label().into(),
            allowed: decision.is_ok(),
            detail: truncate_detail(detail, 400),
            error: decision.as_ref().err().map(ToString::to_string),
        });
    }
    decision
}

/// 针对仅允许 Desktop / CLI 读取、但严禁向 MCP 通道暴露的 L3 敏感元数据读取（如出站 Webhook 地址与投递记录）：
/// - 对 `Desktop` 与 `Cli`（含 `--read-only`）按 `ReadOnly` 放行且不制造冗余审计日志；
/// - 对 `Mcp` 按 `PrivilegedAdmin`（L3）硬性拒绝并写入本地拒绝审计记录。
pub fn enforce_privileged_read(
    ctx: &AppContext,
    caller: &CallerInfo,
    action: &str,
    resource: &str,
    detail: &str,
) -> Result<()> {
    if caller.channel == Channel::Mcp {
        enforce_and_audit(
            ctx,
            caller,
            action,
            resource,
            RiskLevel::PrivilegedAdmin,
            detail,
        )
    } else {
        enforce_and_audit(ctx, caller, action, resource, RiskLevel::ReadOnly, "")
    }
}

/// 记录已在网关侧（如 MCP 工具门禁）被提前拦截拒绝的操作审计（仅非桌面端通道写入，`allowed = false`）。
pub fn record_denied_audit(
    ctx: &AppContext,
    caller: &CallerInfo,
    action: &str,
    resource: &str,
    risk_level: &str,
    detail: &str,
    error: &str,
) {
    if caller.channel == Channel::Desktop {
        return;
    }
    let risk = if risk_level.trim().is_empty() {
        RiskLevel::PrivilegedAdmin.label()
    } else {
        risk_level.trim()
    };
    let _ = ctx.workspace.record_audit_log(AuditLogInput {
        channel: caller.channel.as_str().into(),
        actor: caller.actor.clone(),
        action: action.to_string(),
        resource: resource.to_string(),
        risk_level: risk.to_string(),
        allowed: false,
        detail: truncate_detail(detail, 400),
        error: Some(truncate_detail(error, 400)),
    });
}

pub fn check_policy(ctx: &AppContext, caller: &CallerInfo, risk: RiskLevel) -> Result<()> {
    if caller.force_read_only && risk != RiskLevel::ReadOnly {
        return Err(Error::PolicyDenied(
            "当前以 --read-only 只读模式运行，禁止执行写操作".into(),
        ));
    }
    match caller.channel {
        Channel::Desktop | Channel::Cli => Ok(()),
        Channel::Mcp => {
            let policy = ctx.config().mcp.with_override(caller.mcp_override.as_ref());
            match risk {
                RiskLevel::ReadOnly => Ok(()),
                RiskLevel::WorkspaceWrite => {
                    if policy.read_only {
                        Err(Error::PolicyDenied(
                            "MCP 当前处于只读模式（readOnly=true），不允许修改本地工作空间".into(),
                        ))
                    } else {
                        Ok(())
                    }
                }
                RiskLevel::ExternalWrite(service) => {
                    if policy.read_only {
                        return Err(Error::PolicyDenied(
                            "MCP 当前处于只读模式（readOnly=true），不允许写入外部系统".into(),
                        ));
                    }
                    if policy.allow_write_services.contains(&service) {
                        Ok(())
                    } else {
                        Err(Error::PolicyDenied(format!(
                            "MCP 默认禁止对 {} 执行外部写操作；请使用 `--allow-write {}` 启动或在桌面端设置中开启授权",
                            service.label(),
                            service.key()
                        )))
                    }
                }
                RiskLevel::PrivilegedAdmin => Err(Error::PolicyDenied(
                    "高危管理或凭据操作禁止通过 MCP 调用（PRD §15 / D-10）".into(),
                )),
            }
        }
    }
}

fn truncate_detail(s: &str, max_chars: usize) -> String {
    match s.char_indices().nth(max_chars) {
        Some((idx, _)) => format!("{}…", &s[..idx]),
        None => s.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::NoopEventSink;
    use seevon_core::AppPaths;
    use seevon_core::secrets::Store;
    use std::sync::Arc;

    #[test]
    fn enforces_mcp_three_tier_permissions_and_records_audit() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::from_home(dir.path());
        let ctx = AppContext::open(
            paths.clone(),
            Store::File(paths.dev_credentials_file()),
            Arc::new(NoopEventSink),
            false,
        )
        .unwrap();

        let mcp_default = CallerInfo::mcp("claude-code", None);
        // L0 & L1 默认放行
        assert!(
            enforce_and_audit(&ctx, &mcp_default, "ws_todos", "", RiskLevel::ReadOnly, "").is_ok()
        );
        assert!(
            enforce_and_audit(
                &ctx,
                &mcp_default,
                "ws_save_todo",
                "todo:1",
                RiskLevel::WorkspaceWrite,
                "创建待办"
            )
            .is_ok()
        );
        // L2 默认拦截
        assert!(
            enforce_and_audit(
                &ctx,
                &mcp_default,
                "jira_transition",
                "ABC-1",
                RiskLevel::ExternalWrite(Service::Jira),
                "流转"
            )
            .is_err()
        );
        // L3 始终拦截
        assert!(
            enforce_and_audit(
                &ctx,
                &mcp_default,
                "gl_mr_merge",
                "!12",
                RiskLevel::PrivilegedAdmin,
                "合并"
            )
            .is_err()
        );

        // 显式授权 Jira 写入后放行
        let mcp_jira_write = CallerInfo::mcp(
            "claude-code",
            Some(McpPolicyOverride {
                read_only: None,
                allow_write_services: Some(vec![Service::Jira]),
                enabled_toolsets: None,
            }),
        );
        assert!(
            enforce_and_audit(
                &ctx,
                &mcp_jira_write,
                "jira_transition",
                "ABC-1",
                RiskLevel::ExternalWrite(Service::Jira),
                "流转"
            )
            .is_ok()
        );
        assert!(
            enforce_and_audit(
                &ctx,
                &mcp_jira_write,
                "wiki_save",
                "100",
                RiskLevel::ExternalWrite(Service::Confluence),
                "保存"
            )
            .is_err()
        );

        let logs = ctx.workspace.list_audit_logs(20).unwrap();
        assert_eq!(logs.len(), 5);
        assert!(!logs[0].allowed); // 最后一条 wiki_save 被拒
        assert!(logs[1].allowed); // 倒数第二条 jira_transition 允许
    }
}
