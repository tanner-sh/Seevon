//! 连接器配置、网页访问探测、MCP 安全策略配置与系统全链路诊断（Doctor）。

use std::collections::HashMap;
use std::time::Duration;

use seevon_core::config::{normalize_base_url, parse_page_id};
use seevon_core::secrets::Secret;
use seevon_core::{ConnectionInfo, Error, McpAccessConfig, Result, Service};
use serde::{Deserialize, Serialize};

use crate::context::{AppContext, confirms_login_required};

pub const WEB_SERVICES: [Service; 2] = [Service::Jira, Service::Confluence];
const WEB_STATUS_TIMEOUT: Duration = Duration::from_secs(8);

pub fn probe_path(service: Service) -> &'static str {
    match service {
        Service::Confluence => "/users/viewmyprofile.action",
        _ => "/secure/ViewProfile.jspa",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WebAccess {
    Token,
    Session,
    LoginRequired,
    Unavailable,
}

pub async fn web_access_status(ctx: &AppContext) -> Result<HashMap<Service, WebAccess>> {
    let [jira, wiki] = WEB_SERVICES;
    let (jira_access, wiki_access) = tokio::try_join!(web_access(ctx, jira), web_access(ctx, wiki))?;
    Ok([(jira, jira_access), (wiki, wiki_access)]
        .into_iter()
        .filter_map(|(service, access)| access.map(|access| (service, access)))
        .collect())
}

async fn web_access(ctx: &AppContext, service: Service) -> Result<Option<WebAccess>> {
    if ctx.secret(service, Secret::Session)?.is_some() {
        return Ok(Some(WebAccess::Session));
    }
    let Ok(svc) = ctx.context(service) else { return Ok(None) };
    let response = svc
        .http
        .get(format!("{}{}", svc.base_url, probe_path(service)))
        .bearer_auth(svc.token)
        .timeout(WEB_STATUS_TIMEOUT)
        .send()
        .await;
    let access = match response {
        Ok(response) if confirms_login_required(&response, &svc.base_url) => WebAccess::LoginRequired,
        Ok(response) if response.status().is_success() => WebAccess::Token,
        _ => WebAccess::Unavailable,
    };
    Ok(Some(access))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceSettings {
    pub service: Service,
    pub label: String,
    pub base_url: String,
    pub has_token: bool,
    pub supports_web_login: bool,
    pub web_username: String,
    pub has_web_password: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub proxy: String,
    pub services: Vec<ServiceSettings>,
    pub weekly_page_id: String,
    pub weekly_person_name: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsInput {
    #[serde(default)]
    pub proxy: String,
    #[serde(default)]
    pub base_urls: HashMap<Service, String>,
    #[serde(default)]
    pub tokens: HashMap<Service, String>,
    #[serde(default)]
    pub weekly_page: String,
    #[serde(default)]
    pub weekly_person_name: String,
    #[serde(default)]
    pub web_accounts: HashMap<Service, WebAccountInput>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebAccountInput {
    pub username: String,
    pub password: String,
}

pub fn get_settings(ctx: &AppContext) -> Result<Settings> {
    let config = ctx.config();
    let services = Service::ALL
        .into_iter()
        .map(|service| {
            Ok(ServiceSettings {
                service,
                label: service.label().into(),
                base_url: config.endpoint(service).base_url.clone(),
                has_token: ctx.secret(service, Secret::Token)?.is_some(),
                supports_web_login: WEB_SERVICES.contains(&service),
                web_username: ctx.secret(service, Secret::WebUsername)?.unwrap_or_default(),
                has_web_password: ctx.secret(service, Secret::WebPassword)?.is_some(),
            })
        })
        .collect::<Result<_>>()?;
    Ok(Settings {
        proxy: config.proxy.unwrap_or_default(),
        services,
        weekly_page_id: config.weekly.page_id,
        weekly_person_name: config.weekly.person_name,
    })
}

pub fn save_settings(ctx: &AppContext, input: SettingsInput) -> Result<Settings> {
    let prev = ctx.config();
    let mut config = prev.clone();
    let proxy = input.proxy.trim();
    config.proxy = (!proxy.is_empty()).then(|| proxy.to_string());
    let mut rebound_services = Vec::new();
    for (service, url) in &input.base_urls {
        let normalized = normalize_base_url(url)?;
        let prev_base = prev.endpoint(*service).base_url.as_str();
        if !prev_base.is_empty() && prev_base != normalized {
            rebound_services.push(*service);
        }
        config.endpoint_mut(*service).base_url = normalized;
    }
    let weekly_page = input.weekly_page.trim();
    config.weekly.page_id = if weekly_page.is_empty() {
        String::new()
    } else {
        parse_page_id(weekly_page).ok_or_else(|| Error::InvalidUrl(weekly_page.to_string()))?
    };
    config.weekly.person_name = input.weekly_person_name.trim().to_string();

    // 先校验代理配置可正常构建客户端，避免在校验失败时误删凭据或落盘坏配置
    if prev.proxy != config.proxy || config.proxy.is_some() {
        seevon_core::http::build_client(config.proxy.as_deref())?;
        seevon_core::http::build_transfer_client(config.proxy.as_deref())?;
    }

    // 切换实例地址前先停用旧会话与未显式替换的旧凭据，防止后台保活或后续请求向新地址发送旧凭据
    for service in &rebound_services {
        let had_session = ctx.secret(*service, Secret::Session)?.is_some();
        ctx.delete_secret(*service, Secret::Session)?;
        if had_session {
            ctx.emit(crate::context::SESSION_EVENT, service);
        }
        let has_new_token = input
            .tokens
            .get(service)
            .is_some_and(|t| !t.trim().is_empty());
        if !has_new_token {
            ctx.delete_secret(*service, Secret::Token)?;
        }
        let has_new_web = input
            .web_accounts
            .get(service)
            .is_some_and(|a| !a.username.trim().is_empty());
        if !has_new_web {
            ctx.delete_secret(*service, Secret::WebUsername)?;
            ctx.delete_secret(*service, Secret::WebPassword)?;
        }
        if *service == Service::Gitlab {
            ctx.gl_project_names.lock().unwrap().clear();
        }
    }

    ctx.update_config(config)?;

    for (service, token) in &input.tokens {
        let token = token.trim();
        if !token.is_empty() {
            ctx.set_secret(*service, Secret::Token, token)?;
        }
    }

    for (service, account) in &input.web_accounts {
        if !WEB_SERVICES.contains(service) {
            continue;
        }
        let username = account.username.trim();
        if username.is_empty() {
            ctx.delete_secret(*service, Secret::WebUsername)?;
            ctx.delete_secret(*service, Secret::WebPassword)?;
            continue;
        }
        ctx.set_secret(*service, Secret::WebUsername, username)?;
        if !account.password.is_empty() {
            ctx.set_secret(*service, Secret::WebPassword, &account.password)?;
        }
    }
    get_settings(ctx)
}

pub fn clear_token(ctx: &AppContext, service: Service) -> Result<Settings> {
    ctx.delete_secret(service, Secret::Token)?;
    let had_session = ctx.secret(service, Secret::Session)?.is_some();
    ctx.delete_secret(service, Secret::Session)?;
    if had_session {
        ctx.emit(crate::context::SESSION_EVENT, &service);
    }
    if service == Service::Gitlab {
        ctx.gl_project_names.lock().unwrap().clear();
    }
    get_settings(ctx)
}

pub async fn test_connection(ctx: &AppContext, service: Service) -> Result<ConnectionInfo> {
    match service {
        Service::Jira => ctx.jira()?.connection_info().await,
        Service::Confluence => ctx.confluence()?.connection_info().await,
        Service::Gitlab => ctx.gitlab()?.connection_info().await,
    }
}

pub fn get_mcp_settings(ctx: &AppContext) -> McpAccessConfig {
    ctx.config().mcp
}

pub fn save_mcp_settings(ctx: &AppContext, mut mcp: McpAccessConfig) -> Result<McpAccessConfig> {
    mcp.allow_write_services.sort_by_key(|s| s.key());
    mcp.allow_write_services.dedup();
    mcp.enabled_toolsets = mcp
        .enabled_toolsets
        .into_iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    mcp.enabled_toolsets.dedup();
    let mut cfg = ctx.config();
    cfg.mcp = mcp.clone();
    ctx.update_config(cfg)?;
    Ok(mcp)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceHealth {
    pub service: Service,
    pub label: String,
    pub configured: bool,
    pub has_token: bool,
    pub connected: bool,
    pub info: Option<ConnectionInfo>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DoctorReport {
    pub config_dir: String,
    pub data_dir: String,
    pub cache_dir: String,
    pub device_id: String,
    pub active_todos: usize,
    pub active_tasks: usize,
    pub jira_indexed_issues: u64,
    pub wiki_indexed_pages: u64,
    pub mcp_policy: McpAccessConfig,
    pub services: Vec<ServiceHealth>,
}

pub async fn doctor_report(ctx: &AppContext, probe_network: bool) -> Result<DoctorReport> {
    let cfg = ctx.config();
    let (active_todos, active_tasks) = ctx
        .run_ws(|ws| {
            let todos = ws.todos()?.into_iter().filter(|t| !t.done).count();
            let tasks = ws.list_tasks()?.len();
            Ok((todos, tasks))
        })
        .await?;
    let jira_indexed_issues = ctx.run_issue_index(|i| i.stats().map(|s| s.count)).await.unwrap_or(0);
    let wiki_indexed_pages = ctx.run_wiki_index(|i| i.stats().map(|s| s.count)).await.unwrap_or(0);

    let mut services = Vec::new();
    for svc in Service::ALL {
        let configured = cfg.base_url(svc).is_ok();
        let has_token = ctx.secret(svc, Secret::Token).ok().flatten().is_some();
        let (connected, info, error) = if probe_network && configured && has_token {
            match test_connection(ctx, svc).await {
                Ok(info) => (true, Some(info), None),
                Err(e) => (false, None, Some(e.to_string())),
            }
        } else {
            (false, None, None)
        };
        services.push(ServiceHealth {
            service: svc,
            label: svc.label().into(),
            configured,
            has_token,
            connected,
            info,
            error,
        });
    }

    Ok(DoctorReport {
        config_dir: ctx.paths.config_dir.to_string_lossy().into_owned(),
        data_dir: ctx.paths.data_dir.to_string_lossy().into_owned(),
        cache_dir: ctx.paths.cache_dir.to_string_lossy().into_owned(),
        device_id: ctx.workspace.device_id().to_string(),
        active_todos,
        active_tasks,
        jira_indexed_issues,
        wiki_indexed_pages,
        mcp_policy: cfg.mcp,
        services,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::NoopEventSink;
    use crate::policy::CallerInfo;
    use crate::rpc;
    use seevon_core::AppPaths;
    use seevon_core::secrets::Store;
    use seevon_workspace::AssignedWikiTask;
    use serde_json::json;
    use std::sync::Arc;

    #[tokio::test]
    async fn invalid_proxy_does_not_corrupt_persisted_config_or_block_restart() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::from_home(dir.path());
        let ctx = AppContext::open(
            paths.clone(),
            Store::File(paths.dev_credentials_file()),
            Arc::new(NoopEventSink),
            false,
        )
        .unwrap();

        save_settings(
            &ctx,
            SettingsInput {
                proxy: "http://127.0.0.1:7890".into(),
                ..Default::default()
            },
        )
        .unwrap();

        let err = save_settings(
            &ctx,
            SettingsInput {
                proxy: "not-a-valid-proxy://".into(),
                ..Default::default()
            },
        );
        assert!(err.is_err(), "无效代理必须报错拒绝");
        assert_eq!(ctx.config().proxy.as_deref(), Some("http://127.0.0.1:7890"));

        // 模拟重启重新加载磁盘配置并执行离线 doctor，均应正常成功
        let restarted = AppContext::open(
            paths.clone(),
            Store::File(paths.dev_credentials_file()),
            Arc::new(NoopEventSink),
            false,
        )
        .unwrap();
        assert_eq!(restarted.config().proxy.as_deref(), Some("http://127.0.0.1:7890"));
        assert!(doctor_report(&restarted, false).await.is_ok());
    }

    #[test]
    fn switching_service_url_clears_old_credentials_and_isolates_scoped_cache() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::from_home(dir.path());
        let ctx = AppContext::open(
            paths.clone(),
            Store::File(paths.dev_credentials_file()),
            Arc::new(NoopEventSink),
            false,
        )
        .unwrap();

        let mut base_urls = HashMap::new();
        base_urls.insert(Service::Jira, "https://jira-a.example.com".into());
        let mut tokens = HashMap::new();
        tokens.insert(Service::Jira, "pat-instance-a".into());
        save_settings(
            &ctx,
            SettingsInput {
                base_urls,
                tokens,
                ..Default::default()
            },
        )
        .unwrap();
        ctx.set_secret(Service::Jira, Secret::Session, "JSESSIONID=instance-a")
            .unwrap();
        ctx.cache_put(Service::Jira, "jira:search:project = DEMO", &vec!["A-1"]);
        assert_eq!(
            ctx.cache_get::<Vec<String>>(Service::Jira, "jira:search:project = DEMO"),
            Some(vec!["A-1".into()])
        );

        // 切换至新企业实例且留空 Token：旧 Token、旧网页会话及旧实例缓存视图均不得带入新实例
        let mut next_urls = HashMap::new();
        next_urls.insert(Service::Jira, "https://jira-b.example.com".into());
        let updated = save_settings(
            &ctx,
            SettingsInput {
                base_urls: next_urls,
                ..Default::default()
            },
        )
        .unwrap();
        let jira_view = updated.services.iter().find(|s| s.service == Service::Jira).unwrap();
        assert!(!jira_view.has_token);
        assert!(ctx.secret(Service::Jira, Secret::Token).unwrap().is_none());
        assert!(ctx.secret(Service::Jira, Secret::Session).unwrap().is_none());
        assert!(
            ctx.cache_get::<Vec<String>>(Service::Jira, "jira:search:project = DEMO")
                .is_none()
        );

        // 为新实例绑定新账号后，仍不会命中旧实例缓存
        ctx.set_secret(Service::Jira, Secret::Token, "pat-instance-b").unwrap();
        assert!(
            ctx.cache_get::<Vec<String>>(Service::Jira, "jira:search:project = DEMO")
                .is_none()
        );
    }

    #[tokio::test]
    async fn mcp_completing_wiki_inline_todo_requires_confluence_write_permission() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::from_home(dir.path());
        let ctx = AppContext::open(
            paths.clone(),
            Store::File(paths.dev_credentials_file()),
            Arc::new(NoopEventSink),
            false,
        )
        .unwrap();

        // 普通本地待办：仅开放本地写权限时可正常完成
        let local_todo = ctx
            .workspace
            .save_todo(seevon_workspace::TodoInput {
                title: "普通本地待办".into(),
                ..Default::default()
            })
            .unwrap();
        let mcp_default = CallerInfo::mcp("test-agent", None);
        let ok = rpc::dispatch(
            &ctx,
            &mcp_default,
            "ws_set_todo_done",
            json!({ "id": local_todo.id, "done": true }),
        )
        .await;
        assert!(ok.is_ok());

        // 来自 Wiki 的内联待办：未授权 Confluence 外部写时必须在发起任何远端请求前拦截并记录 L2_WIKI_WRITE 拒绝审计
        ctx.workspace
            .sync_wiki_todos(&[AssignedWikiTask {
                page_id: "42".into(),
                page_title: "发布检查单".into(),
                task_id: "7".into(),
                text: "核对数据库备份".into(),
                due: None,
            }])
            .unwrap();
        let denied = rpc::dispatch(
            &ctx,
            &mcp_default,
            "ws_set_todo_done",
            json!({ "id": "wiki-42-7", "done": true }),
        )
        .await;
        assert!(matches!(denied, Err(Error::PolicyDenied(_))));
        let logs = ctx.workspace.list_audit_logs(5).unwrap();
        assert_eq!(logs[0].risk_level, "L2_WIKI_WRITE");
        assert!(!logs[0].allowed);
        assert!(!ctx.workspace.todo("wiki-42-7").unwrap().unwrap().done);
    }
}
