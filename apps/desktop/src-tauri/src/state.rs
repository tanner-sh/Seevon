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
}

impl AppState {
    pub fn load(
        app: AppHandle,
        config_dir: PathBuf,
        cache_dir: PathBuf,
        data_dir: PathBuf,
        store: Store,
    ) -> Result<Self> {
        let paths = AppPaths { config_dir, data_dir, cache_dir };
        let sink = Arc::new(TauriEventSink { app });
        let ctx = AppContext::open(paths, store, sink, false)?;
        Ok(Self {
            ctx,
            ipc: Mutex::new(None),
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
    }
}

impl Deref for AppState {
    type Target = AppContext;

    fn deref(&self) -> &Self::Target {
        &self.ctx
    }
}
