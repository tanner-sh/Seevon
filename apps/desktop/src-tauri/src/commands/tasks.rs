//! 智能工作 Tauri 宿主命令层（统一委托至 `seevon_application::rpc::dispatch`，自动支持独立守护进程转发与本地直连双模执行）。

use std::collections::HashMap;

use seevon_application::CallerInfo;
use seevon_application::intelligence::LandDeliverablesInput;
use seevon_application::rpc;
use seevon_core::{IntelligenceConfig, Result};
use seevon_domain::{
    InteractionMode, LineAnnotation, PermissionMode, TaskStatus, WorkflowTemplate,
    builtin_workflow_templates,
};
use seevon_workspace::{CreateTaskInput, SaveAgentProfileInput};
use serde_json::{Value, json};
use tauri::State;

use crate::state::AppState;

async fn desk_rpc(state: &AppState, method: &str, params: Value) -> Result<Value> {
    rpc::dispatch(&state.ctx, &CallerInfo::desktop(), method, params).await
}

#[tauri::command]
pub async fn task_list(state: State<'_, AppState>) -> Result<Value> {
    desk_rpc(&state, "task_list", json!({})).await
}

#[tauri::command]
pub async fn task_get(state: State<'_, AppState>, id: String) -> Result<Value> {
    desk_rpc(&state, "task_get", json!({ "id": id })).await
}

#[tauri::command]
pub async fn task_source_references(state: State<'_, AppState>, id: String) -> Result<Value> {
    desk_rpc(&state, "task_source_references", json!({ "id": id })).await
}

#[tauri::command]
pub async fn task_workbench(state: State<'_, AppState>, id: String) -> Result<Value> {
    desk_rpc(&state, "task_workbench", json!({ "id": id })).await
}

#[tauri::command]
pub async fn task_events(
    state: State<'_, AppState>,
    task_id: Option<String>,
    after_seq: Option<u64>,
    limit: Option<u64>,
) -> Result<Value> {
    desk_rpc(
        &state,
        "task_events",
        json!({ "taskId": task_id, "afterSeq": after_seq, "limit": limit }),
    )
    .await
}

#[tauri::command]
pub async fn task_diff(
    state: State<'_, AppState>,
    id: String,
    scope: Option<String>,
    turn_seq: Option<u32>,
) -> Result<Value> {
    desk_rpc(
        &state,
        "task_diff",
        json!({ "id": id, "scope": scope, "turnSeq": turn_seq }),
    )
    .await
}

#[tauri::command]
pub async fn task_create(state: State<'_, AppState>, input: CreateTaskInput) -> Result<Value> {
    desk_rpc(&state, "task_create", json!({ "input": input })).await
}

#[tauri::command]
pub async fn task_update_draft(
    state: State<'_, AppState>,
    id: String,
    input: CreateTaskInput,
    expected_revision: u32,
) -> Result<Value> {
    desk_rpc(
        &state,
        "task_update_draft",
        json!({ "id": id, "input": input, "expectedRevision": expected_revision }),
    )
    .await
}

#[tauri::command]
pub async fn task_submit(
    state: State<'_, AppState>,
    id: String,
    expected_revision: Option<u32>,
) -> Result<Value> {
    desk_rpc(
        &state,
        "task_submit",
        json!({ "id": id, "expectedRevision": expected_revision }),
    )
    .await
}

#[tauri::command]
pub async fn task_archive_answer(
    state: State<'_, AppState>,
    id: String,
    kind: String,
    title: String,
    content: String,
) -> Result<Value> {
    desk_rpc(
        &state,
        "task_archive_answer",
        json!({ "id": id, "kind": kind, "title": title, "content": content }),
    )
    .await
}

#[tauri::command]
pub async fn task_recover_delivery(state: State<'_, AppState>, id: String) -> Result<Value> {
    desk_rpc(&state, "task_recover_delivery", json!({ "id": id })).await
}

