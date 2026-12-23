//! 客户端版本检测与在线升级编排层：
//! - 封装 `tauri-plugin-updater`（Ed25519 签名校验 + 跨平台原地安装）与 `tauri-plugin-process`；
//! - 复用 `AppConfig.proxy`；后台自动检查静默容错；下载支持进度推送与取消；
//! - 重启安装前联动检查文件传输、本地活跃自主任务与外部守护进程；
//! - 对 Linux `.deb`、macOS 只读/App Translocation 路径、开发构建或未配置验签公钥的构建优雅降级为手动下载提示；
//! - 启动时自动刷新 Windows / Linux AppImage 复制安装的 `seevon` CLI 副本，避免版本漂移。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::redirect::Policy;
use seevon_core::{Error, Result, UpdateConfig};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_updater::{Update, UpdaterExt};
use url::Url;

use crate::state::AppState;

pub const APP_UPDATE_EVENT: &str = "app-update-state";
pub const DEFAULT_UPDATER_ENDPOINT: &str =
    "https://github.com/tanner-sh/Seevon/releases/latest/download/latest.json";
pub const RELEASES_PAGE_URL: &str = "https://github.com/tanner-sh/Seevon/releases";
pub const LATEST_RELEASE_REDIRECT_URL: &str = "https://github.com/tanner-sh/Seevon/releases/latest";

