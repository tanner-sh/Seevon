//! 窗口外观：主窗口整窗背后放系统侧栏材质（贴边、通高的侧栏，参考 OrbStack），内容区由网页画不透明背景；
//! 剪贴板面板和快速记录窗口在 macOS 26 起整窗使用 Liquid Glass，更早的系统沿用毛玻璃材质。
//! 界面通过 [`ui_glass`] 得知系统是否支持 Liquid Glass，相应调整浮动窗口的样式。

use std::sync::atomic::{AtomicBool, Ordering};

use tauri::window::{Effect, EffectState, EffectsBuilder};
use tauri::{AppHandle, Manager};

static GLASS: AtomicBool = AtomicBool::new(false);

/// 系统是否支持 Liquid Glass。
pub fn glass() -> bool {
    GLASS.load(Ordering::Relaxed)
}

pub fn setup(app: &AppHandle) {
    GLASS.store(
        seevon_desktop_os::window::liquid_glass_available(),
        Ordering::Relaxed,
    );
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let _ = window.set_effects(
        EffectsBuilder::new()
            .effect(Effect::Sidebar)
            .state(EffectState::FollowsWindowActiveState)
            .build(),
    );
}

/// 浮动窗口（剪贴板面板、快速记录）的材质：优先 Liquid Glass，旧系统用 `fallback`（没有时不加材质）。
pub fn floating_effects(
    fallback: Option<Effect>,
    radius: f64,
) -> tauri::utils::config::WindowEffectsConfig {
    EffectsBuilder::new()
        .effects([Effect::LiquidGlassRegular].into_iter().chain(fallback))
        .state(EffectState::Active)
        .radius(radius)
        .build()
}

#[tauri::command]
pub fn ui_glass() -> bool {
    glass()
}
