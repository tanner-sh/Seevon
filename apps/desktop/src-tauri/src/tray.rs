//! 托盘（macOS 菜单栏）图标与退出保护：关闭窗口后应用留在后台，从这里重新打开或直接执行常用操作；
//! 退出时检查文件传输和本地自主任务。

use std::sync::atomic::{AtomicBool, Ordering};

use seevon_domain::TaskStatus;
use tauri::image::Image;
use tauri::menu::MenuBuilder;
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, ExitRequestApi, Manager};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

/// 托盘菜单中需要界面处理的操作，载荷为菜单项 id（`quick-todo`、`search`、`gitlab`、`page:<页面>` 等）。
pub const TRAY_EVENT: &str = "tray-action";

/// 进程级退出确认标记：一旦无活跃任务或用户确认中断任务退出，置为 `true` 后放行 `RunEvent::ExitRequested`。
pub static EXIT_CONFIRMED: AtomicBool = AtomicBool::new(false);
static EXIT_PROMPTING: AtomicBool = AtomicBool::new(false);

/// 判断任务是否处于本地活跃执行态（PRD §02 & §16）。
pub fn is_active_execution_status(status: TaskStatus) -> bool {
    matches!(
        status,
        TaskStatus::Contextualizing
            | TaskStatus::Planning
            | TaskStatus::Running
            | TaskStatus::Verifying
            | TaskStatus::Delivering
            | TaskStatus::Cancelling
    )
}

pub fn active_running_task_count(app: &AppHandle) -> usize {
    let Some(state) = app.try_state::<crate::state::AppState>() else {
        return 0;
    };
    if !state.ctx.is_intelligence_enabled() {
        return 0;
    }
    // 当独立 `seevon daemon serve` 守护进程在线托管时，退出桌面端不会中断后台任务（PRD §16）
    if state.ctx.is_external_daemon_online() {
        return 0;
    }
    state
        .ctx
        .workspace
        .list_tasks()
        .map(|tasks| {
            tasks
                .iter()
                .filter(|t| is_active_execution_status(t.status))
                .count()
        })
        .unwrap_or(0)
}

fn prompt_exit_with_active_tasks(app: &AppHandle, active_count: usize, transfers: usize) {
    if EXIT_PROMPTING.swap(true, Ordering::SeqCst) {
        return;
    }
    #[cfg(target_os = "macos")]
    let _ = app.show();

    let message = match (transfers, active_count) {
        (0, n) => format!("还有 {n} 个自主任务正在运行，退出将中断本地执行。"),
        (n, 0) => format!("还有 {n} 个文件正在传输，退出将中断传输。"),
        (n, m) => format!("还有 {n} 个文件正在传输，{m} 个自主任务正在运行。退出将中断这些操作。"),
    };
    let handle = app.clone();
    let mut builder = app
        .dialog()
        .message(message)
        .title("确认退出 Seevon")
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom(
            if transfers > 0 {
                "继续传输".into()
            } else {
                "继续运行".into()
            },
            "退出并中断".into(),
        ));
    if let Some(win) = app
        .get_webview_window("main")
        .filter(|w| w.is_visible().unwrap_or(false))
    {
        builder = builder.parent(&win);
    }
    builder.show_with_result(move |choice| {
        EXIT_PROMPTING.store(false, Ordering::SeqCst);
        if matches!(choice,tauri_plugin_dialog::MessageDialogResult::Custom(label) if label=="退出并中断") {
            EXIT_CONFIRMED.store(true, Ordering::SeqCst);
            handle.exit(0);
        }
    });
}

pub fn request_quit(app: &AppHandle) {
    app.exit(0);
}

pub fn handle_exit_requested(app: &AppHandle, api: &ExitRequestApi) {
    if EXIT_CONFIRMED.load(Ordering::SeqCst) {
        return;
    }
    let count = active_running_task_count(app);
    let transfers = app
        .try_state::<crate::transfers::Transfers>()
        .map_or(0, |t| t.count());
    if count + transfers > 0 {
        api.prevent_exit();
        prompt_exit_with_active_tasks(app, count, transfers);
    }
}

/// 返回当前运行期开关状态下的托盘菜单条目（`None` 表示分隔线，`Some((id, label))` 表示文本菜单项）。
pub(crate) fn tray_menu_entries(
    intelligence_enabled: bool,
    update_label: Option<&str>,
) -> Vec<Option<(&'static str, String)>> {
    let mut entries = vec![
        Some(("show", "打开 Seevon".to_string())),
        None,
        Some(("capture", "快速记录…".to_string())),
        Some(("quick-todo", "记一条待办…".to_string())),
    ];
    if intelligence_enabled {
        entries.push(Some(("new-task", "新建自主任务…".to_string())));
    }
    entries.extend([
        Some(("search", "搜索…".to_string())),
        None,
        Some(("page:home", "今天".to_string())),
        Some(("page:todos", "待办".to_string())),
        Some(("page:notes", "笔记".to_string())),
        Some(("page:kb", "知识库".to_string())),
    ]);
    if intelligence_enabled {
        entries.push(Some(("page:tasks", "自主任务".to_string())));
    }
    entries.extend([
        Some(("page:jira", "Jira".to_string())),
        Some(("page:wiki", "Confluence".to_string())),
        Some(("gitlab", "GitLab".to_string())),
        None,
        Some(("check-updates", update_label.unwrap_or("检查更新…").to_string())),
        Some(("page:settings", "设置…".to_string())),
        Some(("quit", "退出 Seevon".to_string())),
    ]);
    entries
}

