//! 问题与代码双向关联命令薄封装（业务逻辑位于 `seevon_application::code_refs`）。

use seevon_application::code_refs::{self, CodeRef, CodeTarget, IssueText, RelatedIssue};
use seevon_core::Result;
use tauri::State;

use crate::state::AppState;

#[tauri::command]
pub async fn issue_code_refs(
    state: State<'_, AppState>,
    key: String,
    texts: Vec<IssueText>,
) -> Result<Vec<CodeRef>> {
    code_refs::issue_code_refs(&state.ctx, &key, &texts).await
}

#[tauri::command]
pub async fn code_related_issues(
    state: State<'_, AppState>,
    target: CodeTarget,
) -> Result<Vec<RelatedIssue>> {
    code_refs::code_related_issues(&state.ctx, target).await
}