#[tauri::command]
pub async fn task_transition_status(
    state: State<'_, AppState>,
    id: String,
    status: TaskStatus,
    expected_revision: Option<u32>,
) -> Result<Value> {
    desk_rpc(
        &state,
        "task_transition_status",
        json!({ "id": id, "status": status, "expectedRevision": expected_revision }),
    )
    .await
}

#[tauri::command]
pub async fn task_steer(
    state: State<'_, AppState>,
    id: String,
    message: String,
    line_annotations: Option<Vec<LineAnnotation>>,
) -> Result<Value> {
    desk_rpc(
        &state,
        "task_steer",
        json!({ "id": id, "message": message, "lineAnnotations": line_annotations.unwrap_or_default() }),
    )
    .await
}

#[tauri::command]
pub async fn task_queue_input(
    state: State<'_, AppState>,
    id: String,
    message: String,
    line_annotations: Option<Vec<LineAnnotation>>,
) -> Result<Value> {
    desk_rpc(
        &state,
        "task_queue_input",
        json!({ "id": id, "message": message, "lineAnnotations": line_annotations.unwrap_or_default() }),
    )
    .await
}

#[tauri::command]
pub async fn task_queue_update(
    state: State<'_, AppState>,
    id: String,
    followup_id: String,
    message: String,
    line_annotations: Option<Vec<LineAnnotation>>,
) -> Result<Value> {
    desk_rpc(
        &state,
        "task_queue_update",
        json!({
            "id": id,
            "followupId": followup_id,
            "message": message,
            "lineAnnotations": line_annotations.unwrap_or_default()
        }),
    )
    .await
}

#[tauri::command]
pub async fn task_queue_remove(
    state: State<'_, AppState>,
    id: String,
    followup_id: String,
) -> Result<Value> {
    desk_rpc(
        &state,
        "task_queue_remove",
        json!({ "id": id, "followupId": followup_id }),
    )
    .await
}

#[tauri::command]
pub async fn task_interrupt(
    state: State<'_, AppState>,
    id: String,
    reason: Option<String>,
) -> Result<Value> {
    desk_rpc(
        &state,
        "task_interrupt",
        json!({ "id": id, "reason": reason }),
    )
    .await
}

#[tauri::command]
pub async fn task_revert_checkpoint(
    state: State<'_, AppState>,
    id: String,
    turn_seq: u32,
    expected_revision: Option<u32>,
) -> Result<Value> {
    desk_rpc(
        &state,
        "task_revert_checkpoint",
        json!({ "id": id, "turnSeq": turn_seq, "expectedRevision": expected_revision }),
    )
    .await
}

#[tauri::command]
pub async fn task_switch_modes(
    state: State<'_, AppState>,
    id: String,
    interaction_mode: InteractionMode,
    permission_mode: PermissionMode,
    expected_revision: Option<u32>,
) -> Result<Value> {
    desk_rpc(
        &state,
        "task_switch_modes",
        json!({
            "id": id,
            "interactionMode": interaction_mode,
            "permissionMode": permission_mode,
            "expectedRevision": expected_revision
        }),
    )
    .await
}

#[tauri::command]
pub async fn task_switch_profile(
    state: State<'_, AppState>,
    id: String,
    profile_id: String,
    expected_revision: Option<u32>,
) -> Result<Value> {
    desk_rpc(
        &state,
        "task_switch_profile",
        json!({ "id": id, "profileId": profile_id, "expectedRevision": expected_revision }),
    )
    .await
}

#[tauri::command]
pub async fn task_provide_input(
    state: State<'_, AppState>,
    id: String,
    answers: HashMap<String, String>,
    expected_revision: Option<u32>,
) -> Result<Value> {
    desk_rpc(
        &state,
        "task_provide_input",
        json!({ "id": id, "answers": answers, "expectedRevision": expected_revision }),
    )
    .await
}

