//! 全局搜索命令薄封装（业务逻辑位于 `seevon_application::search`）。

use seevon_application::search::{self, SearchOptions, SearchResults};
use seevon_core::Result;
use tauri::State;

use crate::state::AppState;

#[tauri::command]
pub async fn global_search(
    state: State<'_, AppState>,
    query: String,
    options: Option<SearchOptions>,
) -> Result<SearchResults> {
    search::global_search(&state.ctx, &query, options).await
}