const STARTUP_CHECK_DELAY: Duration = Duration::from_secs(20);
const PERIODIC_CHECK_INTERVAL: Duration = Duration::from_secs(12 * 60 * 60);
const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(120);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AppUpdatePhase {
    Idle,
    Checking,
    UpToDate,
    Available,
    Downloading,
    Ready,
    Installing,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallKind {
    MacosApp,
    WindowsNsis,
    LinuxAppimage,
    LinuxDeb,
    Dev,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppUpdateRelease {
    pub version: String,
    pub current_version: String,
    pub pub_date: Option<String>,
    pub notes: String,
    pub download_url: String,
    pub release_page_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppUpdateProgress {
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppUpdatePreflight {
    pub active_transfers: usize,
    pub active_tasks: usize,
    pub external_daemon_online: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppUpdateState {
    pub current_version: String,
    pub platform_label: String,
    pub install_kind: InstallKind,
    pub can_install_in_app: bool,
    pub install_disabled_reason: Option<String>,
    pub phase: AppUpdatePhase,
    pub last_checked_at: Option<i64>,
    pub release: Option<AppUpdateRelease>,
    pub progress: Option<AppUpdateProgress>,
    pub error: Option<String>,
    pub error_is_silent: bool,
    pub settings: UpdateConfig,
    pub default_endpoint: String,
    pub releases_page_url: String,
}

struct PendingInstall {
    update: Update,
    bytes: Option<Vec<u8>>,
}

struct UpdaterInner {
    snapshot: AppUpdateState,
    pending: Option<PendingInstall>,
    cancel_flag: Option<Arc<AtomicBool>>,
    download_task: Option<tauri::async_runtime::JoinHandle<()>>,
}

pub struct AppUpdater {
    inner: Mutex<UpdaterInner>,
    op_lock: tokio::sync::Mutex<()>,
}

#[derive(Debug, Clone)]
struct InstallCapability {
    platform_label: String,
    install_kind: InstallKind,
    can_install_in_app: bool,
    disabled_reason: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct StaticManifest {
    version: String,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    pub_date: Option<String>,
    #[serde(default)]
    platforms: HashMap<String, StaticManifestPlatform>,
}

#[derive(Debug, Clone, Deserialize)]
struct StaticManifestPlatform {
    url: String,
    #[allow(dead_code)]
    #[serde(default)]
    signature: Option<String>,
}

impl AppUpdater {
    pub fn new(app: &AppHandle, settings: UpdateConfig) -> Self {
        let current_version = app.package_info().version.to_string();
        let pubkey = resolve_pubkey(app);
        let cap = detect_install_capability(
            std::env::current_exe().ok().as_deref(),
            pubkey.is_some(),
            cfg!(debug_assertions) && std::env::var("SEEVON_UPDATER_ALLOW_DEV").ok().as_deref() != Some("1"),
        );

        let snapshot = AppUpdateState {
            current_version,
            platform_label: cap.platform_label,
            install_kind: cap.install_kind,
            can_install_in_app: cap.can_install_in_app,
            install_disabled_reason: cap.disabled_reason,
            phase: AppUpdatePhase::Idle,
            last_checked_at: None,
            release: None,
            progress: None,
            error: None,
            error_is_silent: false,
            settings,
            default_endpoint: DEFAULT_UPDATER_ENDPOINT.into(),
            releases_page_url: RELEASES_PAGE_URL.into(),
        };

        Self {
            inner: Mutex::new(UpdaterInner {
                snapshot,
                pending: None,
                cancel_flag: None,
                download_task: None,
            }),
            op_lock: tokio::sync::Mutex::new(()),
        }
    }

    pub fn snapshot(&self) -> AppUpdateState {
        self.inner.lock().unwrap().snapshot.clone()
    }

    /// 供托盘菜单读取：仅在存在未跳过的新版本或已就绪待重启时返回轻量提示文案。
    pub fn tray_update_label(&self) -> Option<String> {
        let snap = self.snapshot();
        let rel = snap.release.as_ref()?;
        match snap.phase {
            AppUpdatePhase::Ready => Some(format!("重启并更新至 v{}…", rel.version)),
            AppUpdatePhase::Available => {
                if snap
                    .settings
                    .skipped_version
                    .as_deref()
                    .is_some_and(|skip| normalize_version(skip) == normalize_version(&rel.version))
                {
                    None
                } else {
                    Some(format!("发现新版本 v{}…", rel.version))
                }
            }
            AppUpdatePhase::Downloading => Some(format!("正在下载 v{}…", rel.version)),
            _ => None,
        }
    }

    fn emit_snapshot(&self, app: &AppHandle, snap: &AppUpdateState) {
        let _ = app.emit(APP_UPDATE_EVENT, snap);
        crate::tray::refresh_menu(app);
    }

    fn update_snapshot<F>(&self, app: &AppHandle, f: F) -> AppUpdateState
    where
        F: FnOnce(&mut UpdaterInner),
    {
        let snap = {
            let mut guard = self.inner.lock().unwrap();
            f(&mut guard);
            guard.snapshot.clone()
        };
        self.emit_snapshot(app, &snap);
        snap
    }
}

pub fn spawn_background_check_loop(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        // 同步检查并刷新 Windows / Linux AppImage 复制安装的内置 CLI
        let cli_app = app.clone();
        let _ = tauri::async_runtime::spawn_blocking(move || {
            sync_installed_cli_if_needed(&cli_app);
        })
        .await;

        tokio::time::sleep(STARTUP_CHECK_DELAY).await;
        loop {
            let auto_check = app
                .try_state::<AppState>()
                .is_some_and(|s| s.ctx.config().updates.auto_check);
            if auto_check {
                let _ = run_check(&app, true).await;
            }
            tokio::time::sleep(PERIODIC_CHECK_INTERVAL).await;
        }
    });
}

fn resolve_pubkey(app: &AppHandle) -> Option<String> {
    if let Ok(env_key) = std::env::var("SEEVON_UPDATER_PUBKEY") {
        let trimmed = env_key.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    if let Some(compile_key) = option_env!("SEEVON_UPDATER_PUBKEY") {
        let trimmed = compile_key.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    app.config()
        .plugins
        .0
        .get("updater")
        .and_then(|v| v.get("pubkey"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn current_platform_key() -> &'static str {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "darwin-aarch64"
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        "darwin-x86_64"
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        "windows-x86_64"
    }
    #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
    {
        "windows-aarch64"
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        "linux-x86_64"
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        "linux-aarch64"
    }
    #[cfg(not(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "aarch64"),
    )))]
    {
        "unknown"
    }
}

fn platform_display_label() -> &'static str {
    match current_platform_key() {
        "darwin-aarch64" => "macOS (Apple Silicon)",
        "darwin-x86_64" => "macOS (Intel)",
        "windows-x86_64" => "Windows (x64)",
        "windows-aarch64" => "Windows (ARM64)",
        "linux-x86_64" => "Linux (x64)",
        "linux-aarch64" => "Linux (ARM64)",
        _ => "桌面端",
    }
}

fn detect_install_capability(
    current_exe: Option<&Path>,
    has_pubkey: bool,
    is_dev_build: bool,
) -> InstallCapability {
    let platform_label = platform_display_label().to_string();

    if is_dev_build {
        return InstallCapability {
            platform_label,
            install_kind: InstallKind::Dev,
            can_install_in_app: false,
            disabled_reason: Some("当前为本地开发构建，仅支持检测版本，不执行原地覆盖安装。".into()),
        };
    }

    #[cfg(target_os = "macos")]
    {
        let (kind, writable_err) = detect_macos_writability(current_exe);
        let (can_install, reason) = if let Some(msg) = writable_err {
            (false, Some(msg))
        } else if !has_pubkey {
            (
                false,
                Some("当前构建尚未配置在线升级验签公钥，检测到新版本后可前往下载页手动安装。".into()),
            )
        } else {
            (true, None)
        };
        return InstallCapability {
            platform_label,
            install_kind: kind,
            can_install_in_app: can_install,
            disabled_reason: reason,
        };
    }

    #[cfg(target_os = "windows")]
    {
        let _ = current_exe;
        let (can_install, reason) = if !has_pubkey {
            (
                false,
                Some("当前构建尚未配置在线升级验签公钥，检测到新版本后可前往下载页手动安装。".into()),
            )
        } else {
            (true, None)
        };
        return InstallCapability {
            platform_label,
            install_kind: InstallKind::WindowsNsis,
            can_install_in_app: can_install,
            disabled_reason: reason,
        };
    }

    #[cfg(target_os = "linux")]
    {
        let appimage = std::env::var_os("APPIMAGE").filter(|v| !v.is_empty());
        if let Some(appimage_path) = appimage {
            let writable = is_path_writable(Path::new(&appimage_path));
            let (can_install, reason) = if !writable {
                (
                    false,
                    Some("当前账户对 AppImage 所在目录无写入权限，请前往下载页手动替换。".into()),
                )
            } else if !has_pubkey {
                (
                    false,
                    Some("当前构建尚未配置在线升级验签公钥，检测到新版本后可前往下载页手动安装。".into()),
                )
            } else {
                (true, None)
            };
            return InstallCapability {
                platform_label: format!("{platform_label} · AppImage"),
                install_kind: InstallKind::LinuxAppimage,
                can_install_in_app: can_install,
                disabled_reason: reason,
            };
        }
        let _ = current_exe;
        return InstallCapability {
            platform_label: format!("{platform_label} · .deb"),
            install_kind: InstallKind::LinuxDeb,
            can_install_in_app: false,
            disabled_reason: Some(
                "当前为系统包（.deb）安装形态，不支持无提权原地替换，检测到新版本后请下载安装包更新。".into(),
            ),
        };
    }

    #[allow(unreachable_code)]
    InstallCapability {
        platform_label,
        install_kind: InstallKind::Dev,
        can_install_in_app: false,
        disabled_reason: Some("当前平台暂不支持应用内自动安装。".into()),
    }
}

#[cfg(any(target_os = "macos", test))]
fn detect_macos_writability(current_exe: Option<&Path>) -> (InstallKind, Option<String>) {
    let Some(exe) = current_exe else {
        return (InstallKind::MacosApp, None);
    };
    let text = exe.to_string_lossy();
    if text.starts_with("/Volumes/") || text.contains("/AppTranslocation/") {
        return (
            InstallKind::MacosApp,
            Some("当前从只读磁盘映像或临时隔离路径运行，请先将 Seevon 拖入「应用程序」文件夹，或前往下载页手动更新。".into()),
        );
    }
    if let Some(app_bundle) = find_macos_app_bundle(exe)
        && let Some(parent) = app_bundle.parent()
        && !is_dir_writable(parent)
    {
        return (
            InstallKind::MacosApp,
            Some(format!(
                "当前账户对 {} 无写入权限，请手动下载新版本安装包更新。",
                parent.display()
            )),
        );
    }
    (InstallKind::MacosApp, None)
}

#[cfg(any(target_os = "macos", test))]
fn find_macos_app_bundle(exe: &Path) -> Option<PathBuf> {
    exe.ancestors()
        .find(|p| p.extension().is_some_and(|e| e == "app"))
        .map(Path::to_path_buf)
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
fn is_dir_writable(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    let probe = dir.join(format!(".seevon-write-probe-{}", std::process::id()));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

#[cfg(target_os = "linux")]
fn is_path_writable(path: &Path) -> bool {
    path.parent().is_some_and(is_dir_writable)
}

pub fn normalize_version(raw: &str) -> &str {
    raw.trim().trim_start_matches(['v', 'V'])
}

/// 比较两个 SemVer 版本号（`candidate > current` 返回 `true`）。
pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    let parse = |s: &str| -> Option<(u64, u64, u64, String)> {
        let clean = normalize_version(s);
        let (core, pre) = match clean.split_once('-') {
            Some((c, p)) => (c, p.to_string()),
            None => (clean, String::new()),
        };
        let mut parts = core.split('.');
        let major = parts.next()?.parse::<u64>().ok()?;
        let minor = parts.next()?.parse::<u64>().ok()?;
        let patch = parts.next()?.parse::<u64>().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some((major, minor, patch, pre))
    };
    let (Some((cmaj, cmin, cpat, cpre)), Some((nmaj, nmin, npat, npre))) =
        (parse(current), parse(candidate))
    else {
        return false;
    };
    match (nmaj, nmin, npat).cmp(&(cmaj, cmin, cpat)) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => match (cpre.is_empty(), npre.is_empty()) {
            (false, true) => true,
            (true, false) => false,
            (true, true) => false,
            (false, false) => npre > cpre,
        },
    }
}

/// 校验并规范化自定义更新清单地址：正式构建仅允许 `https://`，禁止内嵌账号密码或控制字符。
pub fn validate_custom_endpoint(raw: &str, allow_http_loopback: bool) -> Result<Option<String>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.contains(['\r', '\n', '\0']) {
        return Err(Error::InvalidUrl(trimmed.to_string()));
    }
    let parsed = Url::parse(trimmed).map_err(|_| Error::InvalidUrl(trimmed.to_string()))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(Error::Other("更新源地址中禁止内嵌用户名或密码".into()));
    }
    let host = parsed
        .host_str()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| Error::InvalidUrl(trimmed.to_string()))?;
    match parsed.scheme() {
        "https" => Ok(Some(parsed.to_string())),
        "http"
            if allow_http_loopback
                && matches!(host, "localhost" | "127.0.0.1" | "::1" | "[::1]") =>
        {
            Ok(Some(parsed.to_string()))
        }
        _ => Err(Error::Other(
            "自定义更新源必须使用 HTTPS 协议（https://...）".into(),
        )),
    }
}

