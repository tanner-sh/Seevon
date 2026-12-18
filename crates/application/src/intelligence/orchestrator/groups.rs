use std::collections::BTreeMap;
use std::path::Path;

use seevon_domain::{
    ArtifactKind, ExecutionTrack, Task, TaskExecutionConfig, TaskGroupMember, TaskGroupView,
    TaskSpec, TaskStatus,
};

use super::*;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupRepoInput {
    pub workspace_path: String,
    #[serde(default)]
    pub expected_head: Option<String>,
    #[serde(default)]
    pub repository_ref: Option<String>,
    #[serde(default)]
    pub target_branch: Option<String>,
    #[serde(default)]
    pub validation_commands: Vec<Vec<String>>,
    #[serde(default)]
    pub objective_note: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateTaskGroupInput {
    pub group_title: String,
    pub objective: String,
    #[serde(default)]
    pub workflow_id: Option<String>,
    #[serde(default)]
    pub track: Option<ExecutionTrack>,
    #[serde(default)]
    pub default_profile_id: Option<String>,
    #[serde(default)]
    pub submit: bool,
    pub repos: Vec<GroupRepoInput>,
    #[serde(default)]
    pub context_refs: Vec<String>,
    #[serde(default)]
    pub reference_files: BTreeMap<String, String>,
    #[serde(default)]
    pub permission_mode: Option<PermissionMode>,
    #[serde(default)]
    pub interaction_mode: Option<InteractionMode>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateTaskGroupOutput {
    pub group_id: String,
    pub group_title: String,
    pub tasks: Vec<Task>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RetryGroupOutput {
    pub group_id: String,
    pub retried_task_ids: Vec<String>,
}

fn repo_label(spec: &TaskSpec) -> String {
    if let Some(r) = spec
        .execution
        .repository_ref
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return r.to_string();
    }
    if let Some(p) = spec
        .execution
        .workspace_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Path::new(p)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(p)
            .to_string();
    }
    "未绑定仓库".into()
}

impl IntelligenceRuntime {
    pub async fn create_task_group(
        self: &Arc<Self>,
        mut input: CreateTaskGroupInput,
    ) -> Result<CreateTaskGroupOutput> {
        let title = input.group_title.trim();
        let objective = input.objective.trim();
        if title.is_empty() || objective.is_empty() {
            return Err(Error::Other("任务组标题和总目标不能为空".into()));
        }
        if !(1..=8).contains(&input.repos.len()) {
            return Err(Error::Other("多仓库任务组支持 1 至 8 个仓库".into()));
        }
        if input.reference_files.len() > 8
            || input
                .reference_files
                .values()
                .map(String::len)
                .sum::<usize>()
                > 32 * 1024
            || input.reference_files.iter().any(|(name, body)| {
                let trimmed = name.trim();
                trimmed.is_empty()
                    || trimmed.starts_with('.')
                    || name.len() > 160
                    || name.contains(['/', '\\'])
                    || name.chars().any(char::is_control)
                    || body.contains('\0')
            })
        {
            return Err(Error::Other(
                "共享参考仅支持最多 8 份非隐藏 UTF-8 文本，合计不超过 32 KiB".into(),
            ));
        }
        let mut seen = HashSet::new();
        for repo in &mut input.repos {
            let trimmed = repo.workspace_path.trim();
            if trimmed.is_empty() {
                return Err(Error::Other("每个仓库必须指定本地路径".into()));
            }
            let (preview, sub) =
                seevon_execution::workspace_preview::resolve_repository(Path::new(trimmed)).await?;
            if !sub.as_os_str().is_empty() {
                return Err(Error::Other(format!(
                    "任务组成员请选择仓库根目录：{}",
                    preview.root.display()
                )));
            }
            if repo.expected_head.is_some() && repo.expected_head != preview.head {
                return Err(Error::Conflict(format!(
                    "仓库提交已变化，请重新检查：{trimmed}"
                )));
            }
            repo.expected_head = preview.head;
            let key = preview.root;
            if !seen.insert(key.clone()) {
                return Err(Error::Conflict(format!(
                    "任务组内存在重复仓库路径：{trimmed}"
                )));
            }
            repo.workspace_path = key.to_string_lossy().into_owned();
        }

        let group_id = format!("grp-{}", uuid::Uuid::new_v4().simple());
        let workflow_id = input
            .workflow_id
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "fast-thread-v1".into());
        let track = input.track.unwrap_or(if workflow_id == "fast-thread-v1" {
            ExecutionTrack::FastThread
        } else {
            ExecutionTrack::GovernedWorkflow
        });

        let ctx = self.upgrade_ctx()?;
        let permission_mode = input.permission_mode.unwrap_or_else(|| {
            match ctx.config().intelligence.default_permission_mode.as_str() {
                "auto" => PermissionMode::Auto,
                "auto_edit" => PermissionMode::AutoEdit,
                _ => PermissionMode::Supervised,
            }
        });
        let mut inputs = Vec::with_capacity(input.repos.len());
        for repo in input.repos {
            let ws_path = repo.workspace_path.trim().to_string();
            let label = repo
                .repository_ref
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| {
                    Path::new(&ws_path)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(&ws_path)
                        .to_string()
                });
            let full_objective = match repo
                .objective_note
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(note) => format!("{objective}\n\n[仓库 {label} 补充要求]\n{note}"),
                None => objective.to_string(),
            };
            let spec = TaskSpec {
                objective: full_objective,
                context_refs: input.context_refs.clone(),
                permission_mode,
                interaction_mode: input.interaction_mode.unwrap_or_default(),
                track,
                workflow_id: workflow_id.clone(),
                default_profile_id: input.default_profile_id.clone(),
                execution: TaskExecutionConfig {
                    workspace_path: Some(ws_path),
                    base_commit: repo.expected_head,
                    repository_ref: repo.repository_ref.filter(|s| !s.trim().is_empty()),
                    target_branch: repo.target_branch.filter(|s| !s.trim().is_empty()),
                    validation_commands: repo.validation_commands,
                    ..Default::default()
                },
                group_id: Some(group_id.clone()),
                group_title: Some(title.to_string()),
                ..Default::default()
            };
            inputs.push(CreateTaskInput {
                title: Some(format!("[{label}] {title}")),
                spec,
                submit: input.submit,
            });
        }
        let (tasks, events) = ctx
            .run_ws(move |ws| ws.create_task_batch(inputs, &input.reference_files))
            .await?;
        ctx.publish_task_events(&events);
        for task in &tasks {
            if task.status == TaskStatus::Queued {
                self.spawn_task_execution(task.id.clone()).await;
            }
        }

        Ok(CreateTaskGroupOutput {
            group_id,
            group_title: title.to_string(),
            tasks,
        })
    }

    pub async fn list_task_groups(&self) -> Result<Vec<TaskGroupView>> {
        let ctx = self.upgrade_ctx()?;
        ctx.run_ws(|ws| {
            let tasks = ws.list_tasks()?;
            let mut grouped: BTreeMap<String, (String, Vec<Task>)> = BTreeMap::new();
            for task in tasks {
                let Some(gid) = task
                    .spec
                    .group_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                else {
                    continue;
                };
                let gtitle = task
                    .spec
                    .group_title
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| gid.clone());
                grouped
                    .entry(gid)
                    .or_insert_with(|| (gtitle, Vec::new()))
                    .1
                    .push(task);
            }

            let mut views = Vec::with_capacity(grouped.len());
            for (group_id, (group_title, items)) in grouped {
                let mut members = Vec::with_capacity(items.len());
                let (mut delivered, mut failed, mut running, mut needs_attention) = (0, 0, 0, 0);
                let mut updated_at = 0i64;
                for task in items {
                    updated_at = updated_at.max(task.updated_at);
                    match task.status {
                        TaskStatus::Delivered => delivered += 1,
                        TaskStatus::Failed | TaskStatus::Cancelled => failed += 1,
                        TaskStatus::Queued
                        | TaskStatus::Contextualizing
                        | TaskStatus::Planning
                        | TaskStatus::Running
                        | TaskStatus::Verifying
                        | TaskStatus::Delivering => running += 1,
                        _ => {}
                    }
                    if task.status.needs_attention() {
                        needs_attention += 1;
                    }
                    let agg = ws.load_task_aggregate(&task.id)?;
                    let latest_run = ws.get_latest_workflow_run(&task.id)?;
                    let artifacts = ws.list_artifacts(Some(&task.id))?;
                    let mr_url = artifacts.iter().rev().find_map(|a| {
                        (a.kind == ArtifactKind::MergeRequest)
                            .then(|| a.external_url.clone())
                            .flatten()
                    });
                    let validation_passed = agg
                        .as_ref()
                        .and_then(|a| a.latest_validation.as_ref())
                        .map(|v| v.is_passed());
                    let delivery_ready = agg
                        .as_ref()
                        .is_some_and(|a| a.is_candidate_verified() && !task.status.is_terminal());
                    let latest_error = latest_run.and_then(|r| r.error);
                    members.push(TaskGroupMember {
                        task_id: task.id.clone(),
                        title: task.title.clone(),
                        repository_label: repo_label(&task.spec),
                        workspace_path: task.spec.execution.workspace_path.clone(),
                        target_branch: task.spec.execution.target_branch.clone(),
                        status: task.status,
                        validation_passed,
                        delivery_ready,
                        mr_url,
                        latest_error,
                        updated_at: task.updated_at,
                    });
                }
                views.push(TaskGroupView {
                    group_id,
                    group_title,
                    total: members.len(),
                    delivered,
                    failed,
                    running,
                    needs_attention,
                    updated_at,
                    members,
                });
            }
            views.sort_by_key(|a| std::cmp::Reverse(a.updated_at));
            Ok(views)
        })
        .await
    }

    pub async fn retry_failed_group_tasks(
        self: &Arc<Self>,
        group_id: &str,
    ) -> Result<RetryGroupOutput> {
        let ctx = self.upgrade_ctx()?;
        let gid = group_id.trim().to_string();
        if gid.is_empty() {
            return Err(Error::Other("任务组 ID 不能为空".into()));
        }
        let targets: Vec<(String, u32)> = ctx
            .run_ws(move |ws| {
                let tasks = ws.list_tasks()?;
                Ok(tasks
                    .into_iter()
                    .filter(|t| {
                        t.spec.group_id.as_deref() == Some(gid.as_str())
                            && matches!(t.status, TaskStatus::Failed | TaskStatus::Cancelled)
                    })
                    .map(|t| (t.id, t.revision))
                    .collect())
            })
            .await?;

        let mut retried = Vec::new();
        for (task_id, rev) in targets {
            let _ = self.retry_task(&task_id, Some(rev)).await?;
            retried.push(task_id);
        }
        Ok(RetryGroupOutput {
            group_id: group_id.trim().to_string(),
            retried_task_ids: retried,
        })
    }
}
