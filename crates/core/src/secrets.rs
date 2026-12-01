//! 凭据（Token、网页会话 Cookie）的安全存储。
//!
//! 正式版：全部凭据合并为系统钥匙串中的单一条目（`com.seevon.desktop` / `credentials`），
//! 与历史应用完全隔离；开发版存放在仅当前用户可读（0600）的原子写入文件中。

use std::collections::HashMap;
use std::path::PathBuf;

use keyring::Entry;

use crate::{Result, Service};

const KEYCHAIN_SERVICE: &str = "com.seevon.desktop";
const KEYCHAIN_ACCOUNT: &str = "credentials";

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

impl Store {
    /// 根据当前构建模式与环境变量选择默认凭据后端：
    /// 1. 显式指定 `SEEVON_CREDENTIALS_FILE` 时使用指定 0600 文件；
    /// 2. 开发构建默认使用 `<config_dir>/dev-credentials.json`；
    /// 3. 正式构建若存在无头凭据文件 `<config_dir>/credentials.json` 则优先使用，否则使用系统钥匙串。
    pub fn default_for(config_dir: &std::path::Path) -> Self {
        if let Some(custom) = std::env::var_os("SEEVON_CREDENTIALS_FILE").filter(|v| !v.is_empty()) {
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

    /// 根据配置目录推导系统钥匙串条目：默认 Profile 保持 `"credentials"` 向下兼容，
    /// 命名 Profile（`<base>/profiles/<name>`）隔离到 `"credentials:<name>"`。
    pub fn keychain_for_config_dir(config_dir: &std::path::Path) -> Self {
        if config_dir
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            == Some("profiles")
            && let Some(profile) = config_dir
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|p| !p.is_empty() && *p != "default")
        {
            return Store::KeychainProfile(profile.to_string());
        }
        Store::Keychain
    }

    pub fn keychain_account(&self) -> Option<String> {
        match self {
            Store::Keychain => Some(KEYCHAIN_ACCOUNT.to_string()),
            Store::KeychainProfile(profile) => Some(format!("{KEYCHAIN_ACCOUNT}:{profile}")),
            Store::File(_) => None,
        }
    }

    pub fn load(&self) -> Result<HashMap<String, String>> {
        let text = match self {
            Store::Keychain | Store::KeychainProfile(_) => {
                let account = self.keychain_account().unwrap();
                match Entry::new(KEYCHAIN_SERVICE, &account)?.get_password() {
                    Ok(text) => text,
                    Err(keyring::Error::NoEntry) => return Ok(HashMap::new()),
                    Err(e) => return Err(e.into()),
                }
            }
            Store::File(path) => match std::fs::read_to_string(path) {
                Ok(text) => text,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(HashMap::new()),
                Err(e) => return Err(e.into()),
            },
        };
        Ok(serde_json::from_str(&text)?)
    }

    pub fn save(&self, secrets: &HashMap<String, String>) -> Result<()> {
        let text = serde_json::to_string(secrets)?;
        match self {
            Store::Keychain | Store::KeychainProfile(_) => {
                let account = self.keychain_account().unwrap();
                Entry::new(KEYCHAIN_SERVICE, &account)?.set_password(&text)?;
            }
            Store::File(path) => write_private_atomic(path, &text)?,
        }
        Ok(())
    }
}

/// 原子写入仅当前用户可读写（0600）的敏感凭据文件。
fn write_private_atomic(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&tmp)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_file_store_atomically() {
        let dir = std::env::temp_dir().join(format!("seevon-secrets-{}", std::process::id()));
        let path = dir.join("dev-credentials.json");
        let store = Store::File(path.clone());
        let mut map = HashMap::new();
        map.insert(key(Service::Jira, Secret::Token), "pat-123".into());
        store.save(&map).unwrap();
        assert_eq!(store.load().unwrap(), map);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn isolates_keychain_accounts_across_profiles() {
        let base = PathBuf::from("/tmp/com.seevon.desktop");
        let default_store = Store::keychain_for_config_dir(&base);
        let alpha_store = Store::keychain_for_config_dir(&base.join("profiles").join("alpha"));
        let beta_store = Store::keychain_for_config_dir(&base.join("profiles").join("beta"));

        assert_eq!(default_store.keychain_account().as_deref(), Some("credentials"));
        assert_eq!(alpha_store.keychain_account().as_deref(), Some("credentials:alpha"));
        assert_eq!(beta_store.keychain_account().as_deref(), Some("credentials:beta"));
        assert_ne!(alpha_store.keychain_account(), beta_store.keychain_account());
    }
}