fn build_tray_menu(
    app: &AppHandle,
    intelligence_enabled: bool,
    update_label: Option<&str>,
) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
    let mut builder = MenuBuilder::new(app);
    for entry in tray_menu_entries(intelligence_enabled, update_label) {
        builder = match entry {
            Some((id, label)) => builder.text(id, label),
            None => builder.separator(),
        };
    }
    builder.build()
}

pub fn refresh_menu(app: &AppHandle) {
    let intelligence_enabled = app
        .try_state::<crate::state::AppState>()
        .is_some_and(|s| s.ctx.is_intelligence_enabled());
    let update_label = app
        .try_state::<crate::updater::AppUpdater>()
        .and_then(|u| u.tray_update_label());
    if let Some(tray) = app.tray_by_id("main")
        && let Ok(menu) = build_tray_menu(app, intelligence_enabled, update_label.as_deref())
    {
        let _ = tray.set_menu(Some(menu));
    }
}

pub fn setup(app: &AppHandle) -> tauri::Result<()> {
    let intelligence_enabled = app
        .try_state::<crate::state::AppState>()
        .is_some_and(|s| s.ctx.is_intelligence_enabled());
    let update_label = app
        .try_state::<crate::updater::AppUpdater>()
        .and_then(|u| u.tray_update_label());
    let menu = build_tray_menu(app, intelligence_enabled, update_label.as_deref())?;

    TrayIconBuilder::with_id("main")
        // 产品图标的叠卡和勾号做成单色模板，菜单栏会按背景自动着色。
        .icon(Image::from_bytes(include_bytes!(
            "../icons/tray-template.png"
        ))?)
        .icon_as_template(true)
        .tooltip("Seevon")
        .menu(&menu)
        // macOS 习惯单击菜单栏图标弹出菜单；其他系统左键单击打开窗口，右键弹出菜单
        .show_menu_on_left_click(cfg!(target_os = "macos"))
        .on_menu_event(|app, event| match event.id().as_ref() {
            "quit" => request_quit(app),
            "show" => show_main(app),
            "capture" => crate::capture::toggle(app),
            action => {
                show_main(app);
                let _ = app.emit(TRAY_EVENT, action);
            }
        })
        .on_tray_icon_event(|tray, event| {
            #[cfg(not(target_os = "macos"))]
            if let tauri::tray::TrayIconEvent::Click {
                button: tauri::tray::MouseButton::Left,
                button_state: tauri::tray::MouseButtonState::Up,
                ..
            } = event
            {
                show_main(tray.app_handle());
            }
            #[cfg(target_os = "macos")]
            let _ = (tray, event);
        })
        .build(app)?;
    Ok(())
}

/// 显示并聚焦主窗口（关闭窗口时只是隐藏了它）。
pub fn show_main(app: &AppHandle) {
    // 快速记录收起时可能隐藏了整个应用
    #[cfg(target_os = "macos")]
    let _ = app.show();
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_menu_entries_respect_intelligence_runtime_gate() {
        let off_entries = tray_menu_entries(false, None);
        let off_ids: Vec<&str> = off_entries.iter().flatten().map(|(id, _)| *id).collect();
        assert!(off_ids.contains(&"quick-todo"));
        assert!(off_ids.contains(&"page:home"));
        assert!(off_ids.contains(&"page:todos"));
        assert!(off_ids.contains(&"check-updates"));
        assert!(off_ids.contains(&"quit"));
        assert!(!off_ids.contains(&"new-task"));
        assert!(!off_ids.contains(&"page:tasks"));

        let on_entries = tray_menu_entries(true, Some("发现新版本 v0.2.0…"));
        let on_ids: Vec<&str> = on_entries.iter().flatten().map(|(id, _)| *id).collect();
        assert!(on_ids.contains(&"new-task"));
        assert!(on_ids.contains(&"page:tasks"));
        assert!(
            on_entries
                .iter()
                .flatten()
                .any(|(id, label)| *id == "check-updates" && label == "发现新版本 v0.2.0…")
        );
    }

    #[test]
    fn active_execution_status_matches_running_lifecycle_states_only() {
        for active in [
            TaskStatus::Contextualizing,
            TaskStatus::Planning,
            TaskStatus::Running,
            TaskStatus::Verifying,
            TaskStatus::Delivering,
            TaskStatus::Cancelling,
        ] {
            assert!(
                is_active_execution_status(active),
                "{active:?} should block exit"
            );
        }
        for idle in [
            TaskStatus::Draft,
            TaskStatus::Queued,
            TaskStatus::NeedsInput,
            TaskStatus::AwaitingApproval,
            TaskStatus::Paused,
            TaskStatus::Delivered,
            TaskStatus::Failed,
            TaskStatus::Cancelled,
        ] {
            assert!(
                !is_active_execution_status(idle),
                "{idle:?} should not block exit"
            );
        }
    }
}