fn effective_endpoint(settings: &UpdateConfig) -> Result<Url> {
    if let Ok(env_ep) = std::env::var("SEEVON_UPDATER_ENDPOINT") {
        let trimmed = env_ep.trim();
        if !trimmed.is_empty() {
            let validated = validate_custom_endpoint(trimmed, cfg!(debug_assertions))?
                .ok_or_else(|| Error::InvalidUrl(trimmed.to_string()))?;
            return Url::parse(&validated).map_err(|_| Error::InvalidUrl(validated));
        }
    }
    if let Some(custom) = settings.custom_endpoint.as_deref()
        && let Some(validated) = validate_custom_endpoint(custom, cfg!(debug_assertions))?
    {
        return Url::parse(&validated).map_err(|_| Error::InvalidUrl(validated));
    }
    Url::parse(DEFAULT_UPDATER_ENDPOINT).map_err(|e| Error::Other(e.to_string()))
}

fn build_http_client(proxy: Option<&str>, follow_redirects: bool) -> Result<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .user_agent(concat!("Seevon/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(25))
        .redirect(if follow_redirects {
            Policy::limited(10)
        } else {
            Policy::none()
        });
    if let Some(raw) = proxy.map(str::trim).filter(|p| !p.is_empty()) {
        let parsed = Url::parse(raw).map_err(|_| Error::InvalidUrl(raw.to_string()))?;
        if !matches!(parsed.scheme(), "http" | "https" | "socks5" | "socks5h") {
            return Err(Error::InvalidUrl(raw.to_string()));
        }
        builder = builder.proxy(
            reqwest::Proxy::all(raw).map_err(|_| Error::InvalidUrl(raw.to_string()))?,
        );
    }
    Ok(builder.build()?)
}

fn release_page_for_version(version: &str) -> String {
    let clean = normalize_version(version);
    format!("{RELEASES_PAGE_URL}/tag/v{clean}")
}

/// 静态清单查询（用于降级检查或未启用应用内安装时的版本发现）。
async fn fetch_manifest_fallback(
    endpoint: &Url,
    proxy: Option<&str>,
    current_version: &str,
    platform_key: &str,
) -> Result<Option<AppUpdateRelease>> {
    let client = build_http_client(proxy, true)?;
    let resp = client.get(endpoint.clone()).send().await?;
    if resp.status().is_success() {
        let manifest: StaticManifest = resp.json().await.map_err(|e| {
            Error::Other(format!("解析更新清单失败：{e}"))
        })?;
        let candidate = normalize_version(&manifest.version).to_string();
        if !is_newer_version(current_version, &candidate) {
            return Ok(None);
        }
        let download_url = manifest
            .platforms
            .get(platform_key)
            .map(|p| p.url.clone())
            .unwrap_or_else(|| release_page_for_version(&candidate));
        return Ok(Some(AppUpdateRelease {
            version: candidate.clone(),
            current_version: current_version.to_string(),
            pub_date: manifest.pub_date,
            notes: manifest.notes.unwrap_or_default(),
            download_url,
            release_page_url: release_page_for_version(&candidate),
        }));
    }

    // 兼容尚未发布 latest.json 的历史 Release：通过 /releases/latest 302 Location 识别最新标签（不消耗 GitHub API 限额）
    if resp.status() == reqwest::StatusCode::NOT_FOUND
        && endpoint.as_str() == DEFAULT_UPDATER_ENDPOINT
    {
        return fetch_latest_tag_redirect(LATEST_RELEASE_REDIRECT_URL, proxy, current_version).await;
    }

    Err(Error::Other(format!(
        "检查更新失败（HTTP {}）",
        resp.status().as_u16()
    )))
}

async fn fetch_latest_tag_redirect(
    redirect_url: &str,
    proxy: Option<&str>,
    current_version: &str,
) -> Result<Option<AppUpdateRelease>> {
    let client = build_http_client(proxy, false)?;
    let resp = client.head(redirect_url).send().await?;
    let Some(location) = resp
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|v| v.to_str().ok())
    else {
        return Ok(None);
    };
    let Some(tag) = extract_tag_from_release_location(location) else {
        return Ok(None);
    };
    let candidate = normalize_version(&tag).to_string();
    if !is_newer_version(current_version, &candidate) {
        return Ok(None);
    }
    let page_url = release_page_for_version(&candidate);
    Ok(Some(AppUpdateRelease {
        version: candidate,
        current_version: current_version.to_string(),
        pub_date: None,
        notes: String::new(),
        download_url: page_url.clone(),
        release_page_url: page_url,
    }))
}

