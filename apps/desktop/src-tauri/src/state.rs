use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use seevon_confluence::ConfluenceClient;
use seevon_confluence::index::WikiIndex;
use seevon_core::cache::Cache;
use seevon_core::secrets::{self, Secret, Store};
use seevon_core::{AppConfig, Error, Result, Service, http};
use seevon_gitlab::GitlabClient;
use seevon_jira::JiraClient;
use seevon_jira::index::IssueIndex;
use seevon_workspace::Workspace;
use tauri::{AppHandle, Emitter};

use crate::commands::session::{SESSION_EVENT, confirms_login_required};

/// 应用运行期状态：配置、按代理设置构建好的 HTTP 客户端，以及凭据的内存缓存。
/// 凭据在首次使用时一次性读出，之后不再访问钥匙串。
pub struct AppState {
    app: AppHandle,
    config_path: PathBuf,
    pub cache: Cache,
    /// 待办、笔记、知识库的本地数据。
    pub workspace: Arc<Workspace>,
    /// 本机问题库与问题的查看记录。
    pub issue_index: Arc<IssueIndex>,
    /// 本机 Wiki 库与页面的查看记录。
    pub wiki_index: Arc<WikiIndex>,
    store: Store,
    inner: RwLock<Inner>,
    /// 当前 Jira 用户名，按“地址 + 令牌”缓存，切换账号后自动失效。
    jira_user: RwLock<Option<(String, String)>>,
    /// 当前 Wiki 用户的 (userkey, 用户名)，按“地址 + 令牌”缓存。
    wiki_user: RwLock<Option<(String, (String, String))>>,
}

struct Inner {
    config: AppConfig,
    http: reqwest::Client,
    transfer_http: reqwest::Client,
    /// 尚未读取时为 `None`。
    secrets: Option<HashMap<String, String>>,
}

/// 调用某个系统所需的全部信息，取出后即可脱离锁使用。
pub struct ServiceContext {
    pub http: reqwest::Client,
    pub base_url: String,
    pub token: String,
}

impl AppState {
    pub fn load(app: AppHandle, config_path: PathBuf, cache_dir: PathBuf, data_dir: PathBuf, store: Store) -> Result<Self> {
        let config = AppConfig::load(&config_path)?;
        let http = http::build_client(config.proxy.as_deref())?;
        let transfer_http = http::build_transfer_client(config.proxy.as_deref())?;
        Ok(Self {
            app,
            config_path,
            cache: Cache::new(cache_dir),
            workspace: Arc::new(Workspace::open(&data_dir.join("workspace.db"))?),
            issue_index: Arc::new(IssueIndex::open(&data_dir.join("jira-index.db"))?),
            wiki_index: Arc::new(WikiIndex::open(&data_dir.join("wiki-index.db"))?),
            store,
            inner: RwLock::new(Inner { config, http, transfer_http, secrets: None }),
            jira_user: RwLock::new(None),
            wiki_user: RwLock::new(None),
        })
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

    /// 保存配置；代理变化时重建 HTTP 客户端。
    pub fn update_config(&self, config: AppConfig) -> Result<()> {
        config.save(&self.config_path)?;
        let mut inner = self.inner.write().unwrap();
        if inner.config.proxy != config.proxy {
            inner.http = http::build_client(config.proxy.as_deref())?;
            inner.transfer_http = http::build_transfer_client(config.proxy.as_deref())?;
        }
        inner.config = config;
        Ok(())
    }

    /// 全部凭据；首次调用时从存储中读出。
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
        Ok(self.secrets()?.get(&secrets::key(service, kind)).cloned())
    }

    pub fn set_secret(&self, service: Service, kind: Secret, value: &str) -> Result<()> {
        self.update_secrets(|s| {
            s.insert(secrets::key(service, kind), value.to_string());
            true
        }).map(|_| ())
    }

    pub fn delete_secret(&self, service: Service, kind: Secret) -> Result<()> {
        self.update_secrets(|s| s.remove(&secrets::key(service, kind)).is_some()).map(|_| ())
    }

    /// 避免迟到的请求覆盖更新过的会话。清除已过期的会话后通知界面。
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
            let _ = self.app.emit(SESSION_EVENT, service);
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

    /// 使用长超时 HTTP 客户端构建 Jira 客户端，供大附件上传使用。
    pub fn jira_transfer(&self) -> Result<JiraClient> {
        let ctx = self.context(Service::Jira)?;
        Ok(JiraClient::new(self.transfer_http(), ctx.base_url, ctx.token))
    }

    /// 当前 Jira 用户的用户名（首次查询后缓存）。
    pub async fn jira_username(&self) -> Result<String> {
        let ctx = self.context(Service::Jira)?;
        let fingerprint = format!("{}|{}", ctx.base_url, ctx.token);
        if let Some((_, name)) = self.jira_user.read().unwrap().as_ref().filter(|(fp, _)| *fp == fingerprint) {
            return Ok(name.clone());
        }
        let name = JiraClient::new(ctx.http, ctx.base_url, ctx.token).my_username().await?;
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

    /// 当前 Wiki 用户的 (userkey, 用户名)（首次查询后缓存）。
    pub async fn wiki_me(&self) -> Result<(String, String)> {
        let ctx = self.context(Service::Confluence)?;
        let fingerprint = format!("{}|{}", ctx.base_url, ctx.token);
        if let Some((_, me)) = self.wiki_user.read().unwrap().as_ref().filter(|(fp, _)| *fp == fingerprint) {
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

    /// 下载系统内的网页资源（附件、图片）。
    ///
    /// 有网页会话时使用会话 Cookie，否则先用 Token 尝试（部分部署的网页路径会被 2FA / SSO 拦截，
    /// 只能使用网页登录得到的会话）；
    /// 会话失效（被重定向到登录页）时清除会话并返回 [`Error::SessionRequired`]。
    /// GitLab 没有这一限制，直接使用 Token。
    pub async fn fetch_web(&self, service: Service, url: &str) -> Result<(Vec<u8>, Option<String>)> {
        self.fetch_web_with_progress(service, url, None, |_, _| {}).await
    }

    /// 流式下载系统内的网页资源（附件、图片），支持最大字节限制与下载进度回调。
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
            let mut response = http::check(transfer.get(url).header("PRIVATE-TOKEN", ctx.token).send().await?).await?;
            let content_type = response.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).map(str::to_string);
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
        // 没有会话时先用 Token 试一下：很多部署下 Token 就能访问网页路径。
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

    /// 把相对路径或完整地址解析为本系统的完整地址；不属于本系统的地址会被拒绝，避免凭据外泄。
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
}
