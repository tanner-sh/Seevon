//! 应用运行态上下文（无 Tauri 依赖）：统一管理配置、凭据链、安全 HTTP 客户端、SQLite 工作空间、本机全文索引库与事件汇。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};

use reqwest::{Response, StatusCode};
use seevon_confluence::ConfluenceClient;
use seevon_confluence::index::{WikiIndex, WikiSyncProgress};
use seevon_core::cache::Cache;
use seevon_core::secrets::{self, Secret, Store};
use seevon_core::{AppConfig, AppPaths, Error, Result, Service, http};
use seevon_gitlab::GitlabClient;
use seevon_jira::JiraClient;
use seevon_jira::index::{IssueIndex, SyncProgress};
use seevon_workspace::{SyncReport, Workspace};
use serde::Serialize;
use serde_json::Value;
use tokio::sync::Notify;

pub const SESSION_EVENT: &str = "web-session";
pub const ATTENTION_EVENT: &str = "attention-changed";
pub const TASKS_EVENT: &str = "tasks-changed";
pub const TASK_STREAM_EVENT: &str = "task-event-stream";
pub const WORKSPACE_SYNCED_EVENT: &str = "workspace-synced";
pub const JIRA_INDEX_EVENT: &str = "jira-index-changed";
pub const WIKI_INDEX_EVENT: &str = "wiki-index-changed";
pub const WIKI_PAGE_CHANGED_EVENT: &str = "wiki-page-changed";
pub const TRANSFER_PROGRESS_EVENT: &str = "transfer-progress";
pub const SETTINGS_CHANGED_EVENT: &str = "settings-changed";
pub const ACTIVITY_CHANGED_EVENT: &str = "activity-changed";
pub const JIRA_ISSUE_CHANGED_EVENT: &str = "seevon-jira-issue-changed";
pub const WEBHOOKS_CHANGED_EVENT: &str = "webhooks-changed";

/// 事件发布端口：桌面端实现为 `AppHandle::emit`，独立 CLI/MCP 实现为空操作，未来服务端实现为 SSE 广播。
pub trait EventSink: Send + Sync {
    fn emit(&self, event: &str, payload: Value);
}

pub struct NoopEventSink;

impl EventSink for NoopEventSink {
    fn emit(&self, _event: &str, _payload: Value) {}
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JiraSyncState {
    pub running: bool,
    pub progress: Option<SyncProgress>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WikiSyncState {
    pub running: bool,
    pub progress: Option<WikiSyncProgress>,
    pub error: Option<String>,
}

/// 为外部 Agent / 独立 CLI 提供的双步无损 Wiki 编辑缓存会话（按 Profile 与实例隔离）。
#[derive(Debug, Clone, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CachedWikiEdit {
    #[serde(default)]
    pub base_url: String,
    pub page_id: String,
    pub title: String,
    pub space_key: String,
    pub base_version: u64,
    pub fragments: Vec<String>,
    pub created_at_ms: i64,
}

struct Inner {
    config: AppConfig,
    http: reqwest::Client,
    transfer_http: reqwest::Client,
    secrets: Option<HashMap<String, String>>,
}

/// 固定在请求发起时刻的缓存身份分区快照，防止异步慢响应在账号/实例切换后串写到新分区。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CacheScope(Option<String>);

impl CacheScope {
    pub fn is_active(&self) -> bool {
        self.0.is_some()
    }

    pub fn id(&self) -> Option<&str> {
        self.0.as_deref()
    }

    fn full_key(&self, key: &str) -> Option<String> {
        self.0.as_ref().map(|prefix| format!("{prefix}:{key}"))
    }

    pub fn get<T: serde::de::DeserializeOwned>(&self, cache: &Cache, key: &str) -> Option<T> {
        let scoped = self.full_key(key)?;
        cache.get(&scoped)
    }