fn extract_tag_from_release_location(location: &str) -> Option<String> {
    let (_, after) = location.rsplit_once("/releases/tag/")?;
    let tag = after.split(['?', '#']).next()?.trim();
    if tag.is_empty() {
        None
    } else {
        Some(tag.to_string())
    }
}

pub async fn run_check(app: &AppHandle, silent: bool) -> Result<AppUpdateState> {
    let updater = app.state::<AppUpdater>();
    let _guard = updater.op_lock.lock().await;

    // 若已处于下载中、就绪待重启或安装中，后台静默检查不打断当前流程
    {
        let snap = updater.snapshot();
        if matches!(
            snap.phase,
            AppUpdatePhase::Downloading | AppUpdatePhase::Ready | AppUpdatePhase::Installing
        ) {
            return Ok(snap);
        }
    }

    let (settings, proxy) = {
        let cfg = app.state::<AppState>().ctx.config();
        (cfg.updates, cfg.proxy)
    };
    let endpoint = match effective_endpoint(&settings) {
        Ok(ep) => ep,
        Err(err) => {
            let snap = updater.update_snapshot(app, |inner| {
                inner.snapshot.settings = settings.clone();
                inner.snapshot.phase = AppUpdatePhase::Error;
                inner.snapshot.error = Some(err.to_string());
                inner.snapshot.error_is_silent = silent;
            });
            return if silent { Ok(snap) } else { Err(err) };
        }
    };

    updater.update_snapshot(app, |inner| {
        inner.snapshot.settings = settings.clone();
        inner.snapshot.phase = AppUpdatePhase::Checking;
        inner.snapshot.error = None;
        inner.snapshot.error_is_silent = false;
    });

    let now_ms = chrono::Utc::now().timestamp_millis();
    let current_version = updater.snapshot().current_version;
    let can_install = updater.snapshot().can_install_in_app;
    let pubkey = resolve_pubkey(app);

    // 具备应用内安装能力且配置了公钥时，优先使用 tauri-plugin-updater 拉取并绑定 Update 实例
    if can_install && let Some(pubkey_str) = pubkey {
        let mut builder = app
            .updater_builder()
            .pubkey(pubkey_str)
            .timeout(Duration::from_secs(25));
        if let Some(raw_proxy) = proxy.as_deref().map(str::trim).filter(|p| !p.is_empty())
            && let Ok(proxy_url) = Url::parse(raw_proxy)
        {
            builder = builder.proxy(proxy_url);
        }
        let check_result: std::result::Result<Option<Update>, String> = match builder
            .endpoints(vec![endpoint.clone()])
            .and_then(|b| b.build())
        {
            Ok(u) => u.check().await.map_err(|e| e.to_string()),
            Err(e) => Err(e.to_string()),
        };

        match check_result {
            Ok(Some(update)) => {
                let ver = normalize_version(&update.version).to_string();
                let rel = AppUpdateRelease {
                    version: ver.clone(),
                    current_version,
                    pub_date: update.date.map(|d| d.to_string()),
                    notes: update.body.clone().unwrap_or_default(),
                    download_url: update.download_url.to_string(),
                    release_page_url: release_page_for_version(&ver),
                };
                let should_auto_download = settings.auto_download
                    && settings
                        .skipped_version
                        .as_deref()
                        .is_none_or(|skip| normalize_version(skip) != ver);
                let snap = updater.update_snapshot(app, |inner| {
                    inner.snapshot.last_checked_at = Some(now_ms);
                    inner.snapshot.phase = AppUpdatePhase::Available;
                    inner.snapshot.release = Some(rel);
                    inner.snapshot.progress = None;
                    inner.snapshot.error = None;
                    inner.snapshot.error_is_silent = false;
                    inner.pending = Some(PendingInstall {
                        update,
                        bytes: None,
                    });
                });
                drop(_guard);
                if should_auto_download {
                    let _ = start_download(app).await;
                    return Ok(app.state::<AppUpdater>().snapshot());
                }
                return Ok(snap);
            }
            Ok(None) => {
                let snap = updater.update_snapshot(app, |inner| {
                    inner.snapshot.last_checked_at = Some(now_ms);
                    inner.snapshot.phase = AppUpdatePhase::UpToDate;
                    inner.snapshot.release = None;
                    inner.snapshot.progress = None;
                    inner.snapshot.error = None;
                    inner.snapshot.error_is_silent = false;
                    inner.pending = None;
                });
                return Ok(snap);
            }
            Err(err_msg) => {
                // 如果默认地址尚未发布 latest.json（404），尝试退回到 /releases/latest 仅做版本发现
                if endpoint.as_str() == DEFAULT_UPDATER_ENDPOINT
                    && (err_msg.contains("404") || err_msg.contains("Not Found"))
                    && let Ok(fallback) =
                        fetch_latest_tag_redirect(LATEST_RELEASE_REDIRECT_URL, proxy.as_deref(), &current_version).await
                {
                    let snap = updater.update_snapshot(app, |inner| {
                        inner.snapshot.last_checked_at = Some(now_ms);
                        inner.snapshot.progress = None;
                        inner.snapshot.error = None;
                        inner.snapshot.error_is_silent = false;
                        inner.pending = None;
                        if let Some(rel) = fallback {
                            inner.snapshot.can_install_in_app = false;
                            inner.snapshot.install_disabled_reason = Some(
                                "远端该版本未附带在线升级签名清单，请前往下载页手动获取安装包。".into(),
                            );
                            inner.snapshot.phase = AppUpdatePhase::Available;
                            inner.snapshot.release = Some(rel);
                        } else {
                            inner.snapshot.phase = AppUpdatePhase::UpToDate;
                            inner.snapshot.release = None;
                        }
                    });
                    return Ok(snap);
                }

                let friendly = format_updater_error(&err_msg);
                let snap = updater.update_snapshot(app, |inner| {
                    inner.snapshot.last_checked_at = Some(now_ms);
                    inner.snapshot.phase = AppUpdatePhase::Error;
                    inner.snapshot.error = Some(friendly.clone());
                    inner.snapshot.error_is_silent = silent;
                });
                return if silent {
                    Ok(snap)
                } else {
                    Err(Error::Other(friendly))
                };
            }
        }
    }

    // 降级路径（Linux .deb / macOS 只读目录 / 开发构建 / 尚未配置验签公钥）：纯版本检测
    match fetch_manifest_fallback(
        &endpoint,
        proxy.as_deref(),
        &current_version,
        current_platform_key(),
    )
    .await
    {
        Ok(Some(rel)) => {
            let snap = updater.update_snapshot(app, |inner| {
                inner.snapshot.last_checked_at = Some(now_ms);
                inner.snapshot.phase = AppUpdatePhase::Available;
                inner.snapshot.release = Some(rel);
                inner.snapshot.progress = None;
                inner.snapshot.error = None;
                inner.snapshot.error_is_silent = false;
                inner.pending = None;
            });
            Ok(snap)
        }
        Ok(None) => {
            let snap = updater.update_snapshot(app, |inner| {
                inner.snapshot.last_checked_at = Some(now_ms);
                inner.snapshot.phase = AppUpdatePhase::UpToDate;
                inner.snapshot.release = None;
                inner.snapshot.progress = None;
                inner.snapshot.error = None;
                inner.snapshot.error_is_silent = false;
                inner.pending = None;
            });
            Ok(snap)
        }
        Err(err) => {
            let friendly = format_updater_error(&err.to_string());
            let snap = updater.update_snapshot(app, |inner| {
                inner.snapshot.last_checked_at = Some(now_ms);
                inner.snapshot.phase = AppUpdatePhase::Error;
                inner.snapshot.error = Some(friendly.clone());
                inner.snapshot.error_is_silent = silent;
            });
            if silent {
                Ok(snap)
            } else {
                Err(Error::Other(friendly))
            }
        }
    }
}

