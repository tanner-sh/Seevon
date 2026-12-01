//! 智能工作（M1 领域骨架）命令薄封装。

use seevon_application::{ATTENTION_EVENT, TASKS_EVENT};
use seevon_core::Result;
use seevon_domain::{
    AgentProfile, Approval, Artifact, ObjectLink, ProviderCompliancePolicy, Task, TaskStatus,
    WorkflowTemplate, builtin_workflow_templates, default_provider_policies,
};
use seevon_workspace::{CreateTaskInput, SaveAgentProfileInput};
use tauri::State;

use crate::state::AppState;

#[tauri::command]
pub async fn task_list(state: State<'_, AppState>) -> Result<Vec<Task>> {
    state.ctx.run_ws(|ws| ws.list_tasks()).await
}

#[tauri::command]
pub async fn task_get(state: State<'_, AppState>, id: String) -> Result<Option<Task>> {
    state.ctx.run_ws(move |ws| ws.get_task(&id)).await
}

#[tauri::command]
pub async fn task_create(state: State<'_, AppState>, input: CreateTaskInput) -> Result<Task> {
    let task = state.ctx.run_ws(move |ws| ws.create_task(input)).await?;
    state.ctx.emit(TASKS_EVENT, &task.id);
    state.ctx.emit_empty(ATTENTION_EVENT);
    Ok(task)
}

#[tauri::command]
pub async fn task_update_draft(
    state: State<'_, AppState>,
    id: String,
    input: CreateTaskInput,
    expected_revision: u32,
) -> Result<Task> {
    let task = state
        .ctx
        .run_ws(move |ws| ws.update_task_draft(&id, input, expected_revision))
        .await?;
    state.ctx.emit(TASKS_EVENT, &task.id);
    state.ctx.emit_empty(ATTENTION_EVENT);
    Ok(task)
}

#[tauri::command]
pub async fn task_transition_status(
    state: State<'_, AppState>,
    id: String,
    status: TaskStatus,
    expected_revision: Option<u32>,
) -> Result<Task> {
    let task = state
        .ctx
        .run_ws(move |ws| ws.transition_task_status(&id, status, expected_revision))
        .await?;
    state.ctx.emit(TASKS_EVENT, &task.id);
    state.ctx.emit_empty(ATTENTION_EVENT);
    Ok(task)
}

#[tauri::command]
pub async fn task_cancel(
    state: State<'_, AppState>,
    id: String,
    expected_revision: u32,
) -> Result<Task> {
    let task = state
        .ctx
        .run_ws(move |ws| ws.cancel_task(&id, expected_revision))
        .await?;
    state.ctx.emit(TASKS_EVENT, &task.id);
    state.ctx.emit_empty(ATTENTION_EVENT);
    Ok(task)
}

#[tauri::command]
pub async fn task_delete(state: State<'_, AppState>, id: String) -> Result<()> {
    state.ctx.run_ws(move |ws| ws.delete_task(&id)).await?;
    state.ctx.emit_empty(TASKS_EVENT);
    state.ctx.emit_empty(ATTENTION_EVENT);
    Ok(())
}

#[tauri::command]
pub fn workflow_templates() -> Vec<WorkflowTemplate> {
    builtin_workflow_templates()
}

#[tauri::command]
pub fn provider_policies() -> Vec<ProviderCompliancePolicy> {
    default_provider_policies()
}

#[tauri::command]
pub async fn agent_profiles(state: State<'_, AppState>) -> Result<Vec<AgentProfile>> {
    state.ctx.run_ws(|ws| ws.list_agent_profiles()).await
}

#[tauri::command]
pub async fn agent_profile_save(
    state: State<'_, AppState>,
    input: SaveAgentProfileInput,
) -> Result<AgentProfile> {
    state.ctx.run_ws(move |ws| ws.save_agent_profile(input)).await
}

#[tauri::command]
pub async fn agent_profile_delete(state: State<'_, AppState>, id: String) -> Result<()> {
    state.ctx.run_ws(move |ws| ws.delete_agent_profile(&id)).await
}

#[tauri::command]
pub async fn task_approvals(
    state: State<'_, AppState>,
    task_id: Option<String>,
) -> Result<Vec<Approval>> {
    state
        .ctx
        .run_ws(move |ws| ws.list_approvals(task_id.as_deref()))
        .await
}

#[tauri::command]
pub async fn artifact_list(
    state: State<'_, AppState>,
    task_id: Option<String>,
) -> Result<Vec<Artifact>> {
    state
        .ctx
        .run_ws(move |ws| ws.list_artifacts(task_id.as_deref()))
        .await
}

#[tauri::command]
pub async fn object_links_for(
    state: State<'_, AppState>,
    object_type: String,
    object_id: String,
) -> Result<Vec<ObjectLink>> {
    state
        .ctx
        .run_ws(move |ws| ws.object_links_for(&object_type, &object_id))
        .await
}
