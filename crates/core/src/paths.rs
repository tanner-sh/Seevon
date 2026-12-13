//! 跨平台标准目录解析（与 Tauri `com.seevon.desktop` 路径规则完全对齐，并支持环境变量与多 Profile 隔离）。

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use crate::{Error, Result};

pub const APP_IDENTIFIER: &str = "com.seevon.desktop";

/// 解析根配置目录（不带命名 Profile 子目录）：优先读取 `SEEVON_HOME`，否则使用操作系统标准配置目录下的 `com.seevon.desktop`。
pub fn config_dir() -> Result<PathBuf> {
    if let Some(home) = std::env::var_os("SEEVON_HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(home));
    }
    Ok(dirs::config_dir()
        .ok_or_else(|| Error::Other("无法解析系统配置目录".into()))?
        .join(APP_IDENTIFIER))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppPaths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
}

impl AppPaths {
    /// 解析应用目录：
    /// 1. 优先读取 `SEEVON_HOME`（若设置，则配置、数据、缓存在该目录下自包含）；
    /// 2. 否则使用操作系统标准应用目录（`com.seevon.desktop`），与桌面端一致；
    /// 3. 若传入 `profile`（或设置了非空的 `SEEVON_PROFILE` 且不为 `default`），隔离到 `profiles/<name>` 子目录。
    pub fn resolve(profile: Option<&str>) -> Result<Self> {
        let base = if let Some(home) = std::env::var_os("SEEVON_HOME").filter(|v| !v.is_empty()) {
            Self::from_home(PathBuf::from(home))
        } else {
            let config_dir = dirs::config_dir()
                .ok_or_else(|| Error::Other("无法解析系统配置目录".into()))?
                .join(APP_IDENTIFIER);
            let data_dir = dirs::data_dir()
                .ok_or_else(|| Error::Other("无法解析系统数据目录".into()))?
                .join(APP_IDENTIFIER);
            let cache_dir = dirs::cache_dir()
                .ok_or_else(|| Error::Other("无法解析系统缓存目录".into()))?
                .join(APP_IDENTIFIER);
            Self {
                config_dir,
                data_dir,
                cache_dir,
            }
        };

        let env_profile = std::env::var("SEEVON_PROFILE").ok();
        let effective = profile
            .or(env_profile.as_deref())
            .map(str::trim)
            .filter(|p| !p.is_empty() && *p != "default");

        match effective {
            Some(name) => base.with_profile(name),
            None => Ok(base),
        }
    }

    pub fn from_home(home: impl Into<PathBuf>) -> Self {
        let home = home.into();
        Self {
            config_dir: home.clone(),
            data_dir: home.clone(),
            cache_dir: home.join("cache"),
        }
    }

    pub fn with_profile(&self, profile: &str) -> Result<Self> {
        if !profile
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(Error::Other(format!("非法的 Profile 名称：{profile}")));
        }
        Ok(Self {
            config_dir: self.config_dir.join("profiles").join(profile),
            data_dir: self.data_dir.join("profiles").join(profile),
            cache_dir: self.cache_dir.join("profiles").join(profile),
        })
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.json")
    }

    pub fn dev_credentials_file(&self) -> PathBuf {
        self.config_dir.join("dev-credentials.json")
    }

    pub fn workspace_db(&self) -> PathBuf {
        self.data_dir.join("workspace.db")
    }

    pub fn jira_index_db(&self) -> PathBuf {
        self.data_dir.join("jira-index.db")
    }

    pub fn wiki_index_db(&self) -> PathBuf {
        self.data_dir.join("wiki-index.db")
    }

    pub fn wiki_draft_files_dir(&self) -> PathBuf {
        self.data_dir.join("wiki-draft-files")
    }

    /// 隔离 Git Worktree 托管根目录（`<data_dir>/worktrees`）。
    pub fn worktrees_dir(&self) -> PathBuf {
        self.data_dir.join("worktrees")
    }

    /// 无仓库任务受控沙箱根目录（`<data_dir>/sandboxes`）。
    pub fn sandboxes_dir(&self) -> PathBuf {
        self.data_dir.join("sandboxes")
    }

    /// 本地任务交付物与验证证据归档目录（`<data_dir>/artifacts`）。
    pub fn artifacts_dir(&self) -> PathBuf {
        self.data_dir.join("artifacts")
    }

    /// 本地守护进程运行态元数据文件（`<cache_dir>/daemon.json`，权限 0600）。
    pub fn daemon_meta_file(&self) -> PathBuf {
        self.cache_dir.join("daemon.json")
    }

    /// 本地守护进程 Unix Domain Socket 路径（`<cache_dir>/run/daemon.sock`，与桌面端 `seevon.sock` 物理分离共存）。
    pub fn daemon_socket_path(&self) -> PathBuf {
        let preferred = self.cache_dir.join("run").join("daemon.sock");
        if preferred.as_os_str().len() <= 96 {
            return preferred;
        }
        let mut hasher = DefaultHasher::new();
        self.data_dir.hash(&mut hasher);
        let hash = hasher.finish();
        let user_tag = std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .unwrap_or_else(|_| "user".into())
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .take(16)
            .collect::<String>();
        Path::new("/tmp")
            .join(format!("seevon-{user_tag}"))
            .join(format!("d-{hash:012x}.sock"))
    }

    /// 本地 IPC 元数据文件（包含鉴权 Token、协议端点与宿主 PID，权限 0600）。
    pub fn ipc_endpoint_file(&self) -> PathBuf {
        self.cache_dir.join("ipc-endpoint.json")
    }

    /// Unix Domain Socket 路径；当目录过长超过 `sun_path` 安全上限（96 字节）时自动散列收敛到用户临时目录。
    pub fn ipc_socket_path(&self) -> PathBuf {
        let preferred = self.cache_dir.join("run").join("seevon.sock");
        if preferred.as_os_str().len() <= 96 {
            return preferred;
        }
        let mut hasher = DefaultHasher::new();
        self.data_dir.hash(&mut hasher);
        let hash = hasher.finish();
        let user_tag = std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .unwrap_or_else(|_| "user".into())
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .take(16)
            .collect::<String>();
        Path::new("/tmp")
            .join(format!("seevon-{user_tag}"))
            .join(format!("s-{hash:012x}.sock"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_from_home_and_profile() {
        let paths = AppPaths::from_home("/tmp/seevon-test")
            .with_profile("work")
            .unwrap();
        assert_eq!(
            paths.config_file(),
            PathBuf::from("/tmp/seevon-test/profiles/work/config.json")
        );
        assert_eq!(
            paths.workspace_db(),
            PathBuf::from("/tmp/seevon-test/profiles/work/workspace.db")
        );
        assert!(
            AppPaths::from_home("/tmp/x")
                .with_profile("../bad")
                .is_err()
        );
    }

    #[test]
    fn falls_back_when_socket_path_exceeds_sun_len() {
        let deep = PathBuf::from("/tmp").join("very_long_segment_".repeat(8));
        let paths = AppPaths::from_home(deep);
        assert!(paths.ipc_socket_path().as_os_str().len() <= 96);
    }
}
