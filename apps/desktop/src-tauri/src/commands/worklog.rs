//! 工作记录命令薄封装（业务逻辑位于 `seevon_application::worklog`）。

use seevon_application::worklog::{self, WorkLog};
use seevon_core::Result;
use tauri::State;

use crate::state::AppState;

#[tauri::command]
pub async fn ws_worklog(state: State<'_, AppState>, day: String) -> Result<WorkLog> {
    worklog::daily_worklog(&state.ctx, &day).await
}
