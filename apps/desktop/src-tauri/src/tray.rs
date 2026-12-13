//! 托盘（macOS 菜单栏）图标与退出保护：关闭窗口后应用留在后台，从这里重新打开或直接执行常用操作；
//! 测试版（开启 `intelligence`）当本地仍有正在执行的自主任务时拦截退出并弹出确认提示，正式版直接安全退出。

#[cfg(feature = "intelligence")]
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(feature = "intelligence")]
use seevon_domain::TaskStatus;
use tauri::image::Image;
use tauri::menu::MenuBuilder;
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, ExitRequestApi, Manager};
#[cfg(feature = "intelligence")]
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

/// 托盘菜单中需要界面处理的操作，载荷为菜单项 id（`quick-todo`、`search`、`gitlab`、`page:<页面>` 等）。
pub const TRAY_EVENT: &str = "tray-action";

/// 进程级退出确认标记：一旦无活跃任务或用户确认中断任务退出，置为 `true` 后放行 `RunEvent::ExitRequested`。
#[cfg(feature = "intelligence")]
pub static EXIT_CONFIRMED: AtomicBool = AtomicBool::new(false);
#[cfg(feature = "intelligence")]
static EXIT_PROMPTING: AtomicBool = AtomicBool::new(false);

/// 判断任务是否处于本地活跃执行态（PRD §02 & §16）。
#[cfg(feature = "intelligence")]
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

#[cfg(feature = "intelligence")]
pub fn active_running_task_count(app: &AppHandle) -> usize {
    let Some(state) = app.try_state::<crate::state::AppState>() else {
        return 0;
    };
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

#[cfg(feature = "intelligence")]
fn prompt_exit_with_active_tasks(app: &AppHandle, active_count: usize) {
    if EXIT_PROMPTING.swap(true, Ordering::SeqCst) {
        return;
    }
    #[cfg(target_os = "macos")]
    let _ = app.show();

    let message = format!(
        "当前有 {active_count} 个自主任务正在运行，退出 Seevon 将中断本地任务执行。确定要退出吗？"
    );
    let handle = app.clone();
    let mut builder = app
        .dialog()
        .message(message)
        .title("确认退出 Seevon")
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom(
            "确定退出".into(),
            "取消".into(),
        ));
    if let Some(win) = app
        .get_webview_window("main")
        .filter(|w| w.is_visible().unwrap_or(false))
    {
        builder = builder.parent(&win);
    }
    builder.show(move |confirmed| {
        EXIT_PROMPTING.store(false, Ordering::SeqCst);
        if confirmed {
            EXIT_CONFIRMED.store(true, Ordering::SeqCst);
            handle.exit(0);
        }
    });
}

/// 托盘点击“退出 Seevon”时调用：测试版若无活跃任务则直接退出，否则弹窗确认。
#[cfg(feature = "intelligence")]
pub fn request_quit(app: &AppHandle) {
    if EXIT_CONFIRMED.load(Ordering::SeqCst) {
        app.exit(0);
        return;
    }
    let active_count = active_running_task_count(app);
    if active_count == 0 {
        EXIT_CONFIRMED.store(true, Ordering::SeqCst);
        app.exit(0);
    } else {
        prompt_exit_with_active_tasks(app, active_count);
    }
}

/// 托盘点击“退出 Seevon”时调用：正式版无活跃自主任务检测，直接安全退出。
#[cfg(not(feature = "intelligence"))]
pub fn request_quit(app: &AppHandle) {
    app.exit(0);
}

/// `tauri::RunEvent::ExitRequested` 统一拦截入口（覆盖 ⌘Q、Dock 退出及系统退出请求）。
#[cfg(feature = "intelligence")]
pub fn handle_exit_requested(app: &AppHandle, api: &ExitRequestApi) {
    if EXIT_CONFIRMED.load(Ordering::SeqCst) {
        return;
    }
    let active_count = active_running_task_count(app);
    if active_count == 0 {
        EXIT_CONFIRMED.store(true, Ordering::SeqCst);
    } else {
        api.prevent_exit();
        prompt_exit_with_active_tasks(app, active_count);
    }
}

/// `tauri::RunEvent::ExitRequested` 入口：正式版直接放行退出。
#[cfg(not(feature = "intelligence"))]
pub fn handle_exit_requested(_app: &AppHandle, _api: &ExitRequestApi) {}

/// 返回当前构建形态下的托盘菜单条目（`None` 表示分隔线，`Some((id, label))` 表示文本菜单项）。
pub(crate) fn tray_menu_entries() -> Vec<Option<(&'static str, &'static str)>> {
    let mut entries = vec![
        Some(("show", "打开 Seevon")),
        None,
        Some(("capture", "快速记录…")),
        Some(("quick-todo", "记一条待办…")),
    ];
    #[cfg(feature = "intelligence")]
    entries.push(Some(("new-task", "新建自主任务…")));
    entries.extend([
        Some(("search", "搜索…")),
        None,
        Some(("page:home", "今天")),
        Some(("page:todos", "待办")),
        Some(("page:notes", "笔记")),
        Some(("page:kb", "知识库")),
    ]);
    #[cfg(feature = "intelligence")]
    entries.push(Some(("page:tasks", "自主任务")));
    entries.extend([
        Some(("page:jira", "Jira")),
        Some(("page:wiki", "Confluence")),
        Some(("gitlab", "GitLab")),
        None,
        Some(("page:settings", "设置…")),
        Some(("quit", "退出 Seevon")),
    ]);
    entries
}

pub fn setup(app: &AppHandle) -> tauri::Result<()> {
    let mut builder = MenuBuilder::new(app);
    for entry in tray_menu_entries() {
        builder = match entry {
            Some((id, label)) => builder.text(id, label),
            None => builder.separator(),
        };
    }
    let menu = builder.build()?;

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
    fn tray_menu_entries_respect_intelligence_feature_gate() {
        let ids: Vec<&str> = tray_menu_entries()
            .into_iter()
            .flatten()
            .map(|(id, _)| id)
            .collect();
        assert!(ids.contains(&"quick-todo"));
        assert!(ids.contains(&"page:home"));
        assert!(ids.contains(&"page:todos"));
        assert!(ids.contains(&"quit"));

        #[cfg(feature = "intelligence")]
        {
            assert!(ids.contains(&"new-task"));
            assert!(ids.contains(&"page:tasks"));
        }
        #[cfg(not(feature = "intelligence"))]
        {
            assert!(!ids.contains(&"new-task"));
            assert!(!ids.contains(&"page:tasks"));
        }
    }

    #[cfg(feature = "intelligence")]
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
