//! 凭据（Token、网页会话 Cookie）的安全存储。
//!
//! - 系统钥匙串模式：按连接器拆分为独立条目（`credentials:jira`、`credentials:confluence`、`credentials:gitlab`，
//!   命名 Profile 下为 `credentials:<profile>:<service>`），规避 Windows 凭据管理器单条 2560B 上限；
//!   读取时若新条目皆为空，自动回退读取旧版单一 `credentials`（或 `credentials:<profile>`）条目平滑迁移；
//! - 体积可能超过 2KB 的 `session_cookie` 独立保存在配置目录下的私有会话文件（`web-sessions.json` /
//!   `web-sessions-<profile>.json`）中，不挤占钥匙串容量；
//! - 无 Secret Service 的无头 Linux 或受限环境下钥匙串不可用/超限时，平滑降级到私有文件存储。

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use keyring::Entry;
use serde::{Deserialize, Serialize};

use crate::{Result, Service, paths};

/// 独立存储于系统钥匙串或私有 `0600` 文件中的单个出站 Webhook 端点敏感凭据。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WebhookEndpointSecrets {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signing_secret: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub secret_headers: BTreeMap<String, String>,
}

impl WebhookEndpointSecrets {
    pub fn normalized(&self) -> Self {
        let signing_secret = self
            .signing_secret
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let mut secret_headers = BTreeMap::new();
        for (k, v) in &self.secret_headers {
            let key = k.trim();
            let val = v.trim();
            if !key.is_empty() && !val.is_empty() {
                secret_headers.insert(key.to_string(), val.to_string());
            }
        }
        Self {
            signing_secret,
            secret_headers,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.signing_secret
            .as_deref()
            .is_none_or(|s| s.trim().is_empty())
            && self
                .secret_headers
                .iter()
                .all(|(k, v)| k.trim().is_empty() || v.trim().is_empty())
    }
}

const KEYCHAIN_SERVICE: &str = "com.seevon.desktop";
const KEYCHAIN_ACCOUNT: &str = "credentials";

static NEXT_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Secret {
    Token,
    Session,
    WebUsername,
    WebPassword,
}

pub fn key(service: Service, kind: Secret) -> String {
    match kind {
        Secret::Token => service.key().to_string(),
        Secret::Session => format!("{}-session", service.key()),
        Secret::WebUsername => format!("{}-username", service.key()),
        Secret::WebPassword => format!("{}-password", service.key()),
    }
}

pub fn is_session_key(k: &str) -> bool {
    Service::ALL
        .iter()
        .any(|svc| k == key(*svc, Secret::Session))
}

fn service_for_key(k: &str) -> Service {
    if k == Service::Confluence.key() || k.starts_with("confluence-") {
        Service::Confluence
    } else if k == Service::Gitlab.key() || k.starts_with("gitlab-") {
        Service::Gitlab
    } else {
        Service::Jira
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Store {
    Keychain,
    KeychainProfile(String),
    File(PathBuf),
}

/// 读取进程环境变量中的临时凭据覆盖（供无头 CLI、CI 或容器运行态注入，不落盘）。
pub fn env_secret(service: Service, kind: Secret) -> Option<String> {
    if kind != Secret::Token {
        return None;
    }
    let vars: &[&str] = match service {
        Service::Jira => &["SEEVON_JIRA_TOKEN"],
        Service::Confluence => &["SEEVON_CONFLUENCE_TOKEN", "SEEVON_WIKI_TOKEN"],
        Service::Gitlab => &["SEEVON_GITLAB_TOKEN"],
    };
    vars.iter()
        .find_map(|name| std::env::var(name).ok())
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

trait KeyringBackend {
    fn get_password(&self, account: &str) -> std::result::Result<String, keyring::Error>;
    fn set_password(
        &self,
        account: &str,
        password: &str,
    ) -> std::result::Result<(), keyring::Error>;
    fn delete_credential(&self, account: &str) -> std::result::Result<(), keyring::Error>;
}

struct OsKeyring;

impl KeyringBackend for OsKeyring {
    fn get_password(&self, account: &str) -> std::result::Result<String, keyring::Error> {
        Entry::new(KEYCHAIN_SERVICE, account)?.get_password()
    }

    fn set_password(
        &self,
        account: &str,
        password: &str,
    ) -> std::result::Result<(), keyring::Error> {
        Entry::new(KEYCHAIN_SERVICE, account)?.set_password(password)
    }

    fn delete_credential(&self, account: &str) -> std::result::Result<(), keyring::Error> {
        Entry::new(KEYCHAIN_SERVICE, account)?.delete_credential()
    }
}

fn should_fallback_to_file(err: &keyring::Error) -> bool {
    matches!(
        err,
        keyring::Error::PlatformFailure(_)
            | keyring::Error::NoStorageAccess(_)
            | keyring::Error::TooLong(_, _)
            | keyring::Error::NoDefaultStore
            | keyring::Error::NotSupportedByStore(_)
    )
}

impl Store {
    /// 根据当前构建模式与环境变量选择默认凭据后端：
    /// 1. 显式指定 `SEEVON_CREDENTIALS_FILE` 时使用指定 0600 文件；
    /// 2. 开发构建默认使用 `<config_dir>/dev-credentials.json`；
    /// 3. 正式构建若存在无头凭据文件 `<config_dir>/credentials.json` 则优先使用，否则使用系统钥匙串。
    pub fn default_for(config_dir: &Path) -> Self {
        if let Some(custom) = std::env::var_os("SEEVON_CREDENTIALS_FILE").filter(|v| !v.is_empty())
        {
            return Store::File(PathBuf::from(custom));
        }
        if cfg!(debug_assertions) {
            return Store::File(config_dir.join("dev-credentials.json"));
        }
        let headless = config_dir.join("credentials.json");
        if headless.is_file() {
            return Store::File(headless);
        }
        Self::keychain_for_config_dir(config_dir)
    }

    /// 根据配置目录推导系统钥匙串条目：默认 Profile 对应 `Store::Keychain`，
    /// 命名 Profile（`<base>/profiles/<name>`）隔离到 `Store::KeychainProfile(<name>)`。
    pub fn keychain_for_config_dir(config_dir: &Path) -> Self {
        if let Some(profile) = extract_profile_from_dir(config_dir) {
            return Store::KeychainProfile(profile);
        }
        Store::Keychain
    }

    /// 旧版合并存储的钥匙串账户名（用于平滑读取迁移与清理）。
    pub fn keychain_account(&self) -> Option<String> {
        match self {
            Store::Keychain => Some(KEYCHAIN_ACCOUNT.to_string()),
            Store::KeychainProfile(profile) => Some(format!("{KEYCHAIN_ACCOUNT}:{profile}")),
            Store::File(_) => None,
        }
    }

    /// 按连接器拆分后的钥匙串账户名（`credentials:jira` 或 `credentials:<profile>:jira`）。
    pub fn keychain_service_account(&self, service: Service) -> Option<String> {
        match self {
            Store::Keychain => Some(format!("{KEYCHAIN_ACCOUNT}:{}", service.key())),
            Store::KeychainProfile(profile) => {
                Some(format!("{KEYCHAIN_ACCOUNT}:{profile}:{}", service.key()))
            }
            Store::File(_) => None,
        }
    }

    /// 独立于企业连接器的 Agent BYOK 钥匙串命名空间（PRD §7.3：`credentials:agent:<profile_id>`）。
    pub fn keychain_agent_account(&self, agent_profile_id: &str) -> Result<Option<String>> {
        validate_agent_profile_id(agent_profile_id)?;
        Ok(match self {
            Store::Keychain => Some(format!("{KEYCHAIN_ACCOUNT}:agent:{agent_profile_id}")),
            Store::KeychainProfile(profile) => Some(format!(
                "{KEYCHAIN_ACCOUNT}:{profile}:agent:{agent_profile_id}"
            )),
            Store::File(_) => None,
        })
    }

    /// 独立保存 Agent BYOK 凭据的私有文件（`agent-credentials.json`，0600，与连接器凭据文件物理隔离）。
    pub fn agent_credentials_file(&self) -> Result<PathBuf> {
        self.resolve_agent_credentials_file(None)
    }

    fn resolve_agent_credentials_file(&self, base_override: Option<&Path>) -> Result<PathBuf> {
        match self {
            Store::Keychain => {
                let base = match base_override {
                    Some(dir) => dir.to_path_buf(),
                    None => paths::config_dir()?,
                };
                Ok(base.join("agent-credentials.json"))
            }
            Store::KeychainProfile(profile) => {
                let base = match base_override {
                    Some(dir) => dir.to_path_buf(),
                    None => paths::config_dir()?,
                };
                Ok(base
                    .join("profiles")
                    .join(profile)
                    .join("agent-credentials.json"))
            }
            Store::File(path) => {
                let is_standard_file = matches!(
                    path.file_name().and_then(|n| n.to_str()),
                    Some("credentials.json" | "dev-credentials.json")
                );
                if is_standard_file && let Some(parent) = path.parent() {
                    return Ok(parent.join("agent-credentials.json"));
                }
                Ok(path.with_extension("agent-credentials.json"))
            }
        }
    }

    pub fn get_agent_secret(&self, agent_profile_id: &str) -> Result<Option<String>> {
        self.get_agent_secret_with(&OsKeyring, None, agent_profile_id)
    }

    pub fn has_agent_secret(&self, agent_profile_id: &str) -> Result<bool> {
        Ok(self
            .get_agent_secret(agent_profile_id)?
            .is_some_and(|s| !s.trim().is_empty()))
    }

    pub fn set_agent_secret(&self, agent_profile_id: &str, secret: &str) -> Result<()> {
        self.set_agent_secret_with(&OsKeyring, None, agent_profile_id, secret)
    }

    pub fn delete_agent_secret(&self, agent_profile_id: &str) -> Result<()> {
        self.delete_agent_secret_with(&OsKeyring, None, agent_profile_id)
    }

    /// 独立于连接器与 Agent 的出站 Webhook 钥匙串命名空间（`credentials:webhook:<endpoint_id>`）。
    pub fn keychain_webhook_account(&self, endpoint_id: &str) -> Result<Option<String>> {
        validate_secret_slot_id(endpoint_id, "Webhook 端点")?;
        Ok(match self {
            Store::Keychain => Some(format!("{KEYCHAIN_ACCOUNT}:webhook:{endpoint_id}")),
            Store::KeychainProfile(profile) => Some(format!(
                "{KEYCHAIN_ACCOUNT}:{profile}:webhook:{endpoint_id}"
            )),
            Store::File(_) => None,
        })
    }

    /// 独立保存出站 Webhook 敏感凭据的私有文件（`webhook-credentials.json`，0600）。
    pub fn webhook_credentials_file(&self) -> Result<PathBuf> {
        self.resolve_webhook_credentials_file(None)
    }

    fn resolve_webhook_credentials_file(&self, base_override: Option<&Path>) -> Result<PathBuf> {
        match self {
            Store::Keychain => {
                let base = match base_override {
                    Some(dir) => dir.to_path_buf(),
                    None => paths::config_dir()?,
                };
                Ok(base.join("webhook-credentials.json"))
            }
            Store::KeychainProfile(profile) => {
                let base = match base_override {
                    Some(dir) => dir.to_path_buf(),
                    None => paths::config_dir()?,
                };
                Ok(base
                    .join("profiles")
                    .join(profile)
                    .join("webhook-credentials.json"))
            }
            Store::File(path) => {
                let is_standard_file = matches!(
                    path.file_name().and_then(|n| n.to_str()),
                    Some("credentials.json" | "dev-credentials.json")
                );
                if is_standard_file && let Some(parent) = path.parent() {
                    return Ok(parent.join("webhook-credentials.json"));
                }
                Ok(path.with_extension("webhook-credentials.json"))
            }
        }
    }

    pub fn get_webhook_secrets(&self, endpoint_id: &str) -> Result<WebhookEndpointSecrets> {
        self.get_webhook_secrets_with(&OsKeyring, None, endpoint_id)
    }

    pub fn set_webhook_secrets(
        &self,
        endpoint_id: &str,
        secrets: &WebhookEndpointSecrets,
    ) -> Result<()> {
        self.set_webhook_secrets_with(&OsKeyring, None, endpoint_id, secrets)
    }

    pub fn delete_webhook_secrets(&self, endpoint_id: &str) -> Result<()> {
        self.delete_webhook_secrets_with(&OsKeyring, None, endpoint_id)
    }

    fn get_webhook_secrets_with(
        &self,
        backend: &dyn KeyringBackend,
        base_override: Option<&Path>,
        endpoint_id: &str,
    ) -> Result<WebhookEndpointSecrets> {
        validate_secret_slot_id(endpoint_id, "Webhook 端点")?;
        let fallback_file = self.resolve_webhook_credentials_file(base_override)?;
        let load_from_file = || -> Result<WebhookEndpointSecrets> {
            let map = read_json_map_if_exists(&fallback_file)?;
            match map.get(endpoint_id) {
                Some(raw) if !raw.trim().is_empty() => {
                    Ok(serde_json::from_str::<WebhookEndpointSecrets>(raw)?.normalized())
                }
                _ => Ok(WebhookEndpointSecrets::default()),
            }
        };
        match self.keychain_webhook_account(endpoint_id)? {
            Some(account) => match backend.get_password(&account) {
                Ok(raw) if !raw.trim().is_empty() => {
                    Ok(serde_json::from_str::<WebhookEndpointSecrets>(&raw)?.normalized())
                }
                Ok(_) | Err(keyring::Error::NoEntry) => load_from_file(),
                Err(e) if should_fallback_to_file(&e) => load_from_file(),
                Err(e) => Err(e.into()),
            },
            None => load_from_file(),
        }
    }

    fn set_webhook_secrets_with(
        &self,
        backend: &dyn KeyringBackend,
        base_override: Option<&Path>,
        endpoint_id: &str,
        secrets: &WebhookEndpointSecrets,
    ) -> Result<()> {
        validate_secret_slot_id(endpoint_id, "Webhook 端点")?;
        let cleaned = secrets.normalized();
        if cleaned.is_empty() {
            return self.delete_webhook_secrets_with(backend, base_override, endpoint_id);
        }
        let encoded = serde_json::to_string(&cleaned)?;
        let fallback_file = self.resolve_webhook_credentials_file(base_override)?;
        let save_to_file = || -> Result<()> {
            let mut map = read_json_map_if_exists(&fallback_file)?;
            map.insert(endpoint_id.to_string(), encoded.clone());
            write_private_atomic(&fallback_file, &serde_json::to_string(&map)?)?;
            Ok(())
        };
        match self.keychain_webhook_account(endpoint_id)? {
            Some(account) => match backend.set_password(&account, &encoded) {
                Ok(()) => Ok(()),
                Err(e) if should_fallback_to_file(&e) => save_to_file(),
                Err(e) => Err(e.into()),
            },
            None => save_to_file(),
        }
    }

    fn delete_webhook_secrets_with(
        &self,
        backend: &dyn KeyringBackend,
        base_override: Option<&Path>,
        endpoint_id: &str,
    ) -> Result<()> {
        validate_secret_slot_id(endpoint_id, "Webhook 端点")?;
        if let Some(account) = self.keychain_webhook_account(endpoint_id)? {
            match backend.delete_credential(&account) {
                Ok(()) | Err(keyring::Error::NoEntry) => {}
                Err(e) if should_fallback_to_file(&e) => {}
                Err(e) => return Err(e.into()),
            }
        }
        let fallback_file = self.resolve_webhook_credentials_file(base_override)?;
        if fallback_file.exists() {
            let mut map = read_json_map_if_exists(&fallback_file)?;
            if map.remove(endpoint_id).is_some() {
                if map.is_empty() {
                    let _ = std::fs::remove_file(&fallback_file);
                } else {
                    write_private_atomic(&fallback_file, &serde_json::to_string(&map)?)?;
                }
            }
        }
        Ok(())
    }

    fn get_agent_secret_with(
        &self,
        backend: &dyn KeyringBackend,
        base_override: Option<&Path>,
        agent_profile_id: &str,
    ) -> Result<Option<String>> {
        validate_agent_profile_id(agent_profile_id)?;
        let fallback_file = self.resolve_agent_credentials_file(base_override)?;
        match self.keychain_agent_account(agent_profile_id)? {
            Some(account) => match backend.get_password(&account) {
                Ok(secret) => Ok((!secret.trim().is_empty()).then_some(secret)),
                Err(keyring::Error::NoEntry) => {
                    let map = read_json_map_if_exists(&fallback_file)?;
                    Ok(map
                        .get(agent_profile_id)
                        .cloned()
                        .filter(|s| !s.trim().is_empty()))
                }
                Err(e) if should_fallback_to_file(&e) => {
                    let map = read_json_map_if_exists(&fallback_file)?;
                    Ok(map
                        .get(agent_profile_id)
                        .cloned()
                        .filter(|s| !s.trim().is_empty()))
                }
                Err(e) => Err(e.into()),
            },
            None => {
                let map = read_json_map_if_exists(&fallback_file)?;
                Ok(map
                    .get(agent_profile_id)
                    .cloned()
                    .filter(|s| !s.trim().is_empty()))
            }
        }
    }

    fn set_agent_secret_with(
        &self,
        backend: &dyn KeyringBackend,
        base_override: Option<&Path>,
        agent_profile_id: &str,
        secret: &str,
    ) -> Result<()> {
        validate_agent_profile_id(agent_profile_id)?;
        let trimmed = secret.trim();
        if trimmed.is_empty() {
            return self.delete_agent_secret_with(backend, base_override, agent_profile_id);
        }
        let fallback_file = self.resolve_agent_credentials_file(base_override)?;
        match self.keychain_agent_account(agent_profile_id)? {
            Some(account) => match backend.set_password(&account, trimmed) {
                Ok(()) => Ok(()),
                Err(e) if should_fallback_to_file(&e) => {
                    let mut map = read_json_map_if_exists(&fallback_file)?;
                    map.insert(agent_profile_id.to_string(), trimmed.to_string());
                    write_private_atomic(&fallback_file, &serde_json::to_string(&map)?)?;
                    Ok(())
                }
                Err(e) => Err(e.into()),
            },
            None => {
                let mut map = read_json_map_if_exists(&fallback_file)?;
                map.insert(agent_profile_id.to_string(), trimmed.to_string());
                write_private_atomic(&fallback_file, &serde_json::to_string(&map)?)?;
                Ok(())
            }
        }
    }

    fn delete_agent_secret_with(
        &self,
        backend: &dyn KeyringBackend,
        base_override: Option<&Path>,
        agent_profile_id: &str,
    ) -> Result<()> {
        validate_agent_profile_id(agent_profile_id)?;
        if let Some(account) = self.keychain_agent_account(agent_profile_id)? {
            match backend.delete_credential(&account) {
                Ok(()) | Err(keyring::Error::NoEntry) => {}
                Err(e) if should_fallback_to_file(&e) => {}
                Err(e) => return Err(e.into()),
            }
        }
        let fallback_file = self.resolve_agent_credentials_file(base_override)?;
        if fallback_file.exists() {
            let mut map = read_json_map_if_exists(&fallback_file)?;
            if map.remove(agent_profile_id).is_some() {
                if map.is_empty() {
                    let _ = std::fs::remove_file(&fallback_file);
                } else {
                    write_private_atomic(&fallback_file, &serde_json::to_string(&map)?)?;
                }
            }
        }
        Ok(())
    }

    /// 独立保存 `session_cookie` 的私有会话文件路径。
    pub fn session_file(&self) -> Result<PathBuf> {
        self.resolve_session_file(None)
    }

    fn resolve_session_file(&self, base_override: Option<&Path>) -> Result<PathBuf> {
        match self {
            Store::Keychain => {
                let base = match base_override {
                    Some(dir) => dir.to_path_buf(),
                    None => paths::config_dir()?,
                };
                Ok(base.join("web-sessions.json"))
            }
            Store::KeychainProfile(profile) => {
                let base = match base_override {
                    Some(dir) => dir.to_path_buf(),
                    None => paths::config_dir()?,
                };
                Ok(base.join(format!("web-sessions-{profile}.json")))
            }
            Store::File(path) => {
                let is_standard_file = matches!(
                    path.file_name().and_then(|n| n.to_str()),
                    Some("credentials.json" | "dev-credentials.json")
                );
                if is_standard_file && let Some(parent) = path.parent() {
                    if let Some(profile) = extract_profile_from_dir(parent)
                        && let Some(base) = parent.parent().and_then(Path::parent)
                    {
                        return Ok(base.join(format!("web-sessions-{profile}.json")));
                    }
                    return Ok(parent.join("web-sessions.json"));
                }
                Ok(path.with_extension("sessions.json"))
            }
        }
    }

    fn resolve_fallback_credentials_file(&self, base_override: Option<&Path>) -> Result<PathBuf> {
        let base = match base_override {
            Some(dir) => dir.to_path_buf(),
            None => paths::config_dir()?,
        };
        match self {
            Store::Keychain => Ok(base.join("credentials.json")),
            Store::KeychainProfile(profile) => {
                Ok(base.join("profiles").join(profile).join("credentials.json"))
            }
            Store::File(path) => Ok(path.clone()),
        }
    }

    pub fn load(&self) -> Result<HashMap<String, String>> {
        self.load_with(&OsKeyring, None)
    }

    pub fn save(&self, secrets: &HashMap<String, String>) -> Result<()> {
        self.save_with(secrets, &OsKeyring, None)
    }

    fn load_with(
        &self,
        backend: &dyn KeyringBackend,
        base_override: Option<&Path>,
    ) -> Result<HashMap<String, String>> {
        let mut merged = match self {
            Store::File(path) => read_json_map_if_exists(path)?,
            Store::Keychain | Store::KeychainProfile(_) => {
                self.load_keychain_or_fallback(backend, base_override)?
            }
        };

        let session_path = self.resolve_session_file(base_override)?;
        let sessions = read_json_map_if_exists(&session_path)?;
        merged.extend(sessions);
        Ok(merged)
    }

    fn load_keychain_or_fallback(
        &self,
        backend: &dyn KeyringBackend,
        base_override: Option<&Path>,
    ) -> Result<HashMap<String, String>> {
        let fallback_path = self.resolve_fallback_credentials_file(base_override)?;
        let mut creds = HashMap::new();
        let mut found_per_service = false;

        for svc in Service::ALL {
            let account = self.keychain_service_account(svc).unwrap();
            match backend.get_password(&account) {
                Ok(text) => {
                    found_per_service = true;
                    let part: HashMap<String, String> = serde_json::from_str(&text)?;
                    creds.extend(part);
                }
                Err(keyring::Error::NoEntry) => {}
                Err(e) if should_fallback_to_file(&e) => {
                    return read_json_map_if_exists(&fallback_path);
                }
                Err(e) => return Err(e.into()),
            }
        }

        if found_per_service {
            return Ok(creds);
        }

        // 新按服务拆分条目均为空时，自动兼容读取旧版单一 `credentials` / `credentials:<profile>` 条目
        let legacy_account = self.keychain_account().unwrap();
        match backend.get_password(&legacy_account) {
            Ok(text) => Ok(serde_json::from_str(&text)?),
            Err(keyring::Error::NoEntry) => read_json_map_if_exists(&fallback_path),
            Err(e) if should_fallback_to_file(&e) => read_json_map_if_exists(&fallback_path),
            Err(e) => Err(e.into()),
        }
    }

    fn save_with(
        &self,
        secrets: &HashMap<String, String>,
        backend: &dyn KeyringBackend,
        base_override: Option<&Path>,
    ) -> Result<()> {
        let mut sessions = HashMap::new();
        let mut creds = HashMap::new();
        for (k, v) in secrets {
            if is_session_key(k) {
                sessions.insert(k.clone(), v.clone());
            } else {
                creds.insert(k.clone(), v.clone());
            }
        }

        // 1. 独立保存网页会话 Cookie 到私有文件（不占用钥匙串 2560B 限额）
        let session_path = self.resolve_session_file(base_override)?;
        if sessions.is_empty() {
            if session_path.exists() {
                let _ = std::fs::remove_file(&session_path);
            }
        } else {
            write_private_atomic(&session_path, &serde_json::to_string(&sessions)?)?;
        }

        // 2. 保存非会话凭据
        match self {
            Store::File(path) => {
                write_private_atomic(path, &serde_json::to_string(&creds)?)?;
            }
            Store::Keychain | Store::KeychainProfile(_) => {
                if let Err(err) = self.try_save_per_service(backend, &creds) {
                    if should_fallback_to_file(&err) {
                        let fallback_path =
                            self.resolve_fallback_credentials_file(base_override)?;
                        write_private_atomic(&fallback_path, &serde_json::to_string(&creds)?)?;
                    } else {
                        return Err(err.into());
                    }
                }
            }
        }
        Ok(())
    }

    fn try_save_per_service(
        &self,
        backend: &dyn KeyringBackend,
        creds: &HashMap<String, String>,
    ) -> std::result::Result<(), keyring::Error> {
        for svc in Service::ALL {
            let account = self.keychain_service_account(svc).unwrap();
            let svc_map: HashMap<&String, &String> = creds
                .iter()
                .filter(|(k, _)| service_for_key(k) == svc)
                .collect();
            if svc_map.is_empty() {
                match backend.delete_credential(&account) {
                    Ok(()) | Err(keyring::Error::NoEntry) => {}
                    Err(e) => return Err(e),
                }
            } else {
                let payload = serde_json::to_string(&svc_map).unwrap_or_else(|_| "{}".into());
                backend.set_password(&account, &payload)?;
            }
        }
        // 新条目写入成功后清理旧版单一合并条目，防止后续清空 Token 时旧凭据复活
        if let Some(legacy) = self.keychain_account() {
            let _ = backend.delete_credential(&legacy);
        }
        Ok(())
    }
}

fn extract_profile_from_dir(config_dir: &Path) -> Option<String> {
    if config_dir
        .parent()
        .and_then(Path::file_name)
        .and_then(|n| n.to_str())
        == Some("profiles")
        && let Some(profile) = config_dir
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|p| !p.is_empty() && *p != "default")
    {
        return Some(profile.to_string());
    }
    None
}

fn validate_agent_profile_id(id: &str) -> Result<()> {
    validate_secret_slot_id(id, "Agent Profile")
}

fn validate_secret_slot_id(id: &str, kind_label: &str) -> Result<()> {
    let valid = !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.');
    if !valid || id == "." || id == ".." {
        return Err(crate::Error::Other(format!(
            "非法的 {kind_label} 标识：{id}"
        )));
    }
    Ok(())
}

fn read_json_map_if_exists(path: &Path) -> Result<HashMap<String, String>> {
    match std::fs::read_to_string(path) {
        Ok(text) if text.trim().is_empty() => Ok(HashMap::new()),
        Ok(text) => Ok(serde_json::from_str(&text)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(HashMap::new()),
        Err(e) => Err(e.into()),
    }
}

/// 原子写入仅当前用户可读写（Unix `0600` / Windows `icacls` 收紧权限）的敏感凭据文件。
pub fn write_private_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let seq = NEXT_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("secrets.json");
    let tmp = path.with_file_name(format!(".{file_name}.{}.{seq}.tmp", std::process::id()));

    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&tmp)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    drop(file);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(windows)]
    tighten_windows_acl(&tmp);

    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    #[cfg(windows)]
    tighten_windows_acl(path);
    Ok(())
}

#[cfg(windows)]
fn tighten_windows_acl(path: &Path) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let Some(username) = std::env::var("USERNAME")
        .ok()
        .map(|u| u.trim().to_string())
        .filter(|u| !u.is_empty())
    else {
        return;
    };
    let run_icacls = |user_spec: &str| {
        std::process::Command::new("icacls")
            .arg(path)
            .args([
                "/inheritance:r",
                "/grant:r",
                user_spec,
                "*S-1-5-32-544:F",
                "*S-1-5-18:F",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
    };
    let direct_ok = run_icacls(&format!("{username}:F")).is_ok_and(|o| o.status.success());
    if !direct_ok
        && let Some(domain) = std::env::var("USERDOMAIN")
            .ok()
            .map(|d| d.trim().to_string())
            .filter(|d| !d.is_empty())
    {
        let _ = run_icacls(&format!("{domain}\\{username}:F"));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    #[derive(Default)]
    struct MockKeyring {
        entries: Mutex<HashMap<String, String>>,
        max_len: Option<usize>,
        unavailable: bool,
    }

    impl KeyringBackend for MockKeyring {
        fn get_password(&self, account: &str) -> std::result::Result<String, keyring::Error> {
            if self.unavailable {
                return Err(keyring::Error::NoStorageAccess(Box::new(
                    std::io::Error::other("org.freedesktop.secrets unavailable"),
                )));
            }
            self.entries
                .lock()
                .unwrap()
                .get(account)
                .cloned()
                .ok_or(keyring::Error::NoEntry)
        }

        fn set_password(
            &self,
            account: &str,
            password: &str,
        ) -> std::result::Result<(), keyring::Error> {
            if self.unavailable {
                return Err(keyring::Error::PlatformFailure(Box::new(
                    std::io::Error::other("no dbus session"),
                )));
            }
            if let Some(limit) = self.max_len
                && password.len() > limit
            {
                return Err(keyring::Error::TooLong("password".into(), limit as u32));
            }
            self.entries
                .lock()
                .unwrap()
                .insert(account.to_string(), password.to_string());
            Ok(())
        }

        fn delete_credential(&self, account: &str) -> std::result::Result<(), keyring::Error> {
            if self.unavailable {
                return Err(keyring::Error::NoStorageAccess(Box::new(
                    std::io::Error::other("org.freedesktop.secrets unavailable"),
                )));
            }
            self.entries
                .lock()
                .unwrap()
                .remove(account)
                .map(|_| ())
                .ok_or(keyring::Error::NoEntry)
        }
    }

    fn temp_test_dir(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "seevon-secrets-{tag}-{}-{}",
            std::process::id(),
            NEXT_TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ))
    }

    #[test]
    fn round_trips_file_store_and_isolates_large_sessions() {
        let dir = temp_test_dir("file");
        let path = dir.join("dev-credentials.json");
        let store = Store::File(path.clone());
        let huge_cookie = format!("SAML_SESSION={}", "x".repeat(4096));
        let mut map = HashMap::new();
        map.insert(key(Service::Jira, Secret::Token), "pat-123".into());
        map.insert(key(Service::Jira, Secret::Session), huge_cookie.clone());
        store.save(&map).unwrap();

        // Token 与大体积 Session Cookie 分离落盘，读取时透明合并
        let raw_creds: HashMap<String, String> =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(!raw_creds.contains_key(&key(Service::Jira, Secret::Session)));
        assert!(dir.join("web-sessions.json").is_file());
        assert_eq!(store.load().unwrap(), map);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            let sess_mode = std::fs::metadata(dir.join("web-sessions.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
            assert_eq!(sess_mode, 0o600);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn isolates_keychain_accounts_across_profiles_and_services() {
        let base = PathBuf::from("/tmp/com.seevon.desktop");
        let default_store = Store::keychain_for_config_dir(&base);
        let alpha_store = Store::keychain_for_config_dir(&base.join("profiles").join("alpha"));
        let beta_store = Store::keychain_for_config_dir(&base.join("profiles").join("beta"));

        assert_eq!(
            default_store.keychain_account().as_deref(),
            Some("credentials")
        );
        assert_eq!(
            default_store
                .keychain_service_account(Service::Jira)
                .as_deref(),
            Some("credentials:jira")
        );
        assert_eq!(
            default_store
                .keychain_service_account(Service::Confluence)
                .as_deref(),
            Some("credentials:confluence")
        );
        assert_eq!(
            default_store
                .keychain_service_account(Service::Gitlab)
                .as_deref(),
            Some("credentials:gitlab")
        );

        assert_eq!(
            alpha_store.keychain_account().as_deref(),
            Some("credentials:alpha")
        );
        assert_eq!(
            alpha_store
                .keychain_service_account(Service::Jira)
                .as_deref(),
            Some("credentials:alpha:jira")
        );
        assert_ne!(
            alpha_store.keychain_service_account(Service::Jira),
            beta_store.keychain_service_account(Service::Jira)
        );
    }

    #[test]
    fn splits_keychain_by_service_keeps_sessions_on_disk_and_migrates_legacy() {
        let dir = temp_test_dir("keychain-split");
        // 模拟 Windows 2560B 单条容量上限
        let keyring = MockKeyring {
            max_len: Some(2560),
            ..Default::default()
        };
        let store = Store::Keychain;

        // 1. 预置旧版单一 `credentials` 条目，验证首次 load 平滑迁移
        let mut legacy = HashMap::new();
        legacy.insert(
            key(Service::Jira, Secret::Token),
            "legacy-jira-pat".to_string(),
        );
        legacy.insert(
            key(Service::Gitlab, Secret::Token),
            "legacy-gl-pat".to_string(),
        );
        keyring
            .set_password("credentials", &serde_json::to_string(&legacy).unwrap())
            .unwrap();

        let migrated = store.load_with(&keyring, Some(&dir)).unwrap();
        assert_eq!(migrated, legacy);

        // 2. 写入全套凭据 + 6KB SSO Cookie，验证不会触发 Windows 2560B 超限
        let mut next = migrated;
        next.insert(key(Service::Confluence, Secret::Token), "wiki-pat".into());
        next.insert(
            key(Service::Jira, Secret::Session),
            "JSESSIONID=".to_string() + &"a".repeat(6000),
        );
        next.insert(
            key(Service::Confluence, Secret::Session),
            "SAML=".to_string() + &"b".repeat(6000),
        );
        store.save_with(&next, &keyring, Some(&dir)).unwrap();

        {
            let raw = keyring.entries.lock().unwrap();
            assert!(raw.contains_key("credentials:jira"));
            assert!(raw.contains_key("credentials:confluence"));
            assert!(raw.contains_key("credentials:gitlab"));
            // 旧版合并条目已被清理，且钥匙串中不含大体积 session_cookie
            assert!(!raw.contains_key("credentials"));
            assert!(
                raw.values()
                    .all(|v| !v.contains("JSESSIONID=") && v.len() < 512)
            );
        }
        assert!(dir.join("web-sessions.json").is_file());
        assert_eq!(store.load_with(&keyring, Some(&dir)).unwrap(), next);

        // 3. 清空全部凭据后再次读取不应从旧版条目复活
        store
            .save_with(&HashMap::new(), &keyring, Some(&dir))
            .unwrap();
        assert!(store.load_with(&keyring, Some(&dir)).unwrap().is_empty());
        assert!(!dir.join("web-sessions.json").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn falls_back_to_private_file_when_headless_keyring_unavailable() {
        let dir = temp_test_dir("headless");
        let keyring = MockKeyring {
            unavailable: true,
            ..Default::default()
        };
        let store = Store::KeychainProfile("ci".into());

        let mut secrets = HashMap::new();
        secrets.insert(key(Service::Gitlab, Secret::Token), "glpat-headless".into());
        secrets.insert(
            key(Service::Gitlab, Secret::Session),
            "_gitlab_session=xyz".into(),
        );

        store.save_with(&secrets, &keyring, Some(&dir)).unwrap();
        assert!(
            dir.join("profiles")
                .join("ci")
                .join("credentials.json")
                .is_file()
        );
        assert!(dir.join("web-sessions-ci.json").is_file());

        // 同一进程继续通过 KeychainProfile 读取可平滑回退
        assert_eq!(store.load_with(&keyring, Some(&dir)).unwrap(), secrets);

        // 新进程通过 Store::File(<profile_dir>/credentials.json) 读取同样一致
        let file_store = Store::File(dir.join("profiles").join("ci").join("credentials.json"));
        assert_eq!(file_store.load().unwrap(), secrets);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn isolates_agent_byok_secrets_from_connector_credentials() {
        let dir = temp_test_dir("agent-byok");
        let keyring = MockKeyring::default();
        let store = Store::Keychain;

        let mut connector_secrets = HashMap::new();
        connector_secrets.insert(key(Service::Jira, Secret::Token), "jira-pat".into());
        store
            .save_with(&connector_secrets, &keyring, Some(&dir))
            .unwrap();

        store
            .set_agent_secret_with(&keyring, Some(&dir), "codex-main", "sk-openai-123")
            .unwrap();
        assert_eq!(
            store
                .get_agent_secret_with(&keyring, Some(&dir), "codex-main")
                .unwrap()
                .as_deref(),
            Some("sk-openai-123")
        );
        {
            let raw = keyring.entries.lock().unwrap();
            assert_eq!(
                raw.get("credentials:agent:codex-main").map(String::as_str),
                Some("sk-openai-123")
            );
            assert!(
                !raw.get("credentials:jira")
                    .unwrap()
                    .contains("sk-openai-123")
            );
        }
        // 清空连接器凭据绝不影响 Agent BYOK 凭据
        store
            .save_with(&HashMap::new(), &keyring, Some(&dir))
            .unwrap();
        assert_eq!(
            store
                .get_agent_secret_with(&keyring, Some(&dir), "codex-main")
                .unwrap()
                .as_deref(),
            Some("sk-openai-123")
        );
        store
            .delete_agent_secret_with(&keyring, Some(&dir), "codex-main")
            .unwrap();
        assert_eq!(
            store
                .get_agent_secret_with(&keyring, Some(&dir), "codex-main")
                .unwrap(),
            None
        );

        // 文件存储模式下使用独立 0600 agent-credentials.json
        let file_store = Store::File(dir.join("dev-credentials.json"));
        file_store
            .set_agent_secret("claude-rev", "sk-ant-999")
            .unwrap();
        assert!(dir.join("agent-credentials.json").is_file());
        assert!(!dir.join("dev-credentials.json").exists());
        assert_eq!(
            file_store
                .get_agent_secret("claude-rev")
                .unwrap()
                .as_deref(),
            Some("sk-ant-999")
        );
        assert!(file_store.set_agent_secret("../escape", "bad").is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn isolates_webhook_secrets_from_connectors_and_agents() {
        let dir = temp_test_dir("webhook-secrets");
        let keyring = MockKeyring::default();
        let store = Store::Keychain;

        let mut headers = BTreeMap::new();
        headers.insert("Authorization".into(), "Bearer hook-token-1".into());
        let wh_secrets = WebhookEndpointSecrets {
            signing_secret: Some("whsec_test_123".into()),
            secret_headers: headers,
        };
        store
            .set_webhook_secrets_with(&keyring, Some(&dir), "ep-1", &wh_secrets)
            .unwrap();
        assert_eq!(
            store
                .get_webhook_secrets_with(&keyring, Some(&dir), "ep-1")
                .unwrap(),
            wh_secrets
        );
        {
            let raw = keyring.entries.lock().unwrap();
            assert!(raw.contains_key("credentials:webhook:ep-1"));
        }

        // 文件回退模式写入独立 0600 webhook-credentials.json
        let file_store = Store::File(dir.join("dev-credentials.json"));
        file_store
            .set_webhook_secrets("ep-file", &wh_secrets)
            .unwrap();
        let cred_file = dir.join("webhook-credentials.json");
        assert!(cred_file.is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&cred_file).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        assert_eq!(
            file_store.get_webhook_secrets("ep-file").unwrap(),
            wh_secrets
        );
        file_store.delete_webhook_secrets("ep-file").unwrap();
        assert!(
            file_store
                .get_webhook_secrets("ep-file")
                .unwrap()
                .is_empty()
        );
        assert!(!cred_file.exists());
        assert!(
            file_store
                .set_webhook_secrets("../bad", &wh_secrets)
                .is_err()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
