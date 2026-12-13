//! 工作空间应用服务：待办（含 Wiki 内联任务联动与 Jira 待办同步）、笔记、知识库、资产预览与 `Seevon/v1/` 文件夹同步。

use std::path::PathBuf;

use base64::Engine;
use seevon_core::{Error, Result};
use seevon_workspace::{AssetMeta, AssignedIssue, JiraTodoSync, SyncReport, Todo};
use serde::{Deserialize, Serialize};

use crate::context::{ATTENTION_EVENT, AppContext, TASKS_EVENT, WORKSPACE_SYNCED_EVENT};

/// 判断该待办是否为关联到 Confluence 页面的内联任务（完成状态变更会同步写入远端页面）。
pub fn is_wiki_inline_todo(todo: &Todo) -> bool {
    todo.source.as_deref() == Some("wiki")
        && todo.ref_key.as_deref().is_some_and(|k| !k.is_empty())
        && wiki_task_id(&todo.id).is_some()
}

/// 勾选或取消完成待办；若来源为 Wiki 页面内联任务，自动同步更新 Confluence 页面与本机索引。
pub async fn set_todo_done(ctx: &AppContext, id: &str, done: bool) -> Result<Todo> {
    let lookup = id.to_string();
    let todo = ctx.run_ws(move |ws| ws.todo(&lookup)).await?;
    set_todo_done_with_loaded(ctx, id, todo, done).await
}

/// 复用门禁阶段已加载的待办快照执行状态修改与远端 Wiki 任务同步，避免二次读取出现竞态。
pub async fn set_todo_done_with_loaded(
    ctx: &AppContext,
    id: &str,
    todo: Option<Todo>,
    done: bool,
) -> Result<Todo> {
    if let Some(todo) = todo.filter(is_wiki_inline_todo)
        && let (Some(page), Some(task)) = (todo.ref_key.as_deref(), wiki_task_id(&todo.id))
    {
        ctx.confluence()?.set_task_status(page, &task, done).await?;
        let (p, t) = (page.to_string(), task.clone());
        let _ = ctx
            .run_wiki_index(move |idx| idx.set_task_done(&p, &t, done))
            .await;
    }
    let id_owned = id.to_string();
    let updated = ctx
        .run_ws(move |ws| ws.set_todo_done(&id_owned, done))
        .await?;
    ctx.emit_empty(WORKSPACE_SYNCED_EVENT);
    ctx.emit_empty(ATTENTION_EVENT);
    Ok(updated)
}

fn wiki_task_id(todo_id: &str) -> Option<String> {
    todo_id
        .strip_prefix("wiki-")?
        .rsplit_once('-')
        .map(|(_, task)| task.to_string())
}

pub async fn refresh_jira_todos(ctx: &AppContext) -> Result<Option<JiraTodoSync>> {
    if !ctx.config().workspace.jira_todos {
        return Ok(None);
    }
    let result = ctx
        .jira()?
        .search(
            "assignee = currentUser() AND resolution = Unresolved ORDER BY updated DESC",
            0,
            500,
        )
        .await?;
    if result.issues.len() < result.total as usize {
        return Err(Error::Other(format!(
            "分配给我的问题有 {} 个，超过一次能获取的数量",
            result.total
        )));
    }
    let issues: Vec<AssignedIssue> = result
        .issues
        .into_iter()
        .map(|i| AssignedIssue {
            key: i.key,
            summary: i.summary,
            due: i.due_date,
        })
        .collect();
    let synced = ctx.run_ws(move |ws| ws.sync_jira_todos(&issues)).await?;
    ctx.emit_empty(WORKSPACE_SYNCED_EVENT);
    ctx.emit_empty(ATTENTION_EVENT);
    Ok(Some(synced))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TagCount {
    pub name: String,
    pub count: usize,
}

pub async fn tags(ctx: &AppContext) -> Result<Vec<TagCount>> {
    let list = ctx.run_ws(|ws| ws.tags()).await?;
    Ok(list
        .into_iter()
        .map(|(name, count)| TagCount { name, count })
        .collect())
}

pub async fn save_asset_base64(ctx: &AppContext, data: &str, mime: String) -> Result<AssetMeta> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data.as_bytes())
        .map_err(|_| Error::Other("图片数据格式不正确".into()))?;
    ctx.run_ws(move |ws| ws.save_asset(&mime, &bytes)).await
}

