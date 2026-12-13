//! 周报命令薄封装（业务逻辑位于 `seevon_application::weekly`）。

use seevon_application::weekly::{self, Draft, SaveWeeklyInput};
use seevon_confluence::{SaveResult, WeeklyView};
use seevon_core::Result;
use tauri::State;

use crate::state::AppState;

#[tauri::command]
pub async fn weekly_load(
    state: State<'_, AppState>,
    section: Option<String>,
) -> Result<WeeklyView> {
    weekly::weekly_load(&state.ctx, section.as_deref()).await
}

#[tauri::command]
pub async fn weekly_save(state: State<'_, AppState>, input: SaveWeeklyInput) -> Result<SaveResult> {
    weekly::weekly_save(&state.ctx, input).await
}

#[tauri::command]
pub async fn weekly_create_week(state: State<'_, AppState>) -> Result<WeeklyView> {
    weekly::weekly_create_week(&state.ctx).await
}

#[tauri::command]
pub async fn weekly_draft(state: State<'_, AppState>, section: Option<String>) -> Result<Draft> {
    weekly::weekly_draft(&state.ctx, section).await
}