    pub fn put<T: Serialize>(&self, cache: &Cache, key: &str, value: &T) {
        if let Some(scoped) = self.full_key(key) {
            cache.put(&scoped, value);
        }
    }
}

pub struct ServiceContext {
    pub http: reqwest::Client,
    pub transfer_http: reqwest::Client,
    pub base_url: String,
    pub token: String,
    pub session_cookie: Option<String>,
}

pub struct AppContext {
    pub paths: AppPaths,
    pub cache: Cache,
    pub workspace: Arc<Workspace>,
    pub issue_index: Arc<IssueIndex>,
    pub wiki_index: Arc<WikiIndex>,
    events: Arc<dyn EventSink>,
    store: RwLock<Store>,
    inner: RwLock<Inner>,
    jira_user: RwLock<Option<(String, String)>>,
    jira_user_lock: tokio::sync::Mutex<()>,
    wiki_user: RwLock<Option<(String, (String, String))>>,
    wiki_user_lock: tokio::sync::Mutex<()>,
    pub(crate) activity_poll_lock: tokio::sync::Mutex<()>,
    pub(crate) activity_lock: tokio::sync::Mutex<()>,
    pub(crate) webhook_poll_lock: tokio::sync::Mutex<()>,
    pub(crate) webhook_dispatch_lock: tokio::sync::Mutex<()>,
    pub(crate) webhook_wake: Notify,
    pub(crate) last_ws_sync: Mutex<Option<std::result::Result<SyncReport, String>>>,
    pub(crate) jira_sync_state: Mutex<JiraSyncState>,
    pub(crate) jira_wake: Notify,
    pub(crate) wiki_sync_state: Mutex<WikiSyncState>,
    pub(crate) wiki_wake: Notify,
    pub(crate) gl_project_names: Mutex<HashMap<u64, String>>,
    pub(crate) wiki_edit_tokens: Mutex<HashMap<String, CachedWikiEdit>>,
    #[cfg(feature = "intelligence")]
    task_event_bus: tokio::sync::broadcast::Sender<seevon_domain::TaskEventEnvelope>,
    #[cfg(feature = "intelligence")]
    intelligence: std::sync::OnceLock<Arc<crate::intelligence::IntelligenceRuntime>>,
    #[cfg(feature = "intelligence")]
    daemon_host: std::sync::atomic::AtomicBool,
    #[cfg(feature = "intelligence")]
    external_daemon_online: std::sync::atomic::AtomicBool,
}

impl AppContext {
    pub fn open(
        paths: AppPaths,
        store: Store,
        events: Arc<dyn EventSink>,
        apply_env_overrides: bool,
    ) -> Result<Arc<Self>> {
        let mut config = AppConfig::load(&paths.config_file())?;
        if apply_env_overrides {
            config = config.with_env_overrides();
        }
        let http = http::build_client(config.proxy.as_deref())?;
        let transfer_http = http::build_transfer_client(config.proxy.as_deref())?;
        #[cfg(feature = "intelligence")]
        let (task_event_bus, _) = tokio::sync::broadcast::channel(1024);
        Ok(Arc::new(Self {
            cache: Cache::new(paths.cache_dir.clone()),
            workspace: Arc::new(Workspace::open(&paths.workspace_db())?),
            issue_index: Arc::new(IssueIndex::open(&paths.jira_index_db())?),
            wiki_index: Arc::new(WikiIndex::open(&paths.wiki_index_db())?),
            paths,
            events,
            store: RwLock::new(store),
            inner: RwLock::new(Inner {
                config,
                http,
                transfer_http,
                secrets: None,
            }),
            jira_user: RwLock::new(None),
            jira_user_lock: tokio::sync::Mutex::new(()),
            wiki_user: RwLock::new(None),
            wiki_user_lock: tokio::sync::Mutex::new(()),
            activity_poll_lock: tokio::sync::Mutex::new(()),
            activity_lock: tokio::sync::Mutex::new(()),
            webhook_poll_lock: tokio::sync::Mutex::new(()),
            webhook_dispatch_lock: tokio::sync::Mutex::new(()),
            webhook_wake: Notify::new(),
            last_ws_sync: Mutex::new(None),
            jira_sync_state: Mutex::new(JiraSyncState::default()),
            jira_wake: Notify::new(),
            wiki_sync_state: Mutex::new(WikiSyncState::default()),
            wiki_wake: Notify::new(),
            gl_project_names: Mutex::new(HashMap::new()),
            wiki_edit_tokens: Mutex::new(HashMap::new()),
            #[cfg(feature = "intelligence")]
            task_event_bus,
            #[cfg(feature = "intelligence")]
            intelligence: std::sync::OnceLock::new(),
            #[cfg(feature = "intelligence")]
            daemon_host: std::sync::atomic::AtomicBool::new(false),
            #[cfg(feature = "intelligence")]
            external_daemon_online: std::sync::atomic::AtomicBool::new(false),
        }))
    }

