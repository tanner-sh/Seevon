//! 今天页“需要关注”命令薄封装与桌面系统通知循环。

use std::time::Duration;

use seevon_application::ATTENTION_EVENT;
use seevon_application::attention::{self, AttentionView};
use seevon_core::Result;
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_notification::NotificationExt;

use crate::state::AppState;

const ALERT_INTERVAL: Duration = Duration::from_secs(20);

#[tauri::command]
pub async fn today_attention(state: State<'_, AppState>) -> Result<AttentionView> {
    attention::today_attention(&state.ctx).await
}

/// 后台定期检查待办提醒时间并发送系统通知。
pub async fn alert_loop(app: AppHandle) {
    let mut interval = tokio::time::interval(ALERT_INTERVAL);
    loop {
        interval.tick().await;
        let state = app.state::<AppState>();
        let now = chrono::Utc::now().timestamp_millis();
        let alerts = state
            .ctx
            .run_ws(move |ws| ws.take_due_alerts(now))
            .await
            .unwrap_or_default();
        if alerts.is_empty() {
            continue;
        }
        for alert in alerts {
            let _ = app
                .notification()
                .builder()
                .title("待办提醒")
                .body(&alert.title)
                .show();
        }
        let _ = app.emit(ATTENTION_EVENT, ());
    }
}
