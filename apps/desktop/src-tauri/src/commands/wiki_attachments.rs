//! Wiki 草稿附件命令薄封装（业务逻辑位于 `seevon_application::wiki_ops`）。

use seevon_application::AppContext;
use seevon_application::wiki_ops::{self, AttachmentSource, StagedAttachment};
use seevon_core::Result;
use tauri::State;

use crate::state::AppState;

#[tauri::command]
pub async fn wiki_stage_attachment(
    state: State<'_, AppState>,
    source: AttachmentSource,
) -> Result<StagedAttachment> {
    wiki_ops::stage_attachment(&state.ctx, source).await
}

pub async fn preview(ctx: &AppContext, id: &str) -> Result<(Vec<u8>, Option<String>)> {
    wiki_ops::preview_staged(ctx, id).await
}

#[tauri::command]
pub async fn wiki_discard_attachments(state: State<'_, AppState>, ids: Vec<String>) -> Result<()> {
    wiki_ops::discard_attachments(&state.ctx, &ids).await
}

#[tauri::command]
pub async fn wiki_upload_attachment(
    state: State<'_, AppState>,
    page: String,
    path: String,
) -> Result<()> {
    wiki_ops::upload_attachment(&state.ctx, &page, &path).await
}