    /// 独立进程（CLI / MCP 直连模式）启动入口。
    pub fn open_standalone(profile: Option<&str>) -> Result<Arc<Self>> {
        let paths = AppPaths::resolve(profile)?;
        let store = Store::default_for(&paths.config_dir);
        Self::open(paths, store, Arc::new(NoopEventSink), true)
    }

    pub fn emit<T: Serialize>(&self, event: &str, payload: &T) {
        if let Ok(value) = serde_json::to_value(payload) {
            self.events.emit(event, value);
        }
    }

    pub fn emit_empty(&self, event: &str) {
        self.events.emit(event, Value::Null);
    }

    #[cfg(feature = "intelligence")]
    pub fn mark_as_daemon_host(&self) {
        self.daemon_host
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    #[cfg(feature = "intelligence")]
    pub fn is_daemon_host(&self) -> bool {
        self.daemon_host.load(std::sync::atomic::Ordering::SeqCst)
    }

    #[cfg(feature = "intelligence")]
    pub fn set_external_daemon_online(&self, online: bool) {
        self.external_daemon_online
            .store(online, std::sync::atomic::Ordering::SeqCst);
    }

    #[cfg(feature = "intelligence")]
    pub fn is_external_daemon_online(&self) -> bool {
        self.external_daemon_online
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    #[cfg(feature = "intelligence")]
    pub fn subscribe_task_events(
        &self,
    ) -> tokio::sync::broadcast::Receiver<seevon_domain::TaskEventEnvelope> {
        self.task_event_bus.subscribe()
    }

    #[cfg(feature = "intelligence")]
    pub fn publish_task_events(&self, envelopes: &[seevon_domain::TaskEventEnvelope]) {
        if envelopes.is_empty() {
            return;
        }
        let mut has_lifecycle_change = false;
        for env in envelopes {
            if !matches!(
                env.event_type.as_str(),
                "agent.delta" | "agent.message.delta" | "agent.usage.updated"
            ) {
                has_lifecycle_change = true;
            }
            let _ = self.task_event_bus.send(env.clone());
            self.emit(TASK_STREAM_EVENT, env);
        }
        if has_lifecycle_change {
            self.emit(TASKS_EVENT, &envelopes[0].task_id);
            self.emit_empty(ATTENTION_EVENT);
        }
    }

    #[cfg(feature = "intelligence")]
    pub fn intelligence(self: &Arc<Self>) -> Arc<crate::intelligence::IntelligenceRuntime> {
        self.intelligence
            .get_or_init(|| crate::intelligence::IntelligenceRuntime::new(Arc::downgrade(self)))
            .clone()
    }

    pub async fn jira_wake_notified(&self) {
        self.jira_wake.notified().await;
    }

    pub async fn wiki_wake_notified(&self) {
        self.wiki_wake.notified().await;
    }

    pub fn config(&self) -> AppConfig {
        self.inner.read().unwrap().config.clone()
    }

    pub fn http(&self) -> reqwest::Client {
        self.inner.read().unwrap().http.clone()
    }

    pub fn transfer_http(&self) -> reqwest::Client {
        self.inner.read().unwrap().transfer_http.clone()
    }

    pub fn update_config(&self, config: AppConfig) -> Result<()> {
        let mut inner = self.inner.write().unwrap();
        let rebuilt = if inner.config.proxy != config.proxy || config.proxy.is_some() {
            Some((
                http::build_client(config.proxy.as_deref())?,
                http::build_transfer_client(config.proxy.as_deref())?,
            ))
        } else {
            None
        };
        config.save(&self.paths.config_file())?;
        if let Some((http, transfer_http)) = rebuilt {
            inner.http = http;
            inner.transfer_http = transfer_http;
        }
        inner.config = config;
        Ok(())
    }

    /// 在同一把写锁快照内原子校验并更新配置与凭据，杜绝切换实例期间读到“新地址+旧凭据”的中间态。
    pub fn update_config_and_secrets(
        &self,
        mutate: impl FnOnce(&AppConfig, &mut HashMap<String, String>) -> Result<AppConfig>,
    ) -> Result<Vec<Service>> {
        let mut inner = self.inner.write().unwrap();
        let old_secrets = match &inner.secrets {
            Some(s) => s.clone(),
            None => self.store.read().unwrap().load()?,
        };
        let mut next_secrets = old_secrets.clone();
        let next_config = mutate(&inner.config, &mut next_secrets)?;
        let rebuilt = if inner.config.proxy != next_config.proxy || next_config.proxy.is_some() {
            Some((
                http::build_client(next_config.proxy.as_deref())?,
                http::build_transfer_client(next_config.proxy.as_deref())?,
            ))
        } else {
            None
        };

        let mut cleared_sessions = Vec::new();
        for svc in Service::ALL {
            let skey = secrets::key(svc, Secret::Session);
            if old_secrets.contains_key(&skey) && !next_secrets.contains_key(&skey) {
                cleared_sessions.push(svc);
            }
        }

        if next_secrets != old_secrets {
            self.store.read().unwrap().save(&next_secrets)?;
        }
        next_config.save(&self.paths.config_file())?;

        if let Some((http, transfer_http)) = rebuilt {
            inner.http = http;
            inner.transfer_http = transfer_http;
        }
        inner.secrets = Some(next_secrets);
        inner.config = next_config;
        drop(inner);

        for svc in &cleared_sessions {
            self.emit(SESSION_EVENT, svc);
        }
        Ok(cleared_sessions)
    }

    fn ensure_secrets_loaded(&self) -> Result<()> {
        if self.inner.read().unwrap().secrets.is_some() {
            return Ok(());
        }
        let loaded = self.store.read().unwrap().load()?;
        let mut inner = self.inner.write().unwrap();
        if inner.secrets.is_none() {
            inner.secrets = Some(loaded);
        }
        Ok(())
    }

    /// 捕获当前时刻指定连接器的缓存分区身份（基于同一快照下的 `base_url` 与 `token`）。
    pub fn cache_scope(&self, service: Service) -> CacheScope {
        if self.ensure_secrets_loaded().is_err() {
            return CacheScope(None);
        }
        let inner = self.inner.read().unwrap();
        let base = inner.config.endpoint(service).base_url.as_str();
        if base.is_empty() {
            return CacheScope(None);
        }
        let token = secrets::env_secret(service, Secret::Token).or_else(|| {
            inner
                .secrets
                .as_ref()
                .and_then(|s| s.get(&secrets::key(service, Secret::Token)).cloned())
        });
        let Some(token) = token.filter(|t| !t.is_empty()) else {
            return CacheScope(None);
        };
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (base, token.as_str()).hash(&mut hasher);
        CacheScope(Some(format!("{}:{:016x}", service.key(), hasher.finish())))
    }

    pub fn cache_get<T: serde::de::DeserializeOwned>(
        &self,
        service: Service,
        key: &str,
    ) -> Option<T> {
        self.cache_scope(service).get(&self.cache, key)
    }

    pub fn cache_put<T: Serialize>(&self, service: Service, key: &str, value: &T) {
        self.cache_scope(service).put(&self.cache, key, value);
    }

    fn secrets(&self) -> Result<HashMap<String, String>> {
        self.ensure_secrets_loaded()?;
        Ok(self
            .inner
            .read()
            .unwrap()
            .secrets
            .clone()
            .unwrap_or_default())
    }

    fn update_secrets(
        &self,
        change: impl FnOnce(&mut HashMap<String, String>) -> bool,
    ) -> Result<bool> {
        let mut inner = self.inner.write().unwrap();
        let store_snapshot = self.store.read().unwrap().clone();
        let mut secrets = match &inner.secrets {
            Some(secrets) => secrets.clone(),
            None => store_snapshot.load()?,
        };
        if !change(&mut secrets) {
            return Ok(false);
        }
        store_snapshot.save(&secrets)?;
        inner.secrets = Some(secrets);
        Ok(true)
    }

    pub fn secret(&self, service: Service, kind: Secret) -> Result<Option<String>> {
        if let Some(from_env) = secrets::env_secret(service, kind) {
            return Ok(Some(from_env));
        }
        Ok(self.secrets()?.get(&secrets::key(service, kind)).cloned())
    }

    pub fn set_secret(&self, service: Service, kind: Secret, value: &str) -> Result<()> {
        self.update_secrets(|s| {
            s.insert(secrets::key(service, kind), value.to_string());
            true
        })
        .map(|_| ())
    }

    pub fn delete_secret(&self, service: Service, kind: Secret) -> Result<()> {
        self.update_secrets(|s| s.remove(&secrets::key(service, kind)).is_some())
            .map(|_| ())
    }

    pub fn agent_secret(&self, profile_id: &str) -> Result<Option<String>> {
        self.store.read().unwrap().get_agent_secret(profile_id)
    }

    pub fn has_agent_secret(&self, profile_id: &str) -> Result<bool> {
        self.store.read().unwrap().has_agent_secret(profile_id)
    }

    pub fn set_agent_secret(&self, profile_id: &str, secret: &str) -> Result<()> {
        self.store
            .read()
            .unwrap()
            .set_agent_secret(profile_id, secret)
    }

    pub fn delete_agent_secret(&self, profile_id: &str) -> Result<()> {
        self.store.read().unwrap().delete_agent_secret(profile_id)
    }

    pub fn webhook_secrets(&self, endpoint_id: &str) -> Result<secrets::WebhookEndpointSecrets> {
        self.store.read().unwrap().get_webhook_secrets(endpoint_id)
    }

    pub fn set_webhook_secrets(
        &self,
        endpoint_id: &str,
        secrets: &secrets::WebhookEndpointSecrets,
    ) -> Result<()> {
        self.store
            .read()
            .unwrap()
            .set_webhook_secrets(endpoint_id, secrets)
    }

    pub fn delete_webhook_secrets(&self, endpoint_id: &str) -> Result<()> {
        self.store
            .read()
            .unwrap()
            .delete_webhook_secrets(endpoint_id)
    }

    /// 将当前连接器、Agent 与 Webhook 凭据平滑固化到本机私有 `0600` 文件存储（`<config_dir>/credentials.json`），
    /// 供无 Apple Developer `TeamIdentifier` 的本地自签构建彻底消除重编译后的钥匙串 `cdhash` Partition ID 弹窗。
    pub fn migrate_secrets_to_local_files(&self) -> Result<Value> {
        let target = self.paths.config_dir.join("credentials.json");
        if target.is_file() {
            *self.store.write().unwrap() = Store::File(target.clone());
            return Ok(serde_json::json!({
                "ok": true,
                "path": target,
                "created": false,
                "migratedCount": 0,
            }));
        }

        let all_secrets = self.secrets().unwrap_or_default();
        let creds: HashMap<String, String> = all_secrets
            .into_iter()
            .filter(|(k, _)| !secrets::is_session_key(k))
            .collect();
        let migrated_count = creds.len();
        secrets::write_private_atomic(&target, &serde_json::to_string(&creds)?)?;

        let file_store = Store::File(target.clone());
        if let Ok(endpoints) = self.workspace.list_webhook_endpoints() {
            for ep in endpoints {
                if let Ok(sec) = self.webhook_secrets(&ep.id)
                    && !sec.is_empty()
                {
                    let _ = file_store.set_webhook_secrets(&ep.id, &sec);
                }
            }
        }
        #[cfg(feature = "intelligence")]
        if let Ok(profiles) = self.workspace.list_agent_profiles() {
            for ap in profiles {
                if let Ok(Some(sec)) = self.agent_secret(&ap.id) {
                    let _ = file_store.set_agent_secret(&ap.id, &sec);
                }
            }
        }

        *self.store.write().unwrap() = file_store;
        Ok(serde_json::json!({
            "ok": true,
            "path": target,
            "created": true,
            "migratedCount": migrated_count,
        }))
    }

    pub fn replace_web_session(
        &self,
        service: Service,
        previous: &str,
        next: Option<&str>,
    ) -> Result<()> {
        let current_base = self.config().endpoint(service).base_url.clone();
        self.replace_web_session_for_base(service, &current_base, previous, next)
    }

    /// 仅当目标服务的实例地址仍等于 `expected_base` 且当前会话仍为 `previous` 时，原子写回或清除会话。
    pub fn replace_web_session_for_base(
        &self,
        service: Service,
        expected_base: &str,
        previous: &str,
        next: Option<&str>,
    ) -> Result<()> {
        let key = secrets::key(service, Secret::Session);
        let mut inner = self.inner.write().unwrap();
        if inner.config.endpoint(service).base_url != expected_base {
            return Ok(());
        }
        let store_snapshot = self.store.read().unwrap().clone();
        let mut secrets = match &inner.secrets {
            Some(s) => s.clone(),
            None => store_snapshot.load()?,
        };
        if secrets.get(&key).map(String::as_str) != Some(previous) {
            inner.secrets = Some(secrets);
            return Ok(());
        }
        if let Some(cookie) = next {
            secrets.insert(key, cookie.to_string());
        } else {
            secrets.remove(&key);
        }
        store_snapshot.save(&secrets)?;
        inner.secrets = Some(secrets);
        drop(inner);
        if next.is_none() {
            self.emit(SESSION_EVENT, &service);
        }
        Ok(())
    }

    /// 仅当目标服务的实例地址仍等于 `expected_base` 时写入新捕获的网页会话（防过期登录窗口串写）。
    pub fn set_web_session_for_base(
        &self,
        service: Service,
        expected_base: &str,
        cookie: &str,
    ) -> Result<bool> {
        let mut inner = self.inner.write().unwrap();
        if inner.config.endpoint(service).base_url != expected_base {
            return Ok(false);
        }
        let store_snapshot = self.store.read().unwrap().clone();
        let mut secrets = match &inner.secrets {
            Some(s) => s.clone(),
            None => store_snapshot.load()?,
        };
        secrets.insert(secrets::key(service, Secret::Session), cookie.to_string());
        store_snapshot.save(&secrets)?;
        inner.secrets = Some(secrets);
        Ok(true)
    }

    /// 在同一读锁快照内读取会话保活所需的 `(http, base_url, session_cookie)`。
    pub fn session_probe_snapshot(
        &self,
        service: Service,
    ) -> Result<Option<(reqwest::Client, String, String)>> {
        self.ensure_secrets_loaded()?;
        let inner = self.inner.read().unwrap();
        let base = inner.config.endpoint(service).base_url.clone();
        if base.is_empty() {
            return Ok(None);
        }
        let cookie = inner
            .secrets
            .as_ref()
            .and_then(|s| s.get(&secrets::key(service, Secret::Session)).cloned());
        Ok(cookie.map(|c| (inner.http.clone(), base, c)))
    }

    pub fn context(&self, service: Service) -> Result<ServiceContext> {
        self.ensure_secrets_loaded()?;
        let inner = self.inner.read().unwrap();
        let base_url = inner.config.base_url(service)?.to_string();
        let token = secrets::env_secret(service, Secret::Token)
            .or_else(|| {
                inner
                    .secrets
                    .as_ref()
                    .and_then(|s| s.get(&secrets::key(service, Secret::Token)).cloned())
            })
            .filter(|t| !t.is_empty())
            .ok_or(Error::MissingToken(service))?;
        let session_cookie = inner
            .secrets
            .as_ref()
            .and_then(|s| s.get(&secrets::key(service, Secret::Session)).cloned());
        Ok(ServiceContext {
            http: inner.http.clone(),
            transfer_http: inner.transfer_http.clone(),
            base_url,
            token,
            session_cookie,
        })
    }

    pub fn jira(&self) -> Result<JiraClient> {
        let ctx = self.context(Service::Jira)?;
        Ok(JiraClient::new(ctx.http, ctx.base_url, ctx.token))
    }

    pub fn jira_transfer(&self) -> Result<JiraClient> {
        let ctx = self.context(Service::Jira)?;
        Ok(JiraClient::new(
            self.transfer_http(),
            ctx.base_url,
            ctx.token,
        ))
    }

    pub async fn jira_username(&self) -> Result<String> {
        let ctx = self.context(Service::Jira)?;
        let fingerprint = format!("{}|{}", ctx.base_url, ctx.token);
        if let Some((_, name)) = self
            .jira_user
            .read()
            .unwrap()
            .as_ref()
            .filter(|(fp, _)| *fp == fingerprint)
        {
            return Ok(name.clone());
        }
        let _guard = self.jira_user_lock.lock().await;
        if let Some((_, name)) = self
            .jira_user
            .read()
            .unwrap()
            .as_ref()
            .filter(|(fp, _)| *fp == fingerprint)
        {
            return Ok(name.clone());
        }
        let name = JiraClient::new(ctx.http, ctx.base_url, ctx.token)
            .my_username()
            .await?;
        *self.jira_user.write().unwrap() = Some((fingerprint, name.clone()));
        Ok(name)
    }

    pub fn confluence(&self) -> Result<ConfluenceClient> {
        let ctx = self.context(Service::Confluence)?;
        Ok(ConfluenceClient::new(ctx.http, ctx.base_url, ctx.token))
    }

    pub fn confluence_transfer(&self) -> Result<ConfluenceClient> {
        let ctx = self.context(Service::Confluence)?;
        Ok(ConfluenceClient::new(
            self.transfer_http(),
            ctx.base_url,
            ctx.token,
        ))
    }

    pub async fn wiki_me(&self) -> Result<(String, String)> {
        let ctx = self.context(Service::Confluence)?;
        let fingerprint = format!("{}|{}", ctx.base_url, ctx.token);
        if let Some((_, me)) = self
            .wiki_user
            .read()
            .unwrap()
            .as_ref()
            .filter(|(fp, _)| *fp == fingerprint)
        {
            return Ok(me.clone());
        }
        let _guard = self.wiki_user_lock.lock().await;
        if let Some((_, me)) = self
            .wiki_user
            .read()
            .unwrap()
            .as_ref()
            .filter(|(fp, _)| *fp == fingerprint)
        {
            return Ok(me.clone());
        }
        let me = ConfluenceClient::new(ctx.http, ctx.base_url, ctx.token)
            .me()
            .await?;
        *self.wiki_user.write().unwrap() = Some((fingerprint, me.clone()));
        Ok(me)
    }

    pub fn gitlab(&self) -> Result<GitlabClient> {
        let ctx = self.context(Service::Gitlab)?;
        Ok(GitlabClient::new(ctx.http, ctx.base_url, ctx.token))
    }

    pub async fn fetch_web(
        &self,
        service: Service,
        url: &str,
    ) -> Result<(Vec<u8>, Option<String>)> {
        self.fetch_web_with_progress(service, url, None, |_, _| {})
            .await
    }

    /// Use the same authentication, redirect and session handling for previews and streamed saves.
    pub async fn attachment_response(
        &self,
        ctx: ServiceContext,
        service: Service,
        url: &str,
        resume: Option<(u64, &str)>,
    ) -> Result<Response> {
        let mut request = ctx.transfer_http.get(url);
        if let Some((offset, validator)) = resume {
            request = request
                .header(reqwest::header::RANGE, format!("bytes={offset}-"))
                .header(reqwest::header::IF_RANGE, validator);
        }
        if service == Service::Gitlab {
            return http::check(request.header("PRIVATE-TOKEN", ctx.token).send().await?).await;
        }
        let cookie = ctx.session_cookie;
        let request = match &cookie {
            Some(cookie) => request.header(reqwest::header::COOKIE, cookie),
            None => request.bearer_auth(&ctx.token),
        };
        let response = request.send().await?;
        if confirms_login_required(&response, &ctx.base_url) {
            if let Some(cookie) = cookie.as_deref() {
                self.replace_web_session_for_base(service, &ctx.base_url, cookie, None)?;
            }
            return Err(Error::SessionRequired(service));
        }
        let response = http::check(response).await?;
        if let Some(cookie) = cookie.as_deref()
            && let Some(updated) = http::merge_set_cookies(cookie, &response)
        {
            self.replace_web_session_for_base(service, &ctx.base_url, cookie, Some(&updated))?;
        }
        Ok(response)
    }

    pub async fn fetch_web_with_progress(
        &self,
        service: Service,
        url: &str,
        max_bytes: Option<u64>,
        mut on_progress: impl FnMut(u64, u64),
    ) -> Result<(Vec<u8>, Option<String>)> {
        let mut response = self
            .attachment_response(self.context(service)?, service, url, None)
            .await?;
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let total = response.content_length().unwrap_or(0);
        if let Some(limit) = max_bytes
            && total > limit
        {
            return Err(Error::Other(format!(
                "文件过大（超过 {} MB）",
                limit / (1024 * 1024)
            )));
        }
        let mut buf = Vec::with_capacity(total.min(8 * 1024 * 1024) as usize);
        while let Some(chunk) = response.chunk().await? {
            if let Some(limit) = max_bytes
                && buf.len() as u64 + chunk.len() as u64 > limit
            {
                return Err(Error::Other(format!(
                    "文件过大（超过 {} MB）",
                    limit / (1024 * 1024)
                )));
            }
            buf.extend_from_slice(&chunk);
            on_progress(buf.len() as u64, total);
        }
        Ok((buf, content_type))
    }

    pub fn resolve_url(&self, service: Service, path_or_url: &str) -> Result<String> {
        let base = self.config().base_url(service)?.to_string();
        if path_or_url.starts_with('/') && !path_or_url.starts_with("//") {
            Ok(format!("{base}{path_or_url}"))
        } else if path_or_url.starts_with(&format!("{base}/")) {
            Ok(path_or_url.to_string())
        } else {
            Err(Error::InvalidUrl(path_or_url.to_string()))
        }
    }

    pub async fn run_ws<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Workspace) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let ws = self.workspace.clone();
        tokio::task::spawn_blocking(move || f(&ws))
            .await
            .map_err(|e| Error::Other(e.to_string()))?
    }

