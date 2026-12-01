//! 扩展工具与可选侧边栏固定入口设置。

use seevon_core::Result;
use tauri::State;

use crate::state::AppState;

#[tauri::command]
pub fn tools_hidden(state: State<'_, AppState>) -> Vec<String> {
    state.config().tools.hidden
}

#[tauri::command]
pub fn tools_set_hidden(state: State<'_, AppState>, hidden: Vec<String>) -> Result<Vec<String>> {
    let mut config = state.config();
    config.tools.hidden = hidden;
    state.update_config(config.clone())?;
    Ok(config.tools.hidden)
}

/// 固定到侧边栏的收敛扩展模块 id（如 `clipboard`、`activity`、`weekly`、`stats`）。
#[tauri::command]
pub fn tools_pinned_nav(state: State<'_, AppState>) -> Vec<String> {
    state.config().tools.pinned_nav
}

#[tauri::command]
pub fn tools_set_pinned_nav(state: State<'_, AppState>, pinned: Vec<String>) -> Result<Vec<String>> {
    let mut config = state.config();
    config.tools.pinned_nav = pinned;
    state.update_config(config.clone())?;
    Ok(config.tools.pinned_nav)
}