#[tauri::command]
pub async fn task_decide_approval(
    state: State<'_, AppState>,
    id: String,
    approval_id: String,
    approved: bool,
    note: Option<String>,
    subject_version: Option<u32>,
    expected_revision: Option<u32>,
    allow_for_session: Option<bool>,
) -> Result<Value> {
    desk_rpc(
        &state,
        "task_decide_approval",
        json!({
            "id": id,
            "approvalId": approval_id,
            "approved": approved,
            "note": note,
            "subjectVersion": subject_version,
            "expectedRevision": expected_revision,
            "allowForSession": allow_for_session.unwrap_or(false)
        }),
    )
    .await
}

#[tauri::command]
pub async fn task_pause(
    state: State<'_, AppState>,
    id: String,
    expected_revision: Option<u32>,
) -> Result<Value> {
    desk_rpc(
        &state,
        "task_pause",
        json!({ "id": id, "expectedRevision": expected_revision }),
    )
    .await
}

#[tauri::command]
pub async fn task_resume(
    state: State<'_, AppState>,
    id: String,
    expected_revision: Option<u32>,
) -> Result<Value> {
    desk_rpc(
        &state,
        "task_resume",
        json!({ "id": id, "expectedRevision": expected_revision }),
    )
    .await
}

#[tauri::command]
pub async fn task_retry(
    state: State<'_, AppState>,
    id: String,
    expected_revision: Option<u32>,
) -> Result<Value> {
    desk_rpc(
        &state,
        "task_retry",
        json!({ "id": id, "expectedRevision": expected_revision }),
    )
    .await
}

#[tauri::command]
pub async fn task_cancel(
    state: State<'_, AppState>,
    id: String,
    expected_revision: Option<u32>,
) -> Result<Value> {
    desk_rpc(
        &state,
        "task_cancel",
        json!({ "id": id, "expectedRevision": expected_revision }),
    )
    .await
}

#[tauri::command]
pub async fn task_delete(state: State<'_, AppState>, id: String) -> Result<()> {
    desk_rpc(&state, "task_delete", json!({ "id": id })).await?;
    Ok(())
}

#[tauri::command]
pub async fn task_run_validation(state: State<'_, AppState>, id: String) -> Result<Value> {
    desk_rpc(&state, "task_run_validation", json!({ "id": id })).await
}

#[tauri::command]
pub async fn task_land_deliverables(
    state: State<'_, AppState>,
    id: String,
    input: Option<LandDeliverablesInput>,
) -> Result<Value> {
    desk_rpc(
        &state,
        "task_land_deliverables",
        json!({ "id": id, "input": input.unwrap_or_default() }),
    )
    .await
}

#[tauri::command]
pub async fn task_apply_patch(
    state: State<'_, AppState>,
    id: String,
    target_repo_path: Option<String>,
) -> Result<Value> {
    desk_rpc(
        &state,
        "task_apply_patch",
        json!({ "id": id, "targetRepoPath": target_repo_path }),
    )
    .await
}

#[tauri::command]
pub async fn task_open_terminal(state: State<'_, AppState>, id: String) -> Result<Value> {
    desk_rpc(&state, "task_open_terminal", json!({ "id": id })).await
}

#[tauri::command]
pub fn workflow_templates() -> Vec<WorkflowTemplate> {
    builtin_workflow_templates()
}

#[tauri::command]
pub async fn agent_providers_discover(state: State<'_, AppState>) -> Result<Value> {
    desk_rpc(&state, "agent_providers_discover", json!({})).await
}

#[tauri::command]
pub async fn agent_profiles(state: State<'_, AppState>) -> Result<Value> {
    desk_rpc(&state, "agent_profiles", json!({})).await
}

#[tauri::command]
pub async fn agent_profile_probe(state: State<'_, AppState>, id: String) -> Result<Value> {
    desk_rpc(&state, "agent_profile_probe", json!({ "id": id })).await
}