pub async fn preview_asset(
    ctx: &AppContext,
    id: String,
    filename: String,
) -> Result<seevon_preview::Preview> {
    let Some((mime, data)) = ctx.run_ws(move |ws| ws.asset(&id)).await? else {
        return Err(Error::Other("附件内容尚未就绪或不存在".into()));
    };
    tokio::task::spawn_blocking(move || seevon_preview::preview(&filename, &mime, &data))
        .await
        .map_err(|e| Error::Other(e.to_string()))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceSettings {
    pub sync_dir: String,
    pub jira_todos: bool,
    pub device_id: String,
    pub last_sync: Option<SyncReport>,
    pub last_error: Option<String>,
    pub capture_shortcut: String,
    pub capture_error: Option<String>,
}

pub fn workspace_settings(ctx: &AppContext, capture_error: Option<String>) -> WorkspaceSettings {
    let config = ctx.config().workspace;
    let (last_sync, last_error) = match ctx.last_ws_sync.lock().unwrap().clone() {
        Some(Ok(report)) => (Some(report), None),
        Some(Err(e)) => (None, Some(e)),
        None => (None, None),
    };
    WorkspaceSettings {
        sync_dir: config.sync_dir,
        jira_todos: config.jira_todos,
        device_id: ctx.workspace.device_id().to_string(),
        last_sync,
        last_error,
        capture_shortcut: config.capture_shortcut,
        capture_error,
    }
}

pub async fn save_workspace_settings(
    ctx: &AppContext,
    sync_dir: &str,
    jira_todos: bool,
    capture_error: Option<String>,
) -> Result<WorkspaceSettings> {
    let sync_dir = sync_dir.trim().to_string();
    if !sync_dir.is_empty() && !PathBuf::from(&sync_dir).is_dir() {
        return Err(Error::Other(format!("同步文件夹不存在：{sync_dir}")));
    }
    let mut config = ctx.config();
    let changed_dir = config.workspace.sync_dir != sync_dir;
    config.workspace.sync_dir = sync_dir;
    config.workspace.jira_todos = jira_todos;
    ctx.update_config(config)?;
    if changed_dir {
        *ctx.last_ws_sync.lock().unwrap() = None;
        let _ = sync_now(ctx).await;
    }
    Ok(workspace_settings(ctx, capture_error))
}

pub async fn sync_now(ctx: &AppContext) -> Result<Option<SyncReport>> {
    let dir = ctx.config().workspace.sync_dir;
    if dir.is_empty() {
        return Ok(None);
    }
    let dir = PathBuf::from(dir).join("Seevon").join("v1");
    let result = ctx.run_ws(move |ws| ws.sync(&dir)).await;
    *ctx.last_ws_sync.lock().unwrap() = Some(
        result
            .as_ref()
            .map(Clone::clone)
            .map_err(ToString::to_string),
    );
    // 一个设备失败时，其他设备或坏行之前的记录仍可能已经提交。
    if result.is_err() {
        ctx.emit_empty(WORKSPACE_SYNCED_EVENT);
    }
    let report = result?;
    if report.imported > 0 || report.conflicts > 0 {
        ctx.emit(WORKSPACE_SYNCED_EVENT, &report);
    }
    Ok(Some(report))
}

pub async fn backup_workspace(
    ctx: &AppContext,
    dest: PathBuf,
) -> Result<seevon_workspace::WorkspaceBackupInfo> {
    ctx.run_ws(move |ws| ws.backup_to(&dest)).await
}

pub async fn restore_workspace(
    ctx: &AppContext,
    src: PathBuf,
) -> Result<seevon_workspace::WorkspaceBackupInfo> {
    let info = ctx.run_ws(move |ws| ws.restore_from(&src)).await?;
    ctx.emit_empty(WORKSPACE_SYNCED_EVENT);
    ctx.emit_empty(ATTENTION_EVENT);
    ctx.emit_empty(TASKS_EVENT);
    Ok(info)
}
