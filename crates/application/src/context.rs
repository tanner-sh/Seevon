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
pub const WORKSPACE_SYNCED_EVENT: &str = "workspace-synced";
pub const JIRA_INDEX_EVENT: &str = "jira-index-changed";
pub const WIKI_INDEX_EVENT: &str = "wiki-index-changed";
pub const WIKI_PAGE_CHANGED_EVENT: &str = "wiki-page-changed";
pub const TRANSFER_PROGRESS_EVENT: &str = "transfer-progress";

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

pub struct ServiceContext {
    pub http: reqwest::Client,
    pub base_url: String,
    pub token: String,
}

pub struct AppContext {
    pub paths: AppPaths,
    pub cache: Cache,
    pub workspace: Arc<Workspace>,
    pub issue_index: Arc<IssueIndex>,
    pub wiki_index: Arc<WikiIndex>,
    events: Arc<dyn EventSink>,
    store: Store,
    inner: RwLock<Inner>,
    jira_user: RwLock<Option<(String, String)>>,
    wiki_user: RwLock<Option<(String, (String, String))>>,
    pub(crate) activity_lock: tokio::sync::Mutex<()>,
    pub(crate) last_ws_sync: Mutex<Option<std::result::Result<SyncReport, String>>>,
    pub(crate) jira_sync_state: Mutex<JiraSyncState>,
    pub(crate) jira_wake: Notify,
    pub(crate) wiki_sync_state: Mutex<WikiSyncState>,
    pub(crate) wiki_wake: Notify,
    pub(crate) gl_project_names: Mutex<HashMap<u64, String>>,
    pub(crate) wiki_edit_tokens: Mutex<HashMap<String, CachedWikiEdit>>,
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
        Ok(Arc::new(Self {
            cache: Cache::new(paths.cache_dir.clone()),
            workspace: Arc::new(Workspace::open(&paths.workspace_db())?),
            issue_index: Arc::new(IssueIndex::open(&paths.jira_index_db())?),
            wiki_index: Arc::new(WikiIndex::open(&paths.wiki_index_db())?),
            paths,
            events,
            store,
            inner: RwLock::new(Inner { config, http, transfer_http, secrets: None }),
            jira_user: RwLock::new(None),
            wiki_user: RwLock::new(None),
            activity_lock: tokio::sync::Mutex::new(()),
            last_ws_sync: Mutex::new(None),
            jira_sync_state: Mutex::new(JiraSyncState::default()),
            jira_wake: Notify::new(),
            wiki_sync_state: Mutex::new(WikiSyncState::default()),
            wiki_wake: Notify::new(),
            gl_project_names: Mutex::new(HashMap::new()),
            wiki_edit_tokens: Mutex::new(HashMap::new()),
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

    fn service_cache_key(&self, service: Service, key: &str) -> Option<String> {
        let base = self.config().endpoint(service).base_url.clone();
        if base.is_empty() {
            return None;
        }
        let token = self.secret(service, Secret::Token).ok().flatten()?;
        if token.is_empty() {
            return None;
        }
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (base, token).hash(&mut hasher);
        Some(format!("{}:{:016x}:{key}", service.key(), hasher.finish()))
    }

    pub fn cache_get<T: serde::de::DeserializeOwned>(&self, service: Service, key: &str) -> Option<T> {
        let scoped = self.service_cache_key(service, key)?;
        self.cache.get(&scoped)
    }

    pub fn cache_put<T: Serialize>(&self, service: Service, key: &str, value: &T) {
        if let Some(scoped) = self.service_cache_key(service, key) {
            self.cache.put(&scoped, value);
        }
    }

    fn secrets(&self) -> Result<HashMap<String, String>> {
        if let Some(secrets) = &self.inner.read().unwrap().secrets {
            return Ok(secrets.clone());
        }
        let loaded = self.store.load()?;
        let mut inner = self.inner.write().unwrap();
        Ok(inner.secrets.get_or_insert(loaded).clone())
    }

    fn update_secrets(&self, change: impl FnOnce(&mut HashMap<String, String>) -> bool) -> Result<bool> {
        let mut inner = self.inner.write().unwrap();
        let mut secrets = match &inner.secrets {
            Some(secrets) => secrets.clone(),
            None => self.store.load()?,
        };
        if !change(&mut secrets) {
            return Ok(false);
        }
        self.store.save(&secrets)?;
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

    pub fn replace_web_session(&self, service: Service, previous: &str, next: Option<&str>) -> Result<()> {
        let key = secrets::key(service, Secret::Session);
        let changed = self.update_secrets(|secrets| {
            if secrets.get(&key).map(String::as_str) != Some(previous) {
                return false;
            }
            if let Some(cookie) = next {
                secrets.insert(key, cookie.to_string());
            } else {
                secrets.remove(&key);
            }
            true
        })?;
        if changed && next.is_none() {
            self.emit(SESSION_EVENT, &service);
        }
        Ok(())
    }

    pub fn context(&self, service: Service) -> Result<ServiceContext> {
        let token = self.secret(service, Secret::Token)?.ok_or(Error::MissingToken(service))?;
        let inner = self.inner.read().unwrap();
        Ok(ServiceContext {
            http: inner.http.clone(),
            base_url: inner.config.base_url(service)?.to_string(),
            token,
        })
    }

    pub fn jira(&self) -> Result<JiraClient> {
        let ctx = self.context(Service::Jira)?;
        Ok(JiraClient::new(ctx.http, ctx.base_url, ctx.token))
    }

    pub fn jira_transfer(&self) -> Result<JiraClient> {
        let ctx = self.context(Service::Jira)?;
        Ok(JiraClient::new(self.transfer_http(), ctx.base_url, ctx.token))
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
        Ok(ConfluenceClient::new(self.transfer_http(), ctx.base_url, ctx.token))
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
        let me = ConfluenceClient::new(ctx.http, ctx.base_url, ctx.token).me().await?;
        *self.wiki_user.write().unwrap() = Some((fingerprint, me.clone()));
        Ok(me)
    }

    pub fn gitlab(&self) -> Result<GitlabClient> {
        let ctx = self.context(Service::Gitlab)?;
        Ok(GitlabClient::new(ctx.http, ctx.base_url, ctx.token))
    }

    pub async fn fetch_web(&self, service: Service, url: &str) -> Result<(Vec<u8>, Option<String>)> {
        self.fetch_web_with_progress(service, url, None, |_, _| {}).await
    }

    pub async fn fetch_web_with_progress(
        &self,
        service: Service,
        url: &str,
        max_bytes: Option<u64>,
        mut on_progress: impl FnMut(u64, u64),
    ) -> Result<(Vec<u8>, Option<String>)> {
        let ctx = self.context(service)?;
        let transfer = self.transfer_http();
        if service == Service::Gitlab {
            let mut response = http::check(
                transfer
                    .get(url)
                    .header("PRIVATE-TOKEN", ctx.token)
                    .send()
                    .await?,
            )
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
                return Err(Error::Other(format!("文件过大（超过 {} MB）", limit / (1024 * 1024))));
            }
            let mut buf = Vec::with_capacity(total.min(8 * 1024 * 1024) as usize);
            while let Some(chunk) = response.chunk().await? {
                if let Some(limit) = max_bytes
                    && buf.len() as u64 + chunk.len() as u64 > limit
                {
                    return Err(Error::Other(format!("文件过大（超过 {} MB）", limit / (1024 * 1024))));
                }
                buf.extend_from_slice(&chunk);
                on_progress(buf.len() as u64, total);
            }
            return Ok((buf, content_type));
        }

        let cookie = self.secret(service, Secret::Session)?;
        let request = match &cookie {
            Some(cookie) => transfer.get(url).header(reqwest::header::COOKIE, cookie),
            None => transfer.get(url).bearer_auth(ctx.token),
        };
        let response = request.send().await?;
        if confirms_login_required(&response, &ctx.base_url) {
            if let Some(cookie) = cookie.as_deref() {
                self.replace_web_session(service, cookie, None)?;
            }
            return Err(Error::SessionRequired(service));
        }
        let mut response = http::check(response).await?;
        if let Some(cookie) = cookie.as_deref()
            && let Some(updated) = http::merge_set_cookies(cookie, &response)
        {
            self.replace_web_session(service, cookie, Some(&updated))?;
        }
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let total = response.content_length().unwrap_or(0);
        if let Some(limit) = max_bytes
            && total > limit
        {
            return Err(Error::Other(format!("文件过大（超过 {} MB）", limit / (1024 * 1024))));
        }
        let mut buf = Vec::with_capacity(total.min(8 * 1024 * 1024) as usize);
        while let Some(chunk) = response.chunk().await? {
            if let Some(limit) = max_bytes
                && buf.len() as u64 + chunk.len() as u64 > limit
            {
                return Err(Error::Other(format!("文件过大（超过 {} MB）", limit / (1024 * 1024))));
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
