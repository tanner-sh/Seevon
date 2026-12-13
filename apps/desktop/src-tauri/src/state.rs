use std::ops::Deref;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use seevon_application::{AppContext, EventSink, IpcServerHandle, start_ipc_server};
use seevon_core::secrets::Store;
use seevon_core::{AppPaths, Result};
use serde_json::Value;
use tauri::{AppHandle, Emitter};

struct TauriEventSink {
    app: AppHandle,
}

impl EventSink for TauriEventSink {
    fn emit(&self, event: &str, payload: Value) {
        let _ = self.app.emit(event, payload);
    }
}

/// 桌面宿主状态：包装无框架依赖的 `AppContext`，并托管本机安全 IPC 通道生命周期。
pub struct AppState {
    pub ctx: Arc<AppContext>,
    ipc: Mutex<Option<IpcServerHandle>>,
    webhook_stop: Mutex<Option<tokio::sync::watch::Sender<bool>>>,
    #[cfg(feature = "intelligence")]
    daemon_bridge_stop: Mutex<Option<tokio::sync::watch::Sender<bool>>>,
}

impl AppState {
    pub fn load(
        app: AppHandle,
        config_dir: PathBuf,
        cache_dir: PathBuf,
        data_dir: PathBuf,
        store: Store,
    ) -> Result<Self> {
        let paths = AppPaths {
            config_dir,
            data_dir,
            cache_dir,
        };
        let sink = Arc::new(TauriEventSink { app });
        let ctx = AppContext::open(paths, store, sink, false)?;
        Ok(Self {
            ctx,
            ipc: Mutex::new(None),
            webhook_stop: Mutex::new(None),
            #[cfg(feature = "intelligence")]
            daemon_bridge_stop: Mutex::new(None),
        })
    }

    pub async fn start_ipc(&self) {
        match start_ipc_server(self.ctx.clone()).await {
            Ok(handle) => {
                *self.ipc.lock().unwrap() = Some(handle);
            }
            Err(e) => {
                eprintln!("启动本机 IPC 通道失败（不影响桌面端独立使用）：{e}");
            }
        }
        #[cfg(feature = "intelligence")]
        {
            if self.ctx.config().intelligence.daemon_enabled {
                if seevon_application::intelligence::ensure_daemon_started(&self.ctx, None)
                    .await
                    .is_err()
                {
                    let _ = self.ctx.intelligence().recover_unfinished_runs().await;
                }
            } else {
                let _ = self.ctx.intelligence().recover_unfinished_runs().await;
            }
            let stop_tx =
                seevon_application::intelligence::spawn_daemon_event_bridge(self.ctx.clone());
            *self.daemon_bridge_stop.lock().unwrap() = Some(stop_tx);
        }
        let webhook_stop_tx =
            seevon_application::webhook::spawn_webhook_background_loops(self.ctx.clone());
        *self.webhook_stop.lock().unwrap() = Some(webhook_stop_tx);
    }
}

impl Deref for AppState {
    type Target = AppContext;

    fn deref(&self) -> &Self::Target {
        &self.ctx
    }
}
