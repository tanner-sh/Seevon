//! 智能工作（M1 领域骨架）命令：自主任务、固定工作流模板、Agent Profile、合规策略与交付物。

use std::sync::Arc;

use seevon_core::{Error, Result};
use seevon_domain::{
    AgentProfile, Approval, Artifact, ObjectLink, ProviderCompliancePolicy, Task, TaskStatus, WorkflowTemplate,
    builtin_workflow_templates, default_provider_policies,
};
use seevon_workspace::{CreateTaskInput, SaveAgentProfileInput, Workspace};
use tauri::{AppHandle, Emitter, State};

use crate::commands::attention::ATTENTION_EVENT;
use crate::state::AppState;

pub const TASKS_EVENT: &str = "tasks-changed";

async fn run<T: Send + 'static>(
    ws: &Arc<Workspace>,
    f: impl FnOnce(&Workspace) -> Result<T> + Send + 'static,
) -> Result<T> {
    let ws = ws.clone();
    tauri::async_runtime::spawn_blocking(move || f(&ws))
        .await
        .map_err(|e| Error::Other(e.to_string()))?
}

#[tauri::command]
pub async fn task_list(state: State<'_, AppState>) -> Result<Vec<Task>> {
    run(&state.workspace, |ws| ws.list_tasks()).await
}

#[tauri::command]
pub async fn task_get(state: State<'_, AppState>, id: String) -> Result<Option<Task>> {
    run(&state.workspace, move |ws| ws.get_task(&id)).await
}

#[tauri::command]
pub async fn task_create(app: AppHandle, state: State<'_, AppState>, input: CreateTaskInput) -> Result<Task> {
    let task = run(&state.workspace, move |ws| ws.create_task(input)).await?;
    let _ = app.emit(TASKS_EVENT, &task.id);
    let _ = app.emit(ATTENTION_EVENT, ());
    Ok(task)
}

#[tauri::command]
pub async fn task_update_draft(
    app: AppHandle, state: State<'_, AppState>, id: String, input: CreateTaskInput, expected_revision: u32,
) -> Result<Task> {
    let task = run(&state.workspace, move |ws| ws.update_task_draft(&id, input, expected_revision)).await?;
    let _ = app.emit(TASKS_EVENT, &task.id);
    let _ = app.emit(ATTENTION_EVENT, ());
    Ok(task)
}

#[tauri::command]
pub async fn task_transition_status(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    status: TaskStatus,
    expected_revision: Option<u32>,
) -> Result<Task> {
    let task = run(&state.workspace, move |ws| ws.transition_task_status(&id, status, expected_revision)).await?;
    let _ = app.emit(TASKS_EVENT, &task.id);
    let _ = app.emit(ATTENTION_EVENT, ());
    Ok(task)
}

#[tauri::command]
pub async fn task_cancel(app: AppHandle, state: State<'_, AppState>, id: String, expected_revision: u32) -> Result<Task> {
    let task = run(&state.workspace, move |ws| ws.cancel_task(&id, expected_revision)).await?;
    let _ = app.emit(TASKS_EVENT, &task.id);
    let _ = app.emit(ATTENTION_EVENT, ());
    Ok(task)
}

#[tauri::command]
pub async fn task_delete(app: AppHandle, state: State<'_, AppState>, id: String) -> Result<()> {
    run(&state.workspace, move |ws| ws.delete_task(&id)).await?;
    let _ = app.emit(TASKS_EVENT, ());
    let _ = app.emit(ATTENTION_EVENT, ());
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
    run(&state.workspace, |ws| ws.list_agent_profiles()).await
}

#[tauri::command]
pub async fn agent_profile_save(state: State<'_, AppState>, input: SaveAgentProfileInput) -> Result<AgentProfile> {
    run(&state.workspace, move |ws| ws.save_agent_profile(input)).await
}

#[tauri::command]
pub async fn agent_profile_delete(state: State<'_, AppState>, id: String) -> Result<()> {
    run(&state.workspace, move |ws| ws.delete_agent_profile(&id)).await
}

#[tauri::command]
pub async fn task_approvals(state: State<'_, AppState>, task_id: Option<String>) -> Result<Vec<Approval>> {
    run(&state.workspace, move |ws| ws.list_approvals(task_id.as_deref())).await
}

#[tauri::command]
pub async fn artifact_list(state: State<'_, AppState>, task_id: Option<String>) -> Result<Vec<Artifact>> {
    run(&state.workspace, move |ws| ws.list_artifacts(task_id.as_deref())).await
}

#[tauri::command]
pub async fn object_links_for(state: State<'_, AppState>, object_type: String, object_id: String) -> Result<Vec<ObjectLink>> {
    run(&state.workspace, move |ws| ws.object_links_for(&object_type, &object_id)).await
}