    pub async fn run_issue_index<T: Send + 'static>(
        &self,
        f: impl FnOnce(&IssueIndex) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let index = self.issue_index.clone();
        tokio::task::spawn_blocking(move || f(&index))
            .await
            .map_err(|e| Error::Other(e.to_string()))?
    }

    pub async fn run_wiki_index<T: Send + 'static>(
        &self,
        f: impl FnOnce(&WikiIndex) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let index = self.wiki_index.clone();
        tokio::task::spawn_blocking(move || f(&index))
            .await
            .map_err(|e| Error::Other(e.to_string()))?
    }
}

pub fn confirms_login_required(response: &Response, base: &str) -> bool {
    let status = response.status();
    !status.is_server_error()
        && status != StatusCode::TOO_MANY_REQUESTS
        && (status == StatusCode::UNAUTHORIZED || http::response_requires_login(response, base))
}

#[cfg(test)]
mod attachment_tests {
    use super::*;
    use crate::NoopEventSink;
    use tokio::io::AsyncWriteExt;

    #[tokio::test]
    async fn resumed_request_sends_validator_and_streams_partial_response() {
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", socket.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut stream, _) = socket.accept().await.unwrap();
            let (headers, _) = crate::read_full_http_request(&mut stream).await;
            assert!(headers.to_lowercase().contains("range: bytes=5-"));
            assert!(headers.to_lowercase().contains("if-range: \"v1\""));
            stream.write_all(b"HTTP/1.1 206 Partial Content\r\nContent-Length: 5\r\nContent-Range: bytes 5-9/10\r\nETag: \"v1\"\r\nConnection: close\r\n\r\nworld").await.unwrap();
        });
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::from_home(dir.path());
        let ctx = AppContext::open(
            paths.clone(),
            Store::File(paths.dev_credentials_file()),
            Arc::new(NoopEventSink),
            false,
        )
        .unwrap();
        let c = ServiceContext {
            http: http::build_client(None).unwrap(),
            transfer_http: http::build_transfer_client(None).unwrap(),
            base_url: base.clone(),
            token: "test".into(),
            session_cookie: None,
        };
        let response = ctx
            .attachment_response(
                c,
                Service::Jira,
                &format!("{base}/file"),
                Some((5, "\"v1\"")),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(response.bytes().await.unwrap().as_ref(), b"world");
        server.await.unwrap();
    }
}