#[tauri::command]
pub async fn agent_provider_models(
    state: State<'_, AppState>,
    input: Option<Value>,
) -> Result<Value> {
    desk_rpc(
        &state,
        "agent_provider_models",
        json!({ "input": input.unwrap_or_else(|| json!({})) }),
    )
    .await
}

#[tauri::command]
pub async fn agent_profile_save(
    state: State<'_, AppState>,
    input: SaveAgentProfileInput,
) -> Result<Value> {
    desk_rpc(&state, "agent_profile_save", json!({ "input": input })).await
}

#[tauri::command]
pub async fn agent_profile_delete(state: State<'_, AppState>, id: String) -> Result<()> {
    desk_rpc(&state, "agent_profile_delete", json!({ "id": id })).await?;
    Ok(())
}

#[tauri::command]
pub async fn task_approvals(state: State<'_, AppState>, task_id: Option<String>) -> Result<Value> {
    desk_rpc(&state, "task_approvals", json!({ "taskId": task_id })).await
}

#[tauri::command]
pub async fn artifact_list(state: State<'_, AppState>, task_id: Option<String>) -> Result<Value> {
    desk_rpc(&state, "artifact_list", json!({ "taskId": task_id })).await
}

#[tauri::command]
pub async fn artifact_get(state: State<'_, AppState>, id: String) -> Result<Value> {
    desk_rpc(&state, "artifact_get", json!({ "id": id })).await
}

#[tauri::command]
pub async fn intelligence_get_settings(state: State<'_, AppState>) -> Result<Value> {
    desk_rpc(&state, "intelligence_get_settings", json!({})).await
}

#[tauri::command]
pub async fn intelligence_save_settings(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    config: IntelligenceConfig,
) -> Result<Value> {
    let result = desk_rpc(
        &state,
        "intelligence_save_settings",
        json!({ "config": config }),
    )
    .await?;
    crate::tray::refresh_menu(&app);
    Ok(result)
}

#[tauri::command]
pub async fn daemon_status(state: State<'_, AppState>) -> Result<Value> {
    desk_rpc(&state, "daemon_status", json!({})).await
}

#[tauri::command]
pub async fn daemon_start(state: State<'_, AppState>) -> Result<Value> {
    desk_rpc(&state, "daemon_start", json!({})).await
}

#[tauri::command]
pub async fn daemon_stop(state: State<'_, AppState>) -> Result<Value> {
    desk_rpc(&state, "daemon_stop", json!({})).await
}

#[tauri::command]
pub async fn object_links_for(
    state: State<'_, AppState>,
    object_type: String,
    object_id: String,
) -> Result<Value> {
    desk_rpc(
        &state,
        "object_links_for",
        json!({ "objectType": object_type, "objectId": object_id }),
    )
    .await
}

#[tauri::command]
pub async fn task_coordinate(
    state: State<'_, AppState>,
    id: String,
    input: Value,
) -> Result<Value> {
    desk_rpc(&state, "task_coordinate", json!({"id":id,"input":input})).await
}

#[tauri::command]
pub async fn task_workspace_preview(state: State<'_, AppState>, path: String) -> Result<Value> {
    desk_rpc(&state, "task_workspace_preview", json!({ "path": path })).await
}

#[tauri::command]
pub async fn task_group_list(state: State<'_, AppState>) -> Result<Value> {
    desk_rpc(&state, "task_group_list", json!({})).await
}

#[tauri::command]
pub async fn task_group_create(state: State<'_, AppState>, input: Value) -> Result<Value> {
    desk_rpc(&state, "task_group_create", json!({ "input": input })).await
}

#[tauri::command]
pub async fn task_group_retry_failed(
    state: State<'_, AppState>,
    group_id: String,
) -> Result<Value> {
    desk_rpc(
        &state,
        "task_group_retry_failed",
        json!({ "groupId": group_id }),
    )
    .await
}
