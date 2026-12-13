use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize};
use tauri::{
    AppHandle, Emitter, Manager, Monitor, PhysicalPosition, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder,
};
use tokio::sync::Mutex;

pub const LABEL_PREFIX: &str = "detail-";
const LOCATION_EVENT: &str = "detail-window-location";
const NAVIGATE_MAIN_EVENT: &str = "navigate-main";
static OPEN_LOCK: Mutex<()> = Mutex::const_new(());

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum DetailTarget {
    Jira {
        key: String,
    },
    Wiki {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        anchor: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    GitlabProject {
        project_id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        git_ref: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        git_path: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        git_kind: Option<String>,
    },
    GitlabMr {
        project_id: u64,
        iid: u64,
    },
    GitlabCommit {
        project_id: u64,
        sha: String,
    },
}

impl DetailTarget {
    fn identity(&mut self) -> Result<(String, String), String> {
        match self {
            Self::Jira { key } => {
                key.make_ascii_uppercase();
                let valid = key.rsplit_once('-').is_some_and(|(project, number)| {
                    project.starts_with(|ch: char| ch.is_ascii_uppercase())
                        && project
                            .bytes()
                            .all(|ch| ch.is_ascii_alphanumeric() || ch == b'_')
                        && !number.is_empty()
                        && number.bytes().all(|ch| ch.is_ascii_digit())
                });
                if !valid {
                    return Err("无效的 Jira 工单编号".into());
                }
                Ok((
                    format!("jira-{}", key.to_ascii_lowercase()),
                    format!("{key} · Jira"),
                ))
            }
            Self::Wiki { id, .. } if !id.is_empty() && id.bytes().all(|ch| ch.is_ascii_digit()) => {
                Ok((format!("wiki-{id}"), format!("{id} · Wiki")))
            }
            Self::GitlabProject { project_id, .. } if *project_id > 0 => Ok((
                format!("gitlab-project-{project_id}"),
                format!("{project_id} · GitLab"),
            )),
            Self::GitlabMr { project_id, iid } if *project_id > 0 && *iid > 0 => Ok((
                format!("gitlab-mr-{project_id}-{iid}"),
                format!("!{iid} · GitLab"),
            )),
            Self::GitlabCommit { project_id, sha }
                if *project_id > 0
                    && (7..=64).contains(&sha.len())
                    && sha.bytes().all(|ch| ch.is_ascii_hexdigit()) =>
            {
                sha.make_ascii_lowercase();
                Ok((
                    format!("gitlab-commit-{project_id}-{sha}"),
                    format!("{} · GitLab", &sha[..7]),
                ))
            }
            _ => Err("无效的详情窗口目标".into()),
        }
    }

    fn has_location(&self) -> bool {
        match self {
            Self::Wiki { anchor, .. } => anchor.is_some(),
            Self::GitlabProject {
                git_ref,
                git_path,
                git_kind,
                ..
            } => git_ref.is_some() || git_path.is_some() || git_kind.is_some(),
            _ => false,
        }
    }
}

#[tauri::command]
pub async fn ui_open_detail_window(
    app: AppHandle,
    source: WebviewWindow,
    mut target: DetailTarget,
) -> Result<(), String> {
    let (identity, title) = target.identity()?;
    let label = format!("{LABEL_PREFIX}{identity}");
    let _opening = OPEN_LOCK.lock().await;
    #[cfg(target_os = "macos")]
    app.show().map_err(|err| err.to_string())?;
    if let Some(window) = app.get_webview_window(&label) {
        if target.has_location() {
            app.emit_to(label.as_str(), LOCATION_EVENT, &target)
                .map_err(|err| err.to_string())?;
        }
        window.unminimize().map_err(|err| err.to_string())?;
        window.show().map_err(|err| err.to_string())?;
        return window.set_focus().map_err(|err| err.to_string());
    }

    let monitor = source.current_monitor().ok().flatten();
    let json = serde_json::to_string(&target).map_err(|err| err.to_string())?;
    let encoded = utf8_percent_encode(&json, NON_ALPHANUMERIC);
    let window = WebviewWindowBuilder::new(
        &app,
        &label,
        WebviewUrl::App(format!("index.html#detail={encoded}").into()),
    )
    .title(title)
    .inner_size(960.0, 780.0)
    .min_inner_size(520.0, 400.0)
    .visible(false)
    .build()
    .map_err(|err| err.to_string())?;
    if let Some(monitor) = monitor {
        position_window(&app, &window, &monitor, LABEL_PREFIX);
    }
    window.show().map_err(|err| err.to_string())?;
    window.set_focus().map_err(|err| err.to_string())
}

pub(crate) fn position_window(
    app: &AppHandle,
    window: &WebviewWindow,
    monitor: &Monitor,
    label_prefix: &str,
) {
    let Ok(size) = window.outer_size() else {
        return;
    };
    let area = monitor.work_area();
    let scale = monitor.scale_factor();
    let current_scale = window.scale_factor().unwrap_or(scale);
    let size = size
        .to_logical::<f64>(current_scale)
        .to_physical::<u32>(scale);
    let margin = (16.0 * scale).round() as i32;
    let room_x = area.size.width.saturating_sub(size.width) as i32;
    let room_y = area.size.height.saturating_sub(size.height) as i32;
    let centered = (room_x / 2, room_y / 2);
    let side_by_side = room_x >= size.width as i32 + margin * 3;
    let sides = [(margin, centered.1), (room_x - margin, centered.1)];
    let staggered = (0..6).map(|index| {
        let shift = index * margin * 2;
        (
            (centered.0 + shift).min(room_x),
            (centered.1 + shift).min(room_y),
        )
    });
    let open_positions: Vec<_> = app
        .webview_windows()
        .into_iter()
        .filter(|(label, _)| label.starts_with(label_prefix) && label != window.label())
        .filter_map(|(_, existing)| existing.outer_position().ok())
        .collect();
    if let Some(position) = sides
        .into_iter()
        .take(if side_by_side { 2 } else { 0 })
        .chain(staggered)
        .map(|(x, y)| PhysicalPosition::new(area.position.x + x, area.position.y + y))
        .find(|candidate| !open_positions.contains(candidate))
    {
        #[cfg(target_os = "macos")]
        let position = position.to_logical::<f64>(scale);
        let _ = window.set_position(position);
    }
}

#[tauri::command]
pub fn ui_navigate_main(app: AppHandle, target: serde_json::Value) -> Result<(), String> {
    app.emit_to("main", NAVIGATE_MAIN_EVENT, target)
        .map_err(|err| err.to_string())?;
    crate::tray::show_main(&app);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gitlab_project_detail_target_preserves_deep_link_path_and_kind() {
        let parsed: DetailTarget = serde_json::from_value(serde_json::json!({
            "kind": "gitlab-project",
            "projectId": 42,
            "gitRef": "main",
            "gitPath": "crates/core/src/lib.rs",
            "gitKind": "blob"
        }))
        .unwrap();
        assert!(parsed.has_location());
        let serialized = serde_json::to_value(&parsed).unwrap();
        assert_eq!(serialized["projectId"], 42);
        assert_eq!(serialized["gitRef"], "main");
        assert_eq!(serialized["gitPath"], "crates/core/src/lib.rs");
        assert_eq!(serialized["gitKind"], "blob");

        let minimal: DetailTarget = serde_json::from_value(serde_json::json!({
            "kind": "gitlab-project",
            "projectId": 42
        }))
        .unwrap();
        assert!(!minimal.has_location());
    }
}