pub async fn start_download(app: &AppHandle) -> Result<AppUpdateState> {
    let updater = app.state::<AppUpdater>();
    let _guard = updater.op_lock.lock().await;

    let (update, can_install, disabled_reason) = {
        let guard = updater.inner.lock().unwrap();
        if guard.snapshot.phase == AppUpdatePhase::Downloading
            || guard.snapshot.phase == AppUpdatePhase::Ready
        {
            return Ok(guard.snapshot.clone());
        }
        let u = guard.pending.as_ref().map(|p| p.update.clone());
        (
            u,
            guard.snapshot.can_install_in_app,
            guard.snapshot.install_disabled_reason.clone(),
        )
    };

    if !can_install {
        return Err(Error::Other(
            disabled_reason.unwrap_or_else(|| "当前安装形态不支持应用内直接下载更新".into()),
        ));
    }
    let Some(update) = update else {
        return Err(Error::Other("当前没有可下载的新版本，请先检查更新".into()));
    };

    let cancel_flag = Arc::new(AtomicBool::new(false));
    let cancel_for_task = cancel_flag.clone();
    let app_handle = app.clone();

    let snap = updater.update_snapshot(app, |inner| {
        inner.snapshot.phase = AppUpdatePhase::Downloading;
        inner.snapshot.progress = Some(AppUpdateProgress {
            downloaded_bytes: 0,
            total_bytes: None,
        });
        inner.snapshot.error = None;
        inner.snapshot.error_is_silent = false;
        inner.cancel_flag = Some(cancel_flag);
    });

    let task = tauri::async_runtime::spawn(async move {
        let mut downloaded: u64 = 0;
        let mut last_emit = Instant::now() - PROGRESS_EMIT_INTERVAL;
        let app_chunk = app_handle.clone();
        let cancel_chunk = cancel_for_task.clone();

        let result = update
            .download(
                move |chunk_len, content_len| {
                    if cancel_chunk.load(Ordering::SeqCst) {
                        return;
                    }
                    downloaded = downloaded.saturating_add(chunk_len as u64);
                    if last_emit.elapsed() >= PROGRESS_EMIT_INTERVAL {
                        last_emit = Instant::now();
                        let st = app_chunk.state::<AppUpdater>();
                        let snap = {
                            let mut guard = st.inner.lock().unwrap();
                            if guard.snapshot.phase == AppUpdatePhase::Downloading {
                                guard.snapshot.progress = Some(AppUpdateProgress {
                                    downloaded_bytes: downloaded,
                                    total_bytes: content_len,
                                });
                            }
                            guard.snapshot.clone()
                        };
                        let _ = app_chunk.emit(APP_UPDATE_EVENT, &snap);
                    }
                },
                || {},
            )
            .await;

        if cancel_for_task.load(Ordering::SeqCst) {
            return;
        }

        let st = app_handle.state::<AppUpdater>();
        match result {
            Ok(bytes) => {
                let total = bytes.len() as u64;
                st.update_snapshot(&app_handle, |inner| {
                    inner.cancel_flag = None;
                    inner.download_task = None;
                    if let Some(pending) = inner.pending.as_mut() {
                        pending.bytes = Some(bytes);
                    }
                    inner.snapshot.phase = AppUpdatePhase::Ready;
                    inner.snapshot.progress = Some(AppUpdateProgress {
                        downloaded_bytes: total,
                        total_bytes: Some(total),
                    });
                    inner.snapshot.error = None;
                    inner.snapshot.error_is_silent = false;
                });
            }
            Err(err) => {
                let friendly = format_updater_error(&err.to_string());
                st.update_snapshot(&app_handle, |inner| {
                    inner.cancel_flag = None;
                    inner.download_task = None;
                    inner.snapshot.phase = AppUpdatePhase::Error;
                    inner.snapshot.error = Some(friendly);
                    inner.snapshot.error_is_silent = false;
                });
            }
        }
    });

    updater.inner.lock().unwrap().download_task = Some(task);
    Ok(snap)
}

