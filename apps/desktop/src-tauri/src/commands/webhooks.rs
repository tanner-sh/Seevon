//! 桌面端出站 Webhook 设置、端点管理、连通性测试与投递日志命令薄封装。

use seevon_application::CallerInfo;
use seevon_application::webhook::{
    self, SaveWebhookEndpointInput, WebhookEndpointView, WebhookPollReport, WebhookSettingsView,
    WebhookTestResult,
};
use seevon_core::{Result, WebhookSettingsConfig};
use seevon_workspace::WebhookDeliveryRecord;
use tauri::State;

use crate::state::AppState;

#[tauri::command]
pub fn webhook_settings_get(state: State<'_, AppState>) -> WebhookSettingsView {
    webhook::get_webhook_settings(&state.ctx)
}

#[tauri::command]
pub fn webhook_settings_save(
    state: State<'_, AppState>,
    settings: WebhookSettingsConfig,
) -> Result<WebhookSettingsView> {
    webhook::save_webhook_settings(&state.ctx, settings)
}

#[tauri::command]
pub async fn webhook_endpoints_list(
    state: State<'_, AppState>,
) -> Result<Vec<WebhookEndpointView>> {
    webhook::list_endpoints(&state.ctx).await
}

#[tauri::command]
pub async fn webhook_endpoint_save(
    state: State<'_, AppState>,
    input: SaveWebhookEndpointInput,
) -> Result<WebhookEndpointView> {
    webhook::save_endpoint(&state.ctx, input).await
}

#[tauri::command]
pub async fn webhook_endpoint_delete(state: State<'_, AppState>, id: String) -> Result<bool> {
    webhook::delete_endpoint(&state.ctx, &id).await
}

#[tauri::command]
pub async fn webhook_endpoint_test(
    state: State<'_, AppState>,
    id: String,
    event_type: Option<String>,
) -> Result<WebhookTestResult> {
    webhook::test_endpoint(&state.ctx, &id, event_type.as_deref()).await
}

#[tauri::command]
pub async fn webhook_deliveries_list(
    state: State<'_, AppState>,
    endpoint_id: Option<String>,
    limit: Option<usize>,
) -> Result<Vec<WebhookDeliveryRecord>> {
    webhook::list_deliveries(&state.ctx, endpoint_id, limit.unwrap_or(40)).await
}

#[tauri::command]
pub async fn webhook_delivery_retry(
    state: State<'_, AppState>,
    id: String,
) -> Result<WebhookDeliveryRecord> {
    webhook::retry_delivery(&state.ctx, &id).await
}

#[tauri::command]
pub async fn webhook_poll_now(state: State<'_, AppState>) -> Result<WebhookPollReport> {
    if state.ctx.is_intelligence_enabled()
        && let Some(res) = seevon_application::intelligence::try_forward_to_external_daemon(
            &state.ctx,
            &CallerInfo::desktop(),
            "webhook_poll_now",
            &serde_json::json!({}),
        )
        .await
    {
        return Ok(serde_json::from_value(res?)?);
    }
    webhook::poll_and_dispatch_now(&state.ctx).await
}
