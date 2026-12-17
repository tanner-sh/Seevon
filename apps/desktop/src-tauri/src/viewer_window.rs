use std::{collections::HashMap, sync::Mutex};

use seevon_core::Service;
use seevon_jira::Attachment;
use serde::{Deserialize, Serialize};
use tauri::{
    AppHandle, Manager, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent,
};

const LABEL_PREFIX: &str = "viewer-";

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewerImage {
    source: String,
    title: String,
    /// 有文件名时，source 是经企业系统代理读取的附件地址。
    filename: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ViewerTarget {
    Images {
        service: Service,
        images: Vec<ViewerImage>,
        index: usize,
    },
    Attachments {
        source: Option<String>,
        service: Service,
        attachments: Vec<Attachment>,
        index: usize,
    },
}

#[derive(Default)]
pub struct ViewerWindows(Mutex<HashMap<String, ViewerTarget>>);

#[tauri::command]
pub async fn ui_open_viewer_window(
    app: AppHandle,
    source: WebviewWindow,
    state: State<'_, ViewerWindows>,
    target: ViewerTarget,
) -> Result<(), String> {
    let title = match &target {
        ViewerTarget::Images { images, index, .. } => {
            images.get(*index).map(|image| image.title.as_str())
        }
        ViewerTarget::Attachments {
            attachments, index, ..
        } => attachments.get(*index).map(|file| file.filename.as_str()),
    }
    .ok_or("找不到要预览的文件")?;
    let title = if title.is_empty() {
        "附件预览".to_string()
    } else {
        format!("{title} · 预览")
    };
    let label = format!("{LABEL_PREFIX}{}", uuid::Uuid::new_v4());
    let monitor = source.current_monitor().ok().flatten();
    let (width, height) = monitor.as_ref().map_or((960.0, 720.0), |monitor| {
        let size = monitor
            .work_area()
            .size
            .to_logical::<f64>(monitor.scale_factor());
        (
            size.width.min(1000.0),
            (size.height - 56.0).clamp(400.0, 740.0),
        )
    });

    state.0.lock().unwrap().insert(label.clone(), target);
    let built =
        WebviewWindowBuilder::new(&app, &label, WebviewUrl::App("index.html#viewer".into()))
            .title(title)
            .inner_size(width, height)
            .min_inner_size(480.0, 320.0)
            .visible(false)
            .build();
    let window = match built {
        Ok(window) => window,
        Err(err) => {
            state.0.lock().unwrap().remove(&label);
            return Err(err.to_string());
        }
    };
    window.on_window_event(move |event| {
        if matches!(event, WindowEvent::Destroyed) {
            app.state::<ViewerWindows>()
                .0
                .lock()
                .unwrap()
                .remove(&label);
        }
    });
    if let Some(monitor) = monitor {
        crate::detail_window::position_window(source.app_handle(), &window, &monitor, LABEL_PREFIX);
    }
    window
        .show()
        .and_then(|_| window.set_focus())
        .map_err(|err| err.to_string())
}

#[tauri::command]
pub fn ui_viewer_target(
    window: WebviewWindow,
    state: State<'_, ViewerWindows>,
) -> Result<ViewerTarget, String> {
    state
        .0
        .lock()
        .unwrap()
        .get(window.label())
        .cloned()
        .ok_or_else(|| "预览已关闭".into())
}