pub fn cancel_download(app: &AppHandle) -> AppUpdateState {
    let updater = app.state::<AppUpdater>();
    updater.update_snapshot(app, |inner| {
        if let Some(flag) = inner.cancel_flag.take() {
            flag.store(true, Ordering::SeqCst);
        }
        if let Some(handle) = inner.download_task.take() {
            handle.abort();
        }
        inner.snapshot.progress = None;
        if inner.snapshot.release.is_some() {
            inner.snapshot.phase = AppUpdatePhase::Available;
        } else {
            inner.snapshot.phase = AppUpdatePhase::Idle;
        }
    })
}

pub fn compute_preflight(app: &AppHandle) -> AppUpdatePreflight {
    let active_transfers = app
        .try_state::<crate::transfers::Transfers>()
        .map_or(0, |t| t.count());
    let active_tasks = crate::tray::active_running_task_count(app);
    let external_daemon_online = app
        .try_state::<AppState>()
        .is_some_and(|s| s.ctx.is_external_daemon_online());
    AppUpdatePreflight {
        active_transfers,
        active_tasks,
        external_daemon_online,
    }
}

pub async fn install_and_restart(app: &AppHandle, force: bool) -> Result<()> {
    let preflight = compute_preflight(app);
    if !force && (preflight.active_transfers > 0 || preflight.active_tasks > 0) {
        return Err(Error::Other(format!(
            "当前有 {} 个文件正在传输、{} 个自主任务正在运行，请确认后再重启更新",
            preflight.active_transfers, preflight.active_tasks
        )));
    }

    let updater = app.state::<AppUpdater>();
    let (update, bytes) = {
        let mut guard = updater.inner.lock().unwrap();
        let Some(pending) = guard.pending.as_ref() else {
            return Err(Error::Other("尚未下载待安装的新版本".into()));
        };
        let Some(bytes) = pending.bytes.clone() else {
            return Err(Error::Other("安装包尚未下载完成".into()));
        };
        let u = pending.update.clone();
        guard.snapshot.phase = AppUpdatePhase::Installing;
        let snap = guard.snapshot.clone();
        drop(guard);
        updater.emit_snapshot(app, &snap);
        (u, bytes)
    };

    // 若外部独立守护进程在线，先优雅停止，避免重启后新版桌面端连着旧版 Daemon
    if preflight.external_daemon_online
        && let Some(state) = app.try_state::<AppState>()
    {
        let _ = seevon_application::intelligence::request_daemon_stop(&state.ctx).await;
    }

    // 放行 tray 退出确认守卫，避免安装器退出进程时二次弹窗
    crate::tray::EXIT_CONFIRMED.store(true, Ordering::SeqCst);

    // 在原地替换 .app bundle 之前捕获当前包路径，避免 swap 后重新解析路径失效
    #[cfg(target_os = "macos")]
    let macos_relaunch_bundle = tauri::process::current_binary(&app.env())
        .ok()
        .or_else(|| std::env::current_exe().ok())
        .and_then(|exe| resolve_macos_relaunch_bundle(Some(&exe)));

    if let Err(err) = update.install(&bytes) {
        crate::tray::EXIT_CONFIRMED.store(false, Ordering::SeqCst);
        let friendly = format_updater_error(&err.to_string());
        updater.update_snapshot(app, |inner| {
            inner.snapshot.phase = AppUpdatePhase::Error;
            inner.snapshot.error = Some(friendly.clone());
            inner.snapshot.error_is_silent = false;
        });
        return Err(Error::Other(friendly));
    }

    // macOS：规避 Tauri 2.12.x `app.restart()` 在旧进程未退出时执行 `open -n -g` 导致 Dock 出现第二个未固定图标的问题
    #[cfg(target_os = "macos")]
    if let Some(bundle) = macos_relaunch_bundle {
        let extra_args = filter_macos_relaunch_args(app.env().args_os.iter().skip(1));
        if spawn_macos_relaunch_helper(std::process::id(), &bundle, &extra_args).is_ok() {
            app.exit(0);
            return Ok(());
        }
    }

    app.restart();
}

#[cfg(any(target_os = "macos", test))]
fn resolve_macos_relaunch_bundle(exe: Option<&Path>) -> Option<PathBuf> {
    let exe = exe?;
    let macos_dir = exe.parent()?;
    if macos_dir.file_name() != Some(std::ffi::OsStr::new("MacOS")) {
        return None;
    }
    let contents_dir = macos_dir.parent()?;
    if contents_dir.file_name() != Some(std::ffi::OsStr::new("Contents")) {
        return None;
    }
    let bundle = contents_dir.parent()?;
    if bundle.extension() != Some(std::ffi::OsStr::new("app")) {
        return None;
    }
    Some(bundle.to_path_buf())
}

#[cfg(any(target_os = "macos", test))]
fn filter_macos_relaunch_args<I, S>(args: I) -> Vec<std::ffi::OsString>
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    args.into_iter()
        .map(|a| a.as_ref().to_os_string())
        .filter(|a| !a.to_string_lossy().starts_with("-psn_"))
        .collect()
}

#[cfg(target_os = "macos")]
const MACOS_RELAUNCH_SCRIPT: &str = r#"
pid="$1"
opener="$2"
bundle="$3"
shift 3
i=0
while kill -0 "$pid" 2>/dev/null; do
  i=$((i + 1))
  if [ "$i" -ge 100 ]; then
    break
  fi
  sleep 0.1
done
sleep 0.2
if [ "$#" -gt 0 ]; then
  exec "$opener" "$bundle" --args "$@"
