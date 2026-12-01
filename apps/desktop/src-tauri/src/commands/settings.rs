//! 设置、连接测试、命令行安装、MCP 策略与外部操作审计命令。

use std::path::PathBuf;

use seevon_application::settings_ops::{self, Settings, SettingsInput};
use seevon_core::{ConnectionInfo, Error, McpAccessConfig, Result, Service};
use seevon_workspace::AuditLogEntry;
use serde::Serialize;
use tauri::State;

use crate::state::AppState;

#[tauri::command]
pub async fn get_settings(state: State<'_, AppState>) -> Result<Settings> {
    settings_ops::get_settings(&state.ctx)
}

#[tauri::command]
pub async fn save_settings(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    input: SettingsInput,
) -> Result<Settings> {
    let prev = state.ctx.config();
    let next = settings_ops::save_settings(&state.ctx, input)?;
    for svc in &next.services {
        if prev.endpoint(svc.service).base_url != svc.base_url {
            super::session::close_login_window(&app, svc.service);
        }
    }
    Ok(next)
}

#[tauri::command]
pub async fn clear_token(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    service: Service,
) -> Result<Settings> {
    super::session::close_login_window(&app, service);
    settings_ops::clear_token(&state.ctx, service)
}

#[tauri::command]
pub async fn test_connection(state: State<'_, AppState>, service: Service) -> Result<ConnectionInfo> {
    settings_ops::test_connection(&state.ctx, service).await
}

#[tauri::command]
pub fn mcp_get_settings(state: State<'_, AppState>) -> McpAccessConfig {
    settings_ops::get_mcp_settings(&state.ctx)
}

#[tauri::command]
pub fn mcp_save_settings(
    state: State<'_, AppState>,
    settings: McpAccessConfig,
) -> Result<McpAccessConfig> {
    settings_ops::save_mcp_settings(&state.ctx, settings)
}

#[tauri::command]
pub async fn audit_logs(state: State<'_, AppState>, limit: Option<usize>) -> Result<Vec<AuditLogEntry>> {
    let n = limit.unwrap_or(50);
    state.ctx.run_ws(move |ws| ws.list_audit_logs(n)).await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CliMcpStatus {
    pub binary_path: Option<String>,
    pub symlink_path: String,
    pub installed_in_local_bin: bool,
    pub local_bin_in_path: bool,
    pub ipc_online: bool,
    pub ipc_socket: String,
    pub mcp_json_snippet: String,
    pub claude_code_command: String,
    pub codex_toml_snippet: String,
}

fn bin_name() -> &'static str {
    if cfg!(windows) { "seevon.exe" } else { "seevon" }
}

fn is_usable_binary(path: &std::path::Path) -> bool {
    path.metadata().is_ok_and(|m| m.is_file() && m.len() > 0)
}

fn find_seevon_binary(app: Option<&tauri::AppHandle>) -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(bin_name());
        if is_usable_binary(&sibling) {
            return Some(sibling);
        }
    }
    if let Some(app) = app
        && let Ok(res_dir) = tauri::Manager::path(app).resource_dir()
    {
        for candidate in [res_dir.join(bin_name()), res_dir.join("binaries").join(bin_name())] {
            if is_usable_binary(&candidate) {
                return Some(candidate);
            }
        }
    }
    // 仅在开发构建下回退查找本地仓库 cargo target 目录；正式安装包一律从随包 sidecar / 资源目录解析
    #[cfg(debug_assertions)]
    {
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        if let Some(repo_root) = manifest_dir.parent().and_then(|p| p.parent()) {
            for profile in ["release", "debug"] {
                let candidate = repo_root.join("target").join(profile).join(bin_name());
                if is_usable_binary(&candidate) {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn user_local_bin_target() -> Result<PathBuf> {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .ok_or_else(|| Error::Other("无法解析用户主目录".into()))?;
    Ok(home.join(".local").join("bin").join(bin_name()))
}

#[tauri::command]
pub fn cli_mcp_status(app: tauri::AppHandle, state: State<'_, AppState>) -> Result<CliMcpStatus> {
    let binary = find_seevon_binary(Some(&app));
    let symlink = user_local_bin_target()?;
    let installed_in_local_bin = symlink.exists();
    let local_bin_dir = symlink.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let local_bin_in_path = std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|p| p == local_bin_dir));
    let cmd_display = if installed_in_local_bin && local_bin_in_path {
        "seevon".to_string()
    } else if installed_in_local_bin {
        symlink.to_string_lossy().into_owned()
    } else {
        binary
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| "seevon".into())
    };

    let mcp_json_snippet = serde_json::to_string_pretty(&serde_json::json!({
        "mcpServers": {
            "seevon": {
                "command": cmd_display,
                "args": ["mcp", "serve"]
            }
        }
    }))
    .unwrap_or_default();
    let claude_code_command = format!("claude mcp add seevon -- \"{cmd_display}\" mcp serve");
    let codex_toml_snippet = format!(
        "[mcp_servers.seevon]\ncommand = \"{}\"\nargs = [\"mcp\", \"serve\"]",
        cmd_display.replace('\\', "\\\\")
    );

    Ok(CliMcpStatus {
        binary_path: binary.map(|p| p.to_string_lossy().into_owned()),
        symlink_path: symlink.to_string_lossy().into_owned(),
        installed_in_local_bin,
        local_bin_in_path,
        ipc_online: state.ctx.paths.ipc_endpoint_file().is_file(),
        ipc_socket: state.ctx.paths.ipc_socket_path().to_string_lossy().into_owned(),
        mcp_json_snippet,
        claude_code_command,
        codex_toml_snippet,
    })
}

#[tauri::command]
pub fn cli_install_path(app: tauri::AppHandle, state: State<'_, AppState>) -> Result<CliMcpStatus> {
    let binary = find_seevon_binary(Some(&app)).ok_or_else(|| {
        Error::Other("尚未找到随包安装的 seevon 命令行组件，请重新安装桌面应用或运行 `cargo build -p seevon-cli`".into())
    })?;
    let target = user_local_bin_target()?;
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if target.exists() || target.symlink_metadata().is_ok() {
        let _ = std::fs::remove_file(&target);
    }
    #[cfg(unix)]
    {
        // AppImage 运行在临时 FUSE 挂载目录下，退出即卸载，需直接复制可执行文件而非建软链
        if binary.to_string_lossy().starts_with("/tmp/.mount_")
            || std::env::var_os("APPIMAGE").is_some()
        {
            std::fs::copy(&binary, &target)?;
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755));
        } else {
            std::os::unix::fs::symlink(&binary, &target)?;
        }
    }
    #[cfg(not(unix))]
    std::fs::copy(&binary, &target)?;
    cli_mcp_status(app, state)
}
