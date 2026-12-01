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

pub enum Store {
    Keychain,
    File(PathBuf),
}

impl Store {
    pub fn load(&self) -> Result<HashMap<String, String>> {
        let text = match self {
            Store::Keychain => match Entry::new(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT)?.get_password() {
                Ok(text) => text,
                Err(keyring::Error::NoEntry) => return Ok(HashMap::new()),
                Err(e) => return Err(e.into()),
            },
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
            Store::Keychain => Entry::new(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT)?.set_password(&text)?,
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
}