else
  exec "$opener" "$bundle"
fi
"#;

#[cfg(target_os = "macos")]
fn build_macos_relaunch_command(
    pid: u32,
    opener: &Path,
    bundle: &Path,
    extra_args: &[std::ffi::OsString],
) -> std::process::Command {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    let mut cmd = Command::new("/bin/sh");
    cmd.arg("-c")
        .arg(MACOS_RELAUNCH_SCRIPT)
        .arg("seevon-relaunch")
        .arg(pid.to_string())
        .arg(opener)
        .arg(bundle)
        .args(extra_args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    cmd
}

#[cfg(target_os = "macos")]
fn spawn_macos_relaunch_helper(
    pid: u32,
    bundle: &Path,
    extra_args: &[std::ffi::OsString],
) -> std::io::Result<()> {
    build_macos_relaunch_command(pid, Path::new("/usr/bin/open"), bundle, extra_args)
        .spawn()
        .map(|_| ())
}

fn format_updater_error(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("signature") || lower.contains("minisign") || lower.contains("verify") {
        format!("安装包数字签名校验失败，已中止更新以保护安全：{raw}")
    } else if lower.contains("timed out") || lower.contains("timeout") {
        "连接更新服务器超时，请检查网络或代理设置后重试。".into()
    } else if lower.contains("dns")
        || lower.contains("connect")
        || lower.contains("network")
        || lower.contains("error sending request")
    {
        "无法连接更新服务器，请检查网络连接或在「设置 → 网络」配置代理。".into()
    } else {
        raw.to_string()
    }
}

/// 启动时自动同步通过“复制”安装的 `seevon` CLI（Windows / Linux AppImage），避免应用更新后 CLI 停留在旧版。
fn sync_installed_cli_if_needed(app: &AppHandle) {
    let Some(bundled) = crate::commands::settings::find_bundled_seevon_binary(Some(app)) else {
        return;
    };
    let Ok(installed) = crate::commands::settings::installed_cli_target() else {
        return;
    };
    let Ok(meta) = std::fs::symlink_metadata(&installed) else {
        return;
    };
    // 软链模式（macOS / Linux .deb）会自动指向新版二进制，无需复制
    if meta.file_type().is_symlink() || !meta.is_file() {
        return;
    }
    if file_sha256(&bundled).ok() == file_sha256(&installed).ok() {
        return;
    }
    let tmp = installed.with_extension("seevon-tmp");
    if std::fs::copy(&bundled, &tmp).is_ok() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755));
        }
        if std::fs::rename(&tmp, &installed).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

fn file_sha256(path: &Path) -> std::io::Result<[u8; 32]> {
    let bytes = std::fs::read(path)?;
    let digest = Sha256::digest(&bytes);
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    Ok(out)
}

// ==================== Tauri 命令 ====================

#[tauri::command]
pub fn app_update_state(updater: State<'_, AppUpdater>) -> AppUpdateState {
    updater.snapshot()
}

#[tauri::command]
pub fn app_update_save_settings(
    app: AppHandle,
    state: State<'_, AppState>,
    updater: State<'_, AppUpdater>,
    settings: UpdateConfig,
) -> Result<AppUpdateState> {
    let custom_endpoint = match settings.custom_endpoint.as_deref() {
        Some(raw) => validate_custom_endpoint(raw, cfg!(debug_assertions))?,
        None => None,
    };
    let skipped_version = settings
        .skipped_version
        .as_deref()
        .map(normalize_version)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let normalized = UpdateConfig {
        auto_check: settings.auto_check,
        auto_download: settings.auto_download,
        skipped_version,
        custom_endpoint,
    };

    let mut cfg = state.ctx.config();
    cfg.updates = normalized.clone();
    state.ctx.update_config(cfg)?;
    state
        .ctx
        .emit_empty(seevon_application::SETTINGS_CHANGED_EVENT);

    let snap = updater.update_snapshot(&app, |inner| {
        inner.snapshot.settings = normalized;
    });
    Ok(snap)
}

#[tauri::command]
pub async fn app_update_check(app: AppHandle) -> Result<AppUpdateState> {
    run_check(&app, false).await
}

#[tauri::command]
pub async fn app_update_download(app: AppHandle) -> Result<AppUpdateState> {
    start_download(&app).await
}

#[tauri::command]
pub fn app_update_cancel(app: AppHandle) -> AppUpdateState {
    cancel_download(&app)
}

#[tauri::command]
pub fn app_update_preflight(app: AppHandle) -> AppUpdatePreflight {
    compute_preflight(&app)
}

