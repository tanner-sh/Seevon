//! macOS 的静态右键菜单使用系统菜单（见 src/components/ContextMenu.tsx）。
//!
//! 从资源表取得菜单后再弹出，避免菜单可见时长期占用资源表。

use seevon_core::{Error, Result};
use tauri::menu::{ContextMenu, Menu};
use tauri::{LogicalPosition, Manager, ResourceId, Webview, Window};

/// 在窗口中的 (x, y)（逻辑像素）处弹出菜单，菜单关闭后返回。
#[tauri::command]
pub async fn menu_popup(
    webview: Webview,
    window: Window,
    rid: ResourceId,
    x: f64,
    y: f64,
) -> Result<()> {
    let menu = webview
        .resources_table()
        .get::<Menu<tauri::Wry>>(rid)
        .map_err(|e| Error::Other(e.to_string()))?;
    // 弹出菜单会在主线程上等到菜单关闭，这段时间不占用异步任务的线程
    tauri::async_runtime::spawn_blocking(move || menu.popup_at(window, LogicalPosition::new(x, y)))
        .await
        .map_err(|e| Error::Other(e.to_string()))?
        .map_err(|e| Error::Other(e.to_string()))
}