#[tauri::command]
pub async fn app_update_install(app: AppHandle, force: Option<bool>) -> Result<()> {
    install_and_restart(&app, force.unwrap_or(false)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn compares_semver_versions_accurately() {
        assert!(is_newer_version("0.1.12", "0.1.13"));
        assert!(is_newer_version("0.1.12", "v0.2.0"));
        assert!(is_newer_version("0.1.12-beta.1", "0.1.12"));
        assert!(!is_newer_version("0.1.12", "0.1.12"));
        assert!(!is_newer_version("0.1.12", "0.1.11"));
        assert!(!is_newer_version("0.1.12", "0.1.12-beta.1"));
        assert!(!is_newer_version("0.1.12", "not-a-version"));
    }

    #[test]
    fn validates_custom_endpoints_strictly() {
        assert_eq!(validate_custom_endpoint("   ", false).unwrap(), None);
        assert_eq!(
            validate_custom_endpoint("https://mirror.example.com/latest.json", false)
                .unwrap()
                .as_deref(),
            Some("https://mirror.example.com/latest.json")
        );
        assert!(validate_custom_endpoint("http://mirror.example.com/latest.json", false).is_err());
        assert!(validate_custom_endpoint("http://127.0.0.1:8080/latest.json", false).is_err());
        assert!(validate_custom_endpoint("http://127.0.0.1:8080/latest.json", true).is_ok());
        assert!(validate_custom_endpoint("https://user:pass@mirror.example.com/latest.json", false).is_err());
    }

    #[test]
    fn extracts_tag_from_github_release_redirect_location() {
        assert_eq!(
            extract_tag_from_release_location("https://github.com/tanner-sh/Seevon/releases/tag/v0.1.13"),
            Some("v0.1.13".into())
        );
        assert_eq!(
            extract_tag_from_release_location("/tanner-sh/Seevon/releases/tag/v0.2.0?foo=1"),
            Some("v0.2.0".into())
        );
        assert_eq!(
            extract_tag_from_release_location("https://github.com/tanner-sh/Seevon/releases"),
            None
        );
    }

    #[test]
    fn detects_macos_readonly_dmg_and_translocation_paths() {
        let (_, dmg_err) = detect_macos_writability(Some(Path::new(
            "/Volumes/Seevon/Seevon.app/Contents/MacOS/seevon-desktop",
        )));
        assert!(dmg_err.is_some());

        let (_, trans_err) = detect_macos_writability(Some(Path::new(
            "/private/var/folders/xx/AppTranslocation/ABC/d/Seevon.app/Contents/MacOS/seevon-desktop",
        )));
        assert!(trans_err.is_some());
    }

    #[test]
    fn resolves_macos_relaunch_bundle_and_filters_psn_args() {
        assert_eq!(
            resolve_macos_relaunch_bundle(Some(Path::new(
                "/Applications/Seevon.app/Contents/MacOS/seevon-desktop"
            ))),
            Some(PathBuf::from("/Applications/Seevon.app"))
        );
        assert_eq!(
            resolve_macos_relaunch_bundle(Some(Path::new(
                "/Users/demo/My Apps/Seevon Beta.app/Contents/MacOS/seevon-desktop"
            ))),
            Some(PathBuf::from("/Users/demo/My Apps/Seevon Beta.app"))
        );
        assert_eq!(
            resolve_macos_relaunch_bundle(Some(Path::new("/tmp/target/debug/seevon-desktop"))),
            None
        );
        assert_eq!(
            resolve_macos_relaunch_bundle(Some(Path::new("/tmp/Fake.app/seevon-desktop"))),
            None
        );

        let filtered = filter_macos_relaunch_args([
            "-psn_0_123456",
            "--profile",
            "work",
            "--flag=1",
        ]);
        assert_eq!(
            filtered,
            vec![
                std::ffi::OsString::from("--profile"),
                std::ffi::OsString::from("work"),
                std::ffi::OsString::from("--flag=1"),
            ]
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_relaunch_helper_waits_for_pid_exit_and_opens_without_new_instance_flag() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!("seevon-relaunch-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let opener = dir.join("fake-open.sh");
        let log_file = dir.join("open-args.txt");
        let bundle = dir.join("My 'Seevon' App.app");
        std::fs::create_dir_all(&bundle).unwrap();

        let script = format!(
            "#!/bin/sh\nfor arg in \"$@\"; do\n  printf '%s\\n' \"$arg\"\ndone > \"{}\"\n",
            log_file.display()
        );
        std::fs::write(&opener, script).unwrap();
        std::fs::set_permissions(&opener, std::fs::Permissions::from_mode(0o755)).unwrap();

        // 模拟旧进程：存活约 250ms 后退出，验证 helper 会等待其退出再拉起新实例
        let mut old_proc = std::process::Command::new("/bin/sleep")
            .arg("0.25")
            .spawn()
            .unwrap();
        let old_pid = old_proc.id();
        let started = Instant::now();

        let mut helper = build_macos_relaunch_command(
            old_pid,
            &opener,
            &bundle,
            &[std::ffi::OsString::from("--open-settings")],
        )
        .spawn()
        .unwrap();

        // 立刻回收旧进程，确保不会以僵尸态阻塞 kill -0
        let old_status = old_proc.wait().unwrap();
        assert!(old_status.success());

        let helper_status = helper.wait().unwrap();
        assert!(helper_status.success());
        assert!(
            started.elapsed() >= Duration::from_millis(350),
            "helper should wait for old PID exit plus LaunchServices settle delay"
        );

        let recorded = std::fs::read_to_string(&log_file).unwrap();
        let lines: Vec<&str> = recorded.lines().collect();
        assert_eq!(
            lines,
            vec![
                bundle.to_string_lossy().as_ref(),
                "--args",
                "--open-settings",
            ]
        );
        assert!(!lines.contains(&"-n"));
        assert!(!lines.contains(&"-g"));

        // 无额外参数时不附带 `--args`
        let _ = std::fs::remove_file(&log_file);
        let status_no_args = build_macos_relaunch_command(999_999_999, &opener, &bundle, &[])
            .status()
            .unwrap();
        assert!(status_no_args.success());
        let recorded_no_args = std::fs::read_to_string(&log_file).unwrap();
        let lines_no_args: Vec<&str> = recorded_no_args.lines().collect();
        assert_eq!(lines_no_args, vec![bundle.to_string_lossy().as_ref()]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn fallback_manifest_fetch_detects_newer_version_and_redirect() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            for _ in 0..2 {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                if req.starts_with("GET /latest.json") {
                    let body = serde_json::json!({
                        "version": "0.2.0",
                        "notes": "新增在线升级支持",
                        "pub_date": "2026-12-20T00:00:00Z",
                        "platforms": {
                            "darwin-aarch64": {
                                "url": "https://example.com/Seevon.app.tar.gz",
                                "signature": "sig"
                            }
                        }
                    })
                    .to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                } else {
                    let resp = "HTTP/1.1 302 Found\r\nLocation: https://github.com/tanner-sh/Seevon/releases/tag/v0.3.1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = stream.write_all(resp.as_bytes()).await;
                }
            }
        });

        let ep = Url::parse(&format!("http://{addr}/latest.json")).unwrap();
        let found = fetch_manifest_fallback(&ep, None, "0.1.12", "darwin-aarch64")
            .await
            .unwrap()
            .expect("should find 0.2.0");
        assert_eq!(found.version, "0.2.0");
        assert_eq!(found.notes, "新增在线升级支持");
        assert_eq!(found.download_url, "https://example.com/Seevon.app.tar.gz");

        let redir = fetch_latest_tag_redirect(&format!("http://{addr}/releases/latest"), None, "0.2.0")
            .await
            .unwrap()
            .expect("should find 0.3.1 via redirect");
        assert_eq!(redir.version, "0.3.1");

        srv.abort();
    }
}
