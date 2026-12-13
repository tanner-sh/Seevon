//! 单内核渐进式双轨编排器（`FastThread` 极速会话线程 + `GovernedWorkflow` 受治理并行 DAG，PRD §06 / §09 / D-12 / D-13）：
//! - 所有状态演进统一经由 `Workspace::execute_task_command`（`Decider -> task_events(seq) -> Synchronous Projector`）落盘，并实时广播至 `AppContext::publish_task_events`；
//! - 原生支持中途实时 `Steer`（不支持时按 `AG-03` 自动无损降级为持久化 `QueueFollowup`）、`Interrupt`、任意轮次隐藏引用 `Revert`、在线 `Build/Plan` 切换、跨 Provider 热切换、行内 `NEEDS_INPUT` 问答与权限审批回调；
//! - 强制执行四点合规检查与非 Agent `IndependentValidator` 独立验收（`VAL-01`）。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, Weak};
use std::time::Duration;

use seevon_agent_gateway::{
    AgentCapabilities, AgentSession, DiscoveredProvider, GatewayError, PermissionDecision,
    ProviderProbeResult, SessionEvent, SessionOpenRequest, SessionResumeRequest, SteerInput,
    TurnRequest, UserInputResponse, create_adapter_for_profile, discover_local_providers,
    enforce_compliance_checkpoint, format_prompt_with_annotations, probe_agent_profile,
};
use seevon_core::IntelligenceConfig;
use seevon_core::{Error, Result};
use seevon_domain::{
    AgentProfile, Approval, ApprovalStatus, Artifact, CheckoutMode, ComplianceCheckpoint,
    DeliverableKind, ExecutionTrack, InteractionMode, LineAnnotation, NodeAttempt, ObjectLink,
    PermissionMode, Plan, PlanNode, ProposedPlan, QueuedFollowup, QueuedFollowupStatus, RoleKind,
    Task, TaskAggregate, TaskCheckpoint, TaskCommand, TaskSpec, TaskStatus, ValidationResult,
    WorkflowRun, builtin_workflow_templates, default_provider_policies,
    synthesize_fast_thread_plan,
};
use seevon_execution::{
    CheckpointStore, DiffScopeKind, IndependentValidator, IntegrationOutcome, PreparedWorkspace,
    TaskDiffView, WorktreeManager,
};
use seevon_workspace::{CreateTaskInput, SaveAgentProfileInput};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, Notify, Semaphore};

use crate::context::{ATTENTION_EVENT, AppContext, SETTINGS_CHANGED_EVENT, TASKS_EVENT};
use crate::intelligence::context_builder::build_context_snapshot;
use crate::intelligence::daemon::{DaemonStatus, daemon_status};
use crate::intelligence::deliverable::{
    LandDeliverablesInput, LandDeliverablesOutput, apply_verified_task_patch, land_deliverables,
};
use crate::policy::CallerInfo;

const WORKSPACE_LEASE_TTL_MS: i64 = 60_000;

struct LeaseRelease {
    ctx: Arc<AppContext>,
    key: String,
    token: u64,
    released: bool,
}
impl Drop for LeaseRelease {
    fn drop(&mut self) {
        if !self.released
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            let ctx = self.ctx.clone();
            let key = self.key.clone();
            let token = self.token;
            handle.spawn_blocking(move || {
                let _ = ctx.workspace.release_workspace_lease(&key, token);
            });
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskWorkbenchView {
    pub task: Task,
    pub aggregate: TaskAggregate,
    pub latest_run: Option<WorkflowRun>,
    pub node_attempts: Vec<NodeAttempt>,
    pub checkpoints: Vec<TaskCheckpoint>,
    pub queued_followups: Vec<QueuedFollowup>,
    pub approvals: Vec<Approval>,
    pub latest_validation: Option<ValidationResult>,
    pub artifacts: Vec<Artifact>,
    pub links: Vec<ObjectLink>,
    pub session_live: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntelligenceSettingsView {
    pub config: IntelligenceConfig,
    pub daemon: DaemonStatus,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SteerOutcome {
    pub mode: String,
    pub turn_id: Option<String>,
    pub followup_id: Option<String>,
    pub task: Task,
}

struct ActiveTaskControl {
    run_id: String,
    session: StdMutex<Option<Arc<dyn AgentSession>>>,
    capabilities: StdMutex<Option<AgentCapabilities>>,
    active_turn_id: StdMutex<Option<String>>,
    pending_input_req_id: StdMutex<Option<String>>,
    wake: Arc<Notify>,
    cancel_requested: std::sync::atomic::AtomicBool,
    pause_requested: std::sync::atomic::AtomicBool,
    profile_switch_requested: std::sync::atomic::AtomicBool,
}

impl ActiveTaskControl {
    fn new(run_id: String) -> Arc<Self> {
        Arc::new(Self {
            run_id,
            session: StdMutex::new(None),
            capabilities: StdMutex::new(None),
            active_turn_id: StdMutex::new(None),
            pending_input_req_id: StdMutex::new(None),
            wake: Arc::new(Notify::new()),
            cancel_requested: std::sync::atomic::AtomicBool::new(false),
            pause_requested: std::sync::atomic::AtomicBool::new(false),
            profile_switch_requested: std::sync::atomic::AtomicBool::new(false),
        })
    }

    fn current_session(&self) -> Option<Arc<dyn AgentSession>> {
        self.session.lock().unwrap().clone()
    }

    fn current_turn_id(&self) -> Option<String> {
        self.active_turn_id.lock().unwrap().clone()
    }
}

pub struct IntelligenceRuntime {
    ctx: Weak<AppContext>,
    active: Mutex<HashMap<String, Arc<ActiveTaskControl>>>,
    daemon_shutdown_tx: tokio::sync::watch::Sender<bool>,
    daemon_shutdown_rx: tokio::sync::watch::Receiver<bool>,
}

impl IntelligenceRuntime {
    pub fn new(ctx: Weak<AppContext>) -> Arc<Self> {
        let (daemon_shutdown_tx, daemon_shutdown_rx) = tokio::sync::watch::channel(false);
        Arc::new(Self {
            ctx,
            active: Mutex::new(HashMap::new()),
            daemon_shutdown_tx,
            daemon_shutdown_rx,
        })
    }

    fn upgrade_ctx(&self) -> Result<Arc<AppContext>> {
        self.ctx
            .upgrade()
            .ok_or_else(|| Error::Other("应用上下文已卸载".into()))
    }

    pub async fn active_session_count(&self) -> usize {
        self.active.lock().await.len()
    }

    pub fn trigger_daemon_shutdown(&self) {
        let _ = self.daemon_shutdown_tx.send(true);
    }

    pub async fn wait_for_daemon_shutdown(&self) {
        let mut rx = self.daemon_shutdown_rx.clone();
        while !*rx.borrow() {
            if rx.changed().await.is_err() {
                break;
            }
        }
    }

    pub async fn graceful_stop_all(&self) {
        let entries: Vec<Arc<ActiveTaskControl>> = {
            let map = self.active.lock().await;
            map.values().cloned().collect()
        };
        for ctl in entries {
            ctl.pause_requested
                .store(true, std::sync::atomic::Ordering::SeqCst);
            ctl.wake.notify_waiters();
            if let Some(sess) = ctl.current_session() {
                let _ = sess.close().await;
            }
        }
    }

    // ==================== 设置、Provider 探测与 Profile 管理 ====================

    pub async fn get_settings(&self) -> Result<IntelligenceSettingsView> {
        let ctx = self.upgrade_ctx()?;
        Ok(IntelligenceSettingsView {
            config: ctx.config().intelligence,
            daemon: daemon_status(&ctx).await?,
        })
    }

    pub async fn save_settings(
        &self,
        next: IntelligenceConfig,
    ) -> Result<IntelligenceSettingsView> {
        let ctx = self.upgrade_ctx()?;
        if !next.default_workspace_path.trim().is_empty()
            && !Path::new(next.default_workspace_path.trim()).is_dir()
        {
            return Err(Error::Other(format!(
                "默认代码工作区目录不存在：{}",
                next.default_workspace_path.trim()
            )));
        }
        let mut cfg = ctx.config();
        cfg.intelligence = next;
        ctx.update_config(cfg)?;
        ctx.emit_empty(SETTINGS_CHANGED_EVENT);
        self.get_settings().await
    }

    pub async fn discover_providers(&self) -> Result<Vec<DiscoveredProvider>> {
        let policies = default_provider_policies();
        Ok(discover_local_providers(&policies).await)
    }

    pub async fn list_profiles(&self) -> Result<Vec<AgentProfile>> {
        let ctx = self.upgrade_ctx()?;
        let mut profiles = ctx.run_ws(|ws| ws.list_agent_profiles()).await?;
        for p in &mut profiles {
            p.has_api_key = ctx.has_agent_secret(&p.id).unwrap_or(false);
        }
        Ok(profiles)
    }

    pub async fn save_profile(&self, mut input: SaveAgentProfileInput) -> Result<AgentProfile> {
        let ctx = self.upgrade_ctx()?;
        let api_key = input.api_key.take();
        let clear_api_key = input.clear_api_key;
        input.clear_api_key = false;

        let mut saved = ctx.run_ws(move |ws| ws.save_agent_profile(input)).await?;
        if clear_api_key {
            ctx.delete_agent_secret(&saved.id)?;
        } else if let Some(secret) = api_key.filter(|s| !s.trim().is_empty()) {
            ctx.set_agent_secret(&saved.id, &secret)?;
        }
        saved.has_api_key = ctx.has_agent_secret(&saved.id).unwrap_or(false);
        ctx.emit_empty(SETTINGS_CHANGED_EVENT);
        Ok(saved)
    }

    pub async fn delete_profile(&self, id: &str) -> Result<()> {
        let ctx = self.upgrade_ctx()?;
        let pid = id.to_string();
        ctx.run_ws(move |ws| ws.delete_agent_profile(&pid)).await?;
        let _ = ctx.delete_agent_secret(id);
        ctx.emit_empty(SETTINGS_CHANGED_EVENT);
        Ok(())
    }

    pub async fn probe_profile(&self, profile_id: &str) -> Result<ProviderProbeResult> {
        let ctx = self.upgrade_ctx()?;
        let pid = profile_id.to_string();
        let profile = ctx
            .run_ws(move |ws| ws.get_agent_profile(&pid))
            .await?
            .ok_or_else(|| Error::Other(format!("Agent Profile 不存在：{profile_id}")))?;
        let has_key = ctx.has_agent_secret(&profile.id).unwrap_or(false);
        let policies = default_provider_policies();
        Ok(probe_agent_profile(&profile, &policies, has_key).await)
    }

    // ==================== 工作台聚合查询、三态 Diff、打开终端 ====================

    pub async fn workbench_view(&self, task_id: &str) -> Result<TaskWorkbenchView> {
        let ctx = self.upgrade_ctx()?;
        let tid = task_id.to_string();
        let (agg, latest_run, node_attempts, links) = ctx
            .run_ws(move |ws| {
                let agg = ws
                    .load_task_aggregate(&tid)?
                    .ok_or_else(|| Error::Other("自主任务不存在".into()))?;
                let latest_run = ws.get_latest_workflow_run(&tid)?;
                let node_attempts = ws.list_node_attempts(&tid)?;
                let links = ws.object_links_for("task", &tid)?;
                Ok((agg, latest_run, node_attempts, links))
            })
            .await?;

        let task = agg
            .task
            .clone()
            .ok_or_else(|| Error::Other("自主任务不存在".into()))?;
        let checkpoints = agg.checkpoints.clone();
        let queued_followups = agg.queued_followups.clone();
        let approvals = agg.approvals.clone();
        let latest_validation = agg.latest_validation.clone();
        let artifacts = agg.artifacts.clone();
        let session_live = self.active.lock().await.contains_key(task_id);

        Ok(TaskWorkbenchView {
            task,
            aggregate: agg,
            latest_run,
            node_attempts,
            checkpoints,
            queued_followups,
            approvals,
            latest_validation,
            artifacts,
            links,
            session_live,
        })
    }

    pub async fn task_diff(
        &self,
        task_id: &str,
        scope: DiffScopeKind,
        turn_seq: Option<u32>,
    ) -> Result<TaskDiffView> {
        let ctx = self.upgrade_ctx()?;
        let Some(ws) = self.load_or_reconstruct_workspace(&ctx, task_id).await? else {
            return Ok(TaskDiffView {
                scope,
                turn_seq,
                from_ref: String::new(),
                to_ref: String::new(),
                files: Vec::new(),
                raw_patch: String::new(),
                total_additions: 0,
                total_deletions: 0,
            });
        };
        if !ws.root_path.exists() {
            return Ok(TaskDiffView {
                scope,
                turn_seq,
                from_ref: ws.base_commit.unwrap_or_default(),
                to_ref: String::new(),
                files: Vec::new(),
                raw_patch: String::new(),
                total_additions: 0,
                total_deletions: 0,
            });
        }
        let cp_store = CheckpointStore::new(ctx.paths.clone());
        cp_store.compute_diff(&ws, task_id, scope, turn_seq).await
    }

    pub async fn open_task_terminal(&self, task_id: &str) -> Result<String> {
        let ctx = self.upgrade_ctx()?;
        let ws = self
            .load_or_reconstruct_workspace(&ctx, task_id)
            .await?
            .ok_or_else(|| Error::Other("该任务尚未初始化工作区目录".into()))?;
        if !ws.root_path.is_dir() {
            return Err(Error::Other(format!(
                "工作区目录不存在或已被清理：{}",
                ws.root_path.display()
            )));
        }
        let path_str = ws.root_path.to_string_lossy().to_string();

        #[cfg(target_os = "macos")]
        {
            let _ = std::process::Command::new("open")
                .arg("-a")
                .arg("Terminal")
                .arg(&ws.root_path)
                .spawn();
        }
        #[cfg(target_os = "linux")]
        {
            for term in ["x-terminal-emulator", "gnome-terminal", "konsole", "xterm"] {
                if std::process::Command::new(term)
                    .current_dir(&ws.root_path)
                    .spawn()
                    .is_ok()
                {
                    break;
                }
            }
        }
        #[cfg(windows)]
        {
            let _ = std::process::Command::new("cmd")
                .args(["/C", "start", "cmd", "/K", "cd", "/d", &path_str])
                .spawn();
        }
        Ok(path_str)
    }

    // ==================== 任务创建、提交与运行控制 API ====================

    pub async fn create_task(self: &Arc<Self>, mut input: CreateTaskInput) -> Result<Task> {
        let ctx = self.upgrade_ctx()?;
        apply_default_intelligence_settings(&ctx, &mut input.spec);
        let (task, envs) = ctx
            .run_ws(move |ws| ws.create_task_with_events(input))
            .await?;
        ctx.publish_task_events(&envs);
        if task.status == TaskStatus::Queued {
            self.spawn_task_execution(task.id.clone()).await;
        }
        Ok(task)
    }

    pub async fn update_draft(
        self: &Arc<Self>,
        id: &str,
        mut input: CreateTaskInput,
        expected_revision: u32,
    ) -> Result<Task> {
        let ctx = self.upgrade_ctx()?;
        apply_default_intelligence_settings(&ctx, &mut input.spec);
        let tid = id.to_string();
        let (task, envs) = ctx
            .run_ws(move |ws| {
                ws.execute_task_command(
                    &tid,
                    None,
                    TaskCommand::UpdateDraft {
                        expected_revision,
                        title: input.title.unwrap_or_default(),
                        spec: input.spec,
                        submit: input.submit,
                    },
                )
            })
            .await?;
        ctx.publish_task_events(&envs);
        if task.status == TaskStatus::Queued {
            self.spawn_task_execution(task.id.clone()).await;
        }
        Ok(task)
    }

    pub async fn submit_task(
        self: &Arc<Self>,
        task_id: &str,
        expected_revision: Option<u32>,
    ) -> Result<Task> {
        let ctx = self.upgrade_ctx()?;
        let tid = task_id.to_string();
        let cur = ctx
            .run_ws(move |ws| ws.get_task(&tid))
            .await?
            .ok_or_else(|| Error::Other("自主任务不存在".into()))?;

        let updated = if cur.status == TaskStatus::Queued {
            cur
        } else {
            let tid2 = task_id.to_string();
            let (t, envs) = ctx
                .run_ws(move |ws| {
                    ws.execute_task_command(
                        &tid2,
                        None,
                        TaskCommand::TransitionStatus {
                            expected_revision,
                            next_status: TaskStatus::Queued,
                            reason: Some("提交任务进入自动编排队列".into()),
                        },
                    )
                })
                .await?;
            ctx.publish_task_events(&envs);
            t
        };

        self.spawn_task_execution(updated.id.clone()).await;
        Ok(updated)
    }

    /// 中途实时引导 `Steer`：
    /// - 若当前会话存在正在执行的轮次且适配器支持 `steer_turn`，直接无中断注入当前轮次；
    /// - 若适配器不支持（返回 `GatewayError::Unsupported`，如 `codex exec` 回退，`AG-03`）或当前无活跃轮次，自动持久化入队并在空闲时立即唤醒下一轮修正！
    pub async fn steer_task(
        self: &Arc<Self>,
        task_id: &str,
        message: String,
        line_annotations: Vec<LineAnnotation>,
    ) -> Result<SteerOutcome> {
        let ctx = self.upgrade_ctx()?;
        if message.trim().is_empty() && line_annotations.is_empty() {
            return Err(Error::Other("引导指令或代码行批注不能同时为空".into()));
        }

        let live_ctl = self.active.lock().await.get(task_id).cloned();
        if let Some(ref ctl) = live_ctl
            && let (Some(sess), Some(turn_id)) = (ctl.current_session(), ctl.current_turn_id())
        {
            match sess
                .steer_turn(
                    turn_id.clone(),
                    SteerInput {
                        message: message.clone(),
                        line_annotations: line_annotations.clone(),
                    },
                )
                .await
            {
                Ok(()) => {
                    let tid = task_id.to_string();
                    let rid = ctl.run_id.clone();
                    let turn_clone = turn_id.clone();
                    let (task, envs) = ctx
                        .run_ws(move |ws| {
                            ws.execute_task_command(
                                &tid,
                                Some(&rid),
                                TaskCommand::SteerTurn {
                                    turn_id: turn_clone,
                                    message,
                                    line_annotations,
                                },
                            )
                        })
                        .await?;
                    ctx.publish_task_events(&envs);
                    return Ok(SteerOutcome {
                        mode: "steered".into(),
                        turn_id: Some(turn_id),
                        followup_id: None,
                        task,
                    });
                }
                Err(GatewayError::Unsupported(_)) => {
                    // AG-03：批处理回退适配器不支持中途 Steer，平滑降级为持久化排队追问
                }
                Err(e) => return Err(Error::Other(e.to_string())),
            }
        }

        let followup_id = uuid::Uuid::new_v4().to_string();
        let fid_ret = followup_id.clone();
        let tid = task_id.to_string();
        let (mut task, envs) = ctx
            .run_ws(move |ws| {
                ws.execute_task_command(
                    &tid,
                    None,
                    TaskCommand::QueueFollowup {
                        followup_id,
                        message,
                        line_annotations,
                    },
                )
            })
            .await?;
        ctx.publish_task_events(&envs);

        // 若任务当前停留在 Verifying / AwaitingApproval（如验收后基于三态 Diff 提交行级批注），自动唤醒继续执行修正轮次！
        if live_ctl.is_none()
            && matches!(
                task.status,
                TaskStatus::Verifying | TaskStatus::AwaitingApproval | TaskStatus::Paused
            )
        {
            task = self.reenter_running_for_followup(&ctx, task_id).await?;
            self.spawn_task_execution(task_id.to_string()).await;
        } else if let Some(ctl) = live_ctl {
            ctl.wake.notify_waiters();
        }

        Ok(SteerOutcome {
            mode: "queued".into(),
            turn_id: None,
            followup_id: Some(fid_ret),
            task,
        })
    }

    pub async fn queue_followup(
        self: &Arc<Self>,
        task_id: &str,
        message: String,
        line_annotations: Vec<LineAnnotation>,
    ) -> Result<Task> {
        let ctx = self.upgrade_ctx()?;
        if message.trim().is_empty() && line_annotations.is_empty() {
            return Err(Error::Other("排队追问内容不能为空".into()));
        }
        let followup_id = uuid::Uuid::new_v4().to_string();
        let tid = task_id.to_string();
        let (mut task, envs) = ctx
            .run_ws(move |ws| {
                ws.execute_task_command(
                    &tid,
                    None,
                    TaskCommand::QueueFollowup {
                        followup_id,
                        message,
                        line_annotations,
                    },
                )
            })
            .await?;
        ctx.publish_task_events(&envs);

        let live_ctl = self.active.lock().await.get(task_id).cloned();
        if let Some(ctl) = live_ctl {
            ctl.wake.notify_waiters();
        } else if matches!(
            task.status,
            TaskStatus::Verifying | TaskStatus::AwaitingApproval
        ) {
            task = self.reenter_running_for_followup(&ctx, task_id).await?;
            self.spawn_task_execution(task_id.to_string()).await;
        }
        Ok(task)
    }

    pub async fn update_queued_followup(
        &self,
        task_id: &str,
        followup_id: String,
        message: String,
        line_annotations: Vec<LineAnnotation>,
    ) -> Result<Task> {
        let ctx = self.upgrade_ctx()?;
        let tid = task_id.to_string();
        let (task, envs) = ctx
            .run_ws(move |ws| {
                ws.execute_task_command(
                    &tid,
                    None,
                    TaskCommand::UpdateQueuedFollowup {
                        followup_id,
                        message,
                        line_annotations,
                    },
                )
            })
            .await?;
        ctx.publish_task_events(&envs);
        Ok(task)
    }

    pub async fn remove_queued_followup(&self, task_id: &str, followup_id: String) -> Result<Task> {
        let ctx = self.upgrade_ctx()?;
        let tid = task_id.to_string();
        let (task, envs) = ctx
            .run_ws(move |ws| {
                ws.execute_task_command(
                    &tid,
                    None,
                    TaskCommand::RemoveQueuedFollowup { followup_id },
                )
            })
            .await?;
        ctx.publish_task_events(&envs);
        Ok(task)
    }

    pub async fn interrupt_task(&self, task_id: &str, reason: Option<String>) -> Result<Task> {
        let ctx = self.upgrade_ctx()?;
        let live_ctl = self.active.lock().await.get(task_id).cloned();
        let mut interrupted_turn = "active-turn".to_string();
        if let Some(ctl) = live_ctl {
            ctl.pause_requested
                .store(true, std::sync::atomic::Ordering::SeqCst);
            if let Some(tid) = ctl.current_turn_id() {
                interrupted_turn = tid.clone();
                if let Some(sess) = ctl.current_session() {
                    let _ = sess.interrupt_turn(tid).await;
                }
            }
            ctl.wake.notify_waiters();
        }
        let tid = task_id.to_string();
        let (task, envs) = ctx
            .run_ws(move |ws| {
                ws.execute_task_command(
                    &tid,
                    None,
                    TaskCommand::InterruptTurn {
                        turn_id: interrupted_turn,
                        reason,
                    },
                )
            })
            .await?;
        ctx.publish_task_events(&envs);
        Ok(task)
    }

    pub async fn revert_checkpoint(
        &self,
        task_id: &str,
        turn_seq: u32,
        expected_revision: Option<u32>,
    ) -> Result<Task> {
        let ctx = self.upgrade_ctx()?;
        // 若当前存在运行中轮次，先优雅中断再回退工作树
        if let Some(ctl) = self.active.lock().await.get(task_id).cloned()
            && let (Some(sess), Some(turn_id)) = (ctl.current_session(), ctl.current_turn_id())
        {
            let _ = sess.interrupt_turn(turn_id).await;
        }
        let ws = self
            .load_or_reconstruct_workspace(&ctx, task_id)
            .await?
            .ok_or_else(|| Error::Other("任务工作区不存在，无法执行检查点回退".into()))?;
        let cp_store = CheckpointStore::new(ctx.paths.clone());
        cp_store
            .revert_to_checkpoint(&ws, task_id, turn_seq)
            .await?;

        let tid = task_id.to_string();
        let (task, envs) = ctx
            .run_ws(move |w| {
                w.execute_task_command(
                    &tid,
                    None,
                    TaskCommand::RevertCheckpoint {
                        expected_revision,
                        turn_seq,
                    },
                )
            })
            .await?;
        ctx.publish_task_events(&envs);
        Ok(task)
    }

    pub async fn switch_modes(
        &self,
        task_id: &str,
        interaction_mode: InteractionMode,
        permission_mode: PermissionMode,
        expected_revision: Option<u32>,
    ) -> Result<Task> {
        let ctx = self.upgrade_ctx()?;
        let tid = task_id.to_string();
        let (task, envs) = ctx
            .run_ws(move |ws| {
                ws.execute_task_command(
                    &tid,
                    None,
                    TaskCommand::SwitchModes {
                        expected_revision,
                        interaction_mode,
                        permission_mode,
                    },
                )
            })
            .await?;
        ctx.publish_task_events(&envs);

        if let Some(ctl) = self.active.lock().await.get(task_id).cloned()
            && let Some(sess) = ctl.current_session()
        {
            let _ = sess.set_modes(interaction_mode, permission_mode).await;
        }
        Ok(task)
    }

    /// 跨 Provider 会话热切换（PRD §7.1）：
    /// 切换前强制在 `ComplianceCheckpoint::ProviderSwitch` 通过目标 Profile 合规门禁，并自动附带已完成轮次与当前 Diff 交接摘要。
    pub async fn switch_profile(
        &self,
        task_id: &str,
        profile_id: String,
        expected_revision: Option<u32>,
    ) -> Result<Task> {
        let ctx = self.upgrade_ctx()?;
        let pid_lookup = profile_id.clone();
        let target_profile = ctx
            .run_ws(move |ws| ws.get_agent_profile(&pid_lookup))
            .await?
            .ok_or_else(|| Error::Other(format!("目标 Agent Profile 不存在：{profile_id}")))?;
        let has_key = ctx.has_agent_secret(&target_profile.id).unwrap_or(false);
        let policies = default_provider_policies();
        enforce_compliance_checkpoint(
            &target_profile,
            ComplianceCheckpoint::ProviderSwitch,
            &policies,
            has_key,
        )
        .await
        .map_err(|e| Error::PolicyDenied(e.to_string()))?;

        // 生成跨 Provider 结构化交接摘要
        let tid_agg = task_id.to_string();
        let agg = ctx
            .run_ws(move |ws| ws.load_task_aggregate(&tid_agg))
            .await?
            .ok_or_else(|| Error::Other("自主任务不存在".into()))?;
        let handoff = build_provider_handoff_summary(&agg);

        if let Some(ctl) = self.active.lock().await.get(task_id).cloned() {
            ctl.profile_switch_requested
                .store(true, std::sync::atomic::Ordering::SeqCst);
            if let Some(sess) = ctl.current_session() {
                let _ = sess.close().await;
            }
            ctl.wake.notify_waiters();
        }

        let tid = task_id.to_string();
        let (task, envs) = ctx
            .run_ws(move |ws| {
                ws.execute_task_command(
                    &tid,
                    None,
                    TaskCommand::SwitchProfile {
                        expected_revision,
                        profile_id,
                        handoff_summary: Some(handoff),
                    },
                )
            })
            .await?;
        ctx.publish_task_events(&envs);
        Ok(task)
    }

    pub async fn provide_input(
        self: &Arc<Self>,
        task_id: &str,
        answers: HashMap<String, String>,
        expected_revision: Option<u32>,
    ) -> Result<Task> {
        let ctx = self.upgrade_ctx()?;
        let tid = task_id.to_string();
        let ans_for_cmd = answers.clone();
        let (task, envs) = ctx
            .run_ws(move |ws| {
                ws.execute_task_command(
                    &tid,
                    None,
                    TaskCommand::ProvideInput {
                        expected_revision,
                        answers: ans_for_cmd,
                    },
                )
            })
            .await?;
        ctx.publish_task_events(&envs);

        let live_ctl = self.active.lock().await.get(task_id).cloned();
        if let Some(ctl) = live_ctl {
            let req_id_opt = ctl.pending_input_req_id.lock().unwrap().take();
            if let (Some(req_id), Some(sess)) = (req_id_opt, ctl.current_session()) {
                let vec_answers = answers
                    .into_iter()
                    .map(|(k, v)| {
                        let parts: Vec<String> = v
                            .lines()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .collect();
                        (k, if parts.is_empty() { vec![v] } else { parts })
                    })
                    .collect();
                let _ = sess
                    .respond_input(UserInputResponse {
                        request_id: req_id,
                        answers: vec_answers,
                    })
                    .await;
            }
            ctl.wake.notify_waiters();
        } else if task.status == TaskStatus::Running || task.status == TaskStatus::Planning {
            self.spawn_task_execution(task_id.to_string()).await;
        }
        Ok(task)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "与现有 RPC 审批参数及版本检查保持一致"
    )]
    pub async fn decide_approval(
        self: &Arc<Self>,
        caller: &CallerInfo,
        task_id: &str,
        approval_id: String,
        subject_version: Option<u32>,
        approved: bool,
        note: Option<String>,
        expected_revision: Option<u32>,
    ) -> Result<Task> {
        let ctx = self.upgrade_ctx()?;
        let tid_lookup = task_id.to_string();
        let aid_lookup = approval_id.clone();
        let approval_record = ctx
            .run_ws(move |ws| {
                Ok(ws
                    .list_approvals(Some(&tid_lookup))?
                    .into_iter()
                    .find(|a| a.id == aid_lookup))
            })
            .await?
            .ok_or_else(|| Error::Other(format!("审批单不存在：{approval_id}")))?;

        // 若是 `.seevon/worktree.toml` 钩子配方哈希审批通过，持久化记录该仓库配方 SHA-256 白名单
        if approved
            && approval_record.subject_type == "worktree_hook"
            && let Some(ref payload_str) = approval_record.payload_json
            && let Ok(val) = serde_json::from_str::<serde_json::Value>(payload_str)
            && let (Some(repo_path), Some(sha)) = (
                val.get("repoPath").and_then(|v| v.as_str()),
                val.get("configSha256").and_then(|v| v.as_str()),
            )
        {
            let rp = repo_path.to_string();
            let sh = sha.to_string();
            let actor = caller.actor.clone();
            ctx.run_ws(move |ws| ws.approve_worktree_hook(&rp, &sh, &actor))
                .await?;
        }

        let tid = task_id.to_string();
        let actor_name = caller.actor.clone();
        let note_clone = note.clone();
        let (task, envs) = ctx
            .run_ws(move |ws| {
                ws.execute_task_command(
                    &tid,
                    None,
                    TaskCommand::DecideApproval {
                        expected_revision,
                        approval_id,
                        subject_version,
                        approved,
                        actor: actor_name,
                        note: note_clone,
                    },
                )
            })
            .await?;
        ctx.publish_task_events(&envs);

        let live_ctl = self.active.lock().await.get(task_id).cloned();
        if let Some(ctl) = live_ctl {
            if approval_record.subject_type == "tool_permission"
                && let (Some(req_id), Some(sess)) =
                    (approval_record.subject_id.clone(), ctl.current_session())
            {
                let _ = sess
                    .respond_permission(PermissionDecision {
                        request_id: req_id,
                        approved,
                        allow_for_session: false,
                        note,
                    })
                    .await;
            }
            ctl.wake.notify_waiters();
        } else if task.status == TaskStatus::Running {
            self.spawn_task_execution(task_id.to_string()).await;
        }
        Ok(task)
    }

    pub async fn pause_task(&self, task_id: &str, expected_revision: Option<u32>) -> Result<Task> {
        let ctx = self.upgrade_ctx()?;
        if let Some(ctl) = self.active.lock().await.get(task_id).cloned() {
            ctl.pause_requested
                .store(true, std::sync::atomic::Ordering::SeqCst);
            if let (Some(sess), Some(turn_id)) = (ctl.current_session(), ctl.current_turn_id()) {
                let _ = sess.interrupt_turn(turn_id).await;
            }
            ctl.wake.notify_waiters();
        }
        let tid = task_id.to_string();
        let (task, envs) = ctx
            .run_ws(move |ws| {
                ws.execute_task_command(
                    &tid,
                    None,
                    TaskCommand::TransitionStatus {
                        expected_revision,
                        next_status: TaskStatus::Paused,
                        reason: Some("用户暂停自主任务".into()),
                    },
                )
            })
            .await?;
        ctx.publish_task_events(&envs);
        Ok(task)
    }

    pub async fn resume_task(
        self: &Arc<Self>,
        task_id: &str,
        expected_revision: Option<u32>,
    ) -> Result<Task> {
        let ctx = self.upgrade_ctx()?;
        let tid = task_id.to_string();
        let agg = ctx
            .run_ws(move |ws| ws.load_task_aggregate(&tid))
            .await?
            .ok_or_else(|| Error::Other("自主任务不存在".into()))?;
        let cur_task = agg
            .task
            .ok_or_else(|| Error::Other("自主任务不存在".into()))?;

        let target = if cur_task.status == TaskStatus::Paused {
            agg.resume_target_status
                .filter(|s| cur_task.status.can_transition_to(*s))
                .unwrap_or(TaskStatus::Running)
        } else {
            TaskStatus::Running
        };

        let tid2 = task_id.to_string();
        let (task, envs) = ctx
            .run_ws(move |ws| {
                ws.execute_task_command(
                    &tid2,
                    None,
                    TaskCommand::TransitionStatus {
                        expected_revision,
                        next_status: target,
                        reason: Some("恢复自主任务执行".into()),
                    },
                )
            })
            .await?;
        ctx.publish_task_events(&envs);
        self.spawn_task_execution(task.id.clone()).await;
        Ok(task)
    }

    pub async fn retry_task(
        self: &Arc<Self>,
        task_id: &str,
        expected_revision: Option<u32>,
    ) -> Result<Task> {
        let ctx = self.upgrade_ctx()?;
        let tid = task_id.to_string();
        let (task, envs) = ctx
            .run_ws(move |ws| {
                ws.execute_task_command(&tid, None, TaskCommand::RetryTask { expected_revision })
            })
            .await?;
        ctx.publish_task_events(&envs);
        self.spawn_task_execution(task.id.clone()).await;
        Ok(task)
    }

    pub async fn cancel_task(&self, task_id: &str, expected_revision: Option<u32>) -> Result<Task> {
        let ctx = self.upgrade_ctx()?;
        let tid = task_id.to_string();
        let (mut task, envs) = ctx
            .run_ws(move |ws| {
                ws.execute_task_command(&tid, None, TaskCommand::CancelTask { expected_revision })
            })
            .await?;
        ctx.publish_task_events(&envs);

        if let Some(ctl) = self.active.lock().await.get(task_id).cloned() {
            ctl.cancel_requested
                .store(true, std::sync::atomic::Ordering::SeqCst);
            if let (Some(sess), Some(turn_id)) = (ctl.current_session(), ctl.current_turn_id()) {
                let _ = sess.interrupt_turn(turn_id).await;
            }
            if let Some(sess) = ctl.current_session() {
                let _ = sess.close().await;
            }
            ctl.wake.notify_waiters();
        } else if task.status == TaskStatus::Cancelling {
            let tid2 = task_id.to_string();
            let (done_task, done_envs) = ctx
                .run_ws(move |ws| {
                    ws.execute_task_command(
                        &tid2,
                        None,
                        TaskCommand::CompleteCancellation {
                            expected_revision: None,
                        },
                    )
                })
                .await?;
            ctx.publish_task_events(&done_envs);
            task = done_task;
        }
        Ok(task)
    }

    pub async fn delete_task(&self, task_id: &str) -> Result<()> {
        let ctx = self.upgrade_ctx()?;
        if let Some(ctl) = self.active.lock().await.remove(task_id) {
            ctl.cancel_requested
                .store(true, std::sync::atomic::Ordering::SeqCst);
            if let Some(sess) = ctl.current_session() {
                let _ = sess.close().await;
            }
            ctl.wake.notify_waiters();
        }

        if let Ok(Some(ws)) = self.load_or_reconstruct_workspace(&ctx, task_id).await {
            let mgr = WorktreeManager::new(ctx.paths.clone());
            let cp_store = CheckpointStore::new(ctx.paths.clone());
            if let Some(ref repo) = ws.repo_path {
                let _ = cp_store.gc_task_checkpoints(repo, task_id).await;
            }
            let _ = mgr.teardown_workspace(&ws, None, true).await;
        }
        let art_dir = ctx.paths.artifacts_dir().join(task_id);
        let _ = std::fs::remove_dir_all(art_dir);

        let tid = task_id.to_string();
        ctx.run_ws(move |w| w.delete_task(&tid)).await?;
        ctx.emit_empty(TASKS_EVENT);
        ctx.emit_empty(ATTENTION_EVENT);
        Ok(())
    }

    /// 手动或自动运行 D-10 非 Agent 独立验收门禁。
    pub async fn run_validation(self: &Arc<Self>, task_id: &str) -> Result<ValidationResult> {
        let ctx = self.upgrade_ctx()?;
        let tid = task_id.to_string();
        let task = ctx
            .run_ws(move |w| w.get_task(&tid))
            .await?
            .ok_or_else(|| Error::Other("自主任务不存在".into()))?;
        let ws = self
            .load_or_reconstruct_workspace(&ctx, task_id)
            .await?
            .ok_or_else(|| Error::Other("任务尚未准备隔离工作区，无法执行独立验收".into()))?;

        if task.status != TaskStatus::Verifying
            && task.status.can_transition_to(TaskStatus::Verifying)
        {
            let tid_v = task_id.to_string();
            let (_, envs) = ctx
                .run_ws(move |w| {
                    w.execute_task_command(
                        &tid_v,
                        None,
                        TaskCommand::TransitionStatus {
                            expected_revision: None,
                            next_status: TaskStatus::Verifying,
                            reason: Some("开始执行 D-10 非 Agent 独立验收".into()),
                        },
                    )
                })
                .await?;
            ctx.publish_task_events(&envs);
        }

        let approved_cmds = ctx.config().intelligence.approved_validation_commands;
        let validator = IndependentValidator::new(ctx.paths.clone());
        let val_res = validator
            .validate(task_id, &task.spec, &ws, &approved_cmds)
            .await?;

        let tid_rec = task_id.to_string();
        let val_clone = val_res.clone();
        let require_deliv_approval = task.spec.approval.delivery_required;
        let deliv_aid = require_deliv_approval.then(|| uuid::Uuid::new_v4().to_string());
        let (_, envs) = ctx
            .run_ws(move |w| {
                w.execute_task_command(
                    &tid_rec,
                    None,
                    TaskCommand::RecordValidationResult {
                        expected_revision: None,
                        result: val_clone,
                        require_delivery_approval: require_deliv_approval,
                        delivery_approval_id: deliv_aid,
                    },
                )
            })
            .await?;
        ctx.publish_task_events(&envs);
        Ok(val_res)
    }

    pub async fn land_task_deliverables(
        &self,
        caller: &CallerInfo,
        task_id: &str,
        input: LandDeliverablesInput,
    ) -> Result<LandDeliverablesOutput> {
        let ctx = self.upgrade_ctx()?;
        let ws = self
            .load_or_reconstruct_workspace(&ctx, task_id)
            .await?
            .ok_or_else(|| Error::Other("任务工作区不存在，无法导出或交付产物".into()))?;
        Box::pin(land_deliverables(&ctx, caller, task_id, &ws, input)).await
    }

    pub async fn apply_task_patch(
        &self,
        task_id: &str,
        target_repo_path: Option<&str>,
    ) -> Result<String> {
        let ctx = self.upgrade_ctx()?;
        let ws = self
            .load_or_reconstruct_workspace(&ctx, task_id)
            .await?
            .ok_or_else(|| Error::Other("任务工作区不存在，无法应用补丁".into()))?;
        apply_verified_task_patch(&ctx, task_id, &ws, target_repo_path).await
    }

    // ==================== 崩溃恢复与双轨后台 Reactor 调度 ====================

    pub async fn recover_unfinished_runs(self: &Arc<Self>) -> Result<usize> {
        let ctx = self.upgrade_ctx()?;
        let unfinished = ctx.run_ws(|ws| ws.list_unfinished_workflow_runs()).await?;
        let mut resumed = 0usize;
        for mut run in unfinished {
            let tid = run.task_id.clone();
            let Some(task) = ctx.run_ws(move |ws| ws.get_task(&tid)).await? else {
                continue;
            };
            if task.status.is_terminal() {
                run.status = "finished".into();
                run.updated_at = chrono::Utc::now().timestamp_millis();
                let r_done = run.clone();
                let _ = ctx.run_ws(move |ws| ws.save_workflow_run(&r_done)).await;
                continue;
            }
            if matches!(
                task.status,
                TaskStatus::Queued
                    | TaskStatus::Contextualizing
                    | TaskStatus::Planning
                    | TaskStatus::Running
            ) {
                self.spawn_task_execution(task.id.clone()).await;
                resumed += 1;
            }
        }
        Ok(resumed)
    }

    pub async fn spawn_task_execution(self: &Arc<Self>, task_id: String) {
        {
            let map = self.active.lock().await;
            if let Some(existing) = map.get(&task_id) {
                existing.wake.notify_waiters();
                return;
            }
        }

        let run_id = uuid::Uuid::new_v4().to_string();
        let ctl = ActiveTaskControl::new(run_id.clone());
        {
            let mut map = self.active.lock().await;
            if map.contains_key(&task_id) {
                return;
            }
            map.insert(task_id.clone(), ctl.clone());
        }

        let runtime = self.clone();
        tokio::spawn(async move {
            let outcome = Box::pin(runtime.drive_task_lifecycle(&task_id, &run_id, &ctl)).await;
            runtime.active.lock().await.remove(&task_id);
            if let Err(err) = outcome
                && let Ok(ctx) = runtime.upgrade_ctx()
            {
                let tid = task_id.clone();
                let err_msg = err.to_string();
                if let Ok((_, envs)) = ctx
                    .run_ws(move |ws| {
                        let Some(cur) = ws.get_task(&tid)? else {
                            return Ok((
                                Task {
                                    id: tid,
                                    title: String::new(),
                                    objective: String::new(),
                                    status: TaskStatus::Failed,
                                    revision: 1,
                                    spec: TaskSpec::default(),
                                    plan: None,
                                    created_at: 0,
                                    updated_at: 0,
                                },
                                Vec::new(),
                            ));
                        };
                        if cur.status.is_terminal() || cur.status == TaskStatus::Paused {
                            return Ok((cur, Vec::new()));
                        }
                        if cur.status == TaskStatus::Cancelling {
                            return ws.execute_task_command(
                                &tid,
                                None,
                                TaskCommand::CompleteCancellation {
                                    expected_revision: None,
                                },
                            );
                        }
                        ws.execute_task_command(
                            &tid,
                            None,
                            TaskCommand::FailTask {
                                expected_revision: None,
                                error: err_msg,
                            },
                        )
                    })
                    .await
                {
                    ctx.publish_task_events(&envs);
                }
            }
        });
    }

    async fn drive_task_lifecycle(
        self: &Arc<Self>,
        task_id: &str,
        run_id: &str,
        ctl: &Arc<ActiveTaskControl>,
    ) -> Result<()> {
        let ctx = self.upgrade_ctx()?;
        // 在准备工作树之前排除其他宿主的重复启动，避免后启动者将运行中的任务标为失败。
        let lock_dir = ctx.paths.artifacts_dir();
        std::fs::create_dir_all(&lock_dir)?;
        let run_lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(lock_dir.join(format!(
                ".run-{}.lock",
                seevon_execution::sha256_hex(task_id.as_bytes())
            )))?;
        match run_lock.try_lock() {
            Ok(()) => (),
            Err(std::fs::TryLockError::WouldBlock) => return Ok(()),
            Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
        }
        let tid = task_id.to_string();
        let mut agg = ctx
            .run_ws(move |ws| ws.load_task_aggregate(&tid))
            .await?
            .ok_or_else(|| Error::Other("自主任务不存在".into()))?;
        let mut task = agg
            .task
            .clone()
            .ok_or_else(|| Error::Other("自主任务不存在".into()))?;

        if task.status.is_terminal() || task.status == TaskStatus::Draft {
            return Ok(());
        }

        // 1. 准备或复用三态工作区 + 获取单调递增 Fencing Token 工作区租约
        let prev_run = {
            let t = task_id.to_string();
            ctx.run_ws(move |ws| ws.get_latest_workflow_run(&t)).await?
        };
        let attempt_no = prev_run.as_ref().map(|r| r.attempt + 1).unwrap_or(1);
        let prepared_ws = self
            .prepare_and_persist_workspace(&ctx, &task, run_id, ctl)
            .await?;

        if check_early_stop(&ctx, task_id, ctl).await? {
            return Ok(());
        }

        let workspace_key = std::fs::canonicalize(&prepared_ws.root_path)?
            .to_string_lossy()
            .to_string();
        let wk = workspace_key.clone();
        let tid = task_id.to_string();
        let wait = ctx
            .run_ws(move |ws| ws.remaining_task_lease_ms(&wk, &tid))
            .await?;
        if wait > 0 {
            let until = tokio::time::Instant::now()
                + Duration::from_millis(wait.min(WORKSPACE_LEASE_TTL_MS as u64));
            loop {
                tokio::select! {
                    _ = tokio::time::sleep_until(until) => break,
                    _ = ctl.wake.notified() => if check_early_stop(&ctx,task_id,ctl).await? {return Ok(());},
                }
            }
            if check_early_stop(&ctx, task_id, ctl).await? {
                return Ok(());
            }
        }
        let lease = {
            let wk = workspace_key.clone();
            let tid_l = task_id.to_string();
            let rid_l = run_id.to_string();
            let cm = prepared_ws.checkout_mode;
            ctx.run_ws(move |ws| {
                ws.acquire_workspace_lease(
                    &wk,
                    &tid_l,
                    &rid_l,
                    cm,
                    std::process::id(),
                    WORKSPACE_LEASE_TTL_MS,
                )
            })
            .await?
        };

        let mut release = LeaseRelease {
            ctx: ctx.clone(),
            key: lease.workspace_key.clone(),
            token: lease.fencing_token,
            released: false,
        };
        // 心跳与执行共享生命周期。执行退出、保存失败或 Future 被丢弃时不留下后台循环。
        let heartbeat = async {
            loop {
                tokio::time::sleep(Duration::from_secs(15)).await;
                let key = lease.workspace_key.clone();
                let token = lease.fencing_token;
                match ctx
                    .run_ws(move |ws| {
                        ws.heartbeat_workspace_lease(&key, token, WORKSPACE_LEASE_TTL_MS)
                    })
                    .await
                {
                    Ok(true) => (),
                    Ok(false) => break Error::Conflict("工作区租约已失效，终止当前执行".into()),
                    Err(e) => break e,
                }
            }
        };

        let mut wf_run = WorkflowRun {
            id: run_id.to_string(),
            task_id: task_id.to_string(),
            attempt: attempt_no,
            runtime: task.spec.execution.runtime.clone(),
            status: "running".into(),
            checkout_mode: prepared_ws.checkout_mode,
            worktree_path: Some(prepared_ws.root_path.to_string_lossy().to_string()),
            branch_name: prepared_ws.branch_name.clone(),
            base_commit: prepared_ws.base_commit.clone(),
            external_session_id: prev_run.and_then(|r| r.external_session_id),
            active_profile_id: task.spec.default_profile_id.clone(),
            active_turn_id: None,
            active_turn_seq: agg.active_turn_seq,
            candidate_hash: agg.candidate_hash.clone(),
            lease_id: Some(lease.workspace_key.clone()),
            fencing_token: lease.fencing_token,
            error: None,
            started_at: chrono::Utc::now().timestamp_millis(),
            updated_at: chrono::Utc::now().timestamp_millis(),
        };
        let exec_res = tokio::select! {
            biased;
            error = heartbeat => {
                ctl.cancel_requested.store(true,std::sync::atomic::Ordering::Release);
                if let Some(session) = ctl.current_session() {
                    let _ = tokio::time::timeout(Duration::from_secs(3),session.close()).await;
                }
                Err(error)
            },
            result = async {
                save_run(&ctx,&wf_run).await?;
                self.execute_dual_track(&ctx,&mut task,&mut agg,&mut wf_run,&prepared_ws,ctl).await
            } => result,
        };
        let rel_wk = lease.workspace_key.clone();
        let rel_ft = lease.fencing_token;
        release.released = ctx
            .run_ws(move |ws| ws.release_workspace_lease(&rel_wk, rel_ft))
            .await
            .is_ok();

        wf_run.status = if exec_res.is_ok() {
            "completed".into()
        } else {
            "failed".into()
        };
        wf_run.error = exec_res.as_ref().err().map(ToString::to_string);
        wf_run.updated_at = chrono::Utc::now().timestamp_millis();
        let _ = save_run(&ctx, &wf_run).await;

        exec_res
    }

    async fn execute_dual_track(
        self: &Arc<Self>,
        ctx: &Arc<AppContext>,
        task: &mut Task,
        agg: &mut TaskAggregate,
        wf_run: &mut WorkflowRun,
        ws: &PreparedWorkspace,
        ctl: &Arc<ActiveTaskControl>,
    ) -> Result<()> {
        // 阶段 A：QUEUED -> CONTEXTUALIZING（构建受控上下文快照）
        if task.status == TaskStatus::Queued {
            *task = exec_cmd(
                ctx,
                &task.id,
                Some(&wf_run.id),
                TaskCommand::TransitionStatus {
                    expected_revision: None,
                    next_status: TaskStatus::Contextualizing,
                    reason: Some("开始采集受控上下文快照".into()),
                },
            )
            .await?;
        }

        let built_ctx =
            build_context_snapshot(ctx, task, &ws.root_path, ws.base_commit.clone()).await?;
        if agg.context_snapshot.is_none() || task.status == TaskStatus::Contextualizing {
            *task = exec_cmd(
                ctx,
                &task.id,
                Some(&wf_run.id),
                TaskCommand::RecordContextSnapshot {
                    expected_revision: None,
                    snapshot: built_ctx.snapshot.clone(),
                },
            )
            .await?;
        }

        if check_early_stop(ctx, &task.id, ctl).await? {
            return Ok(());
        }

        // 阶段 B：CONTEXTUALIZING -> PLANNING（按轨道合成单节点快速计划或加载受治理 DAG）
        if task.status == TaskStatus::Contextualizing {
            *task = exec_cmd(
                ctx,
                &task.id,
                Some(&wf_run.id),
                TaskCommand::TransitionStatus {
                    expected_revision: None,
                    next_status: TaskStatus::Planning,
                    reason: Some("生成执行计划".into()),
                },
            )
            .await?;
        }

        if task.plan.is_none() {
            let plan = build_plan_for_spec(&task.spec)?;
            let plan_approval_id = (task.spec.track == ExecutionTrack::GovernedWorkflow
                && task.spec.requires_plan_approval())
            .then(|| uuid::Uuid::new_v4().to_string());
            *task = exec_cmd(
                ctx,
                &task.id,
                Some(&wf_run.id),
                TaskCommand::CreatePlan {
                    expected_revision: None,
                    plan,
                    approval_id: plan_approval_id,
                },
            )
            .await?;
        }

        // 若受治理工作流要求前置计划审批，挂起等待人工批准
        if task.status == TaskStatus::AwaitingApproval {
            wait_until_unblocked(ctx, &task.id, ctl).await?;
            if check_early_stop(ctx, &task.id, ctl).await? {
                return Ok(());
            }
            *task = reload_task(ctx, &task.id).await?;
            if task.status != TaskStatus::Running && task.status != TaskStatus::Planning {
                return Ok(());
            }
        }

        // 阶段 C：按双轨路由进入 FastThread 或 GovernedWorkflow 执行器
        match task.spec.track {
            ExecutionTrack::FastThread => {
                Box::pin(self.run_fast_thread_loop(
                    ctx,
                    task,
                    wf_run,
                    ws,
                    &built_ctx.prompt_bundle,
                    ctl,
                ))
                .await
            }
            ExecutionTrack::GovernedWorkflow => {
                Box::pin(self.run_governed_workflow_dag(
                    ctx,
                    task,
                    wf_run,
                    ws,
                    &built_ctx.prompt_bundle,
                    ctl,
                ))
                .await
            }
        }
    }

    async fn run_fast_thread_loop(
        self: &Arc<Self>,
        ctx: &Arc<AppContext>,
        task: &mut Task,
        wf_run: &mut WorkflowRun,
        ws: &PreparedWorkspace,
        context_bundle: &str,
        ctl: &Arc<ActiveTaskControl>,
    ) -> Result<()> {
        // 若处于 Plan 模式（或 FastThread 开启了 plan_required），先运行只读规划轮次生成内联方案提案
        if task.status == TaskStatus::Planning && task.spec.requires_plan_approval() {
            let profile = resolve_profile_for_role(ctx, &task.spec, "planner").await?;
            let (mut boxed_sess, caps) = open_or_resume_agent_session(
                ctx,
                &task.id,
                &profile,
                ws,
                wf_run.external_session_id.as_deref(),
                InteractionMode::Plan,
                task.spec.permission_mode,
                true,
                !task.spec.execution.allowed_domains.is_empty()
                    || task.spec.execution.allowed_domains.is_empty(),
            )
            .await?;
            wf_run.external_session_id = boxed_sess.external_session_id();
            wf_run.active_profile_id = Some(profile.id.clone());
            save_run(ctx, wf_run).await?;

            let mut events = boxed_sess
                .take_events()
                .ok_or_else(|| Error::Other("无法获取规划会话事件流".into()))?;
            let sess: Arc<dyn AgentSession> = Arc::from(boxed_sess);
            *ctl.session.lock().unwrap() = Some(sess.clone());
            *ctl.capabilities.lock().unwrap() = Some(caps);

            let plan_prompt = build_initial_turn_prompt(task, context_bundle, true);
            let turn_seq = next_turn_seq(ctx, &task.id).await?;
            verify_run_lease(ctx, wf_run).await?;
            let (summary, maybe_proposed) = drive_single_agent_turn(
                ctx,
                &task.id,
                &wf_run.id,
                &profile.id,
                turn_seq,
                plan_prompt,
                Vec::new(),
                &sess,
                &mut events,
                ctl,
            )
            .await?;

            let _ = sess.close().await;
            *ctl.session.lock().unwrap() = None;

            if check_early_stop(ctx, &task.id, ctl).await? {
                return Ok(());
            }

            let proposed = maybe_proposed.unwrap_or_else(|| ProposedPlan {
                version: 1,
                summary: if summary.trim().is_empty() {
                    format!("针对「{}」的执行方案提案", task.title)
                } else {
                    summary
                },
                steps: vec!["实施核心改动".into(), "运行 D-10 独立验收".into()],
                affected_paths: task.spec.execution.allowed_paths.clone(),
                acceptance_criteria: task.spec.acceptance_criteria.clone(),
            });
            *task = exec_cmd(
                ctx,
                &task.id,
                Some(&wf_run.id),
                TaskCommand::ProposePlan {
                    expected_revision: None,
                    proposed,
                    approval_id: Some(uuid::Uuid::new_v4().to_string()),
                },
            )
            .await?;

            wait_until_unblocked(ctx, &task.id, ctl).await?;
            if check_early_stop(ctx, &task.id, ctl).await? {
                return Ok(());
            }
            *task = reload_task(ctx, &task.id).await?;
            if task.status != TaskStatus::Running {
                return Ok(());
            }
        } else if task.status == TaskStatus::Planning {
            *task = exec_cmd(
                ctx,
                &task.id,
                Some(&wf_run.id),
                TaskCommand::TransitionStatus {
                    expected_revision: None,
                    next_status: TaskStatus::Running,
                    reason: Some("FastThread 直接进入构建执行".into()),
                },
            )
            .await?;
        }

        let mut repair_attempts_used = 0u32;

        // 外层会话循环：支持跨 Provider 热切换后在同一 Worktree 无缝重开新 Provider 会话
        'session_loop: loop {
            if check_early_stop(ctx, &task.id, ctl).await? {
                return Ok(());
            }
            *task = reload_task(ctx, &task.id).await?;
            let profile = resolve_profile_for_role(ctx, &task.spec, "developer").await?;
            ctl.profile_switch_requested
                .store(false, std::sync::atomic::Ordering::SeqCst);

            let read_only_ws = task.spec.workflow_id == "code-review-v1";
            let resume_id = if wf_run.active_profile_id.as_deref() == Some(profile.id.as_str()) {
                wf_run.external_session_id.as_deref()
            } else {
                None
            };

            let (mut boxed_sess, caps) = open_or_resume_agent_session(
                ctx,
                &task.id,
                &profile,
                ws,
                resume_id,
                task.spec.interaction_mode,
                task.spec.permission_mode,
                read_only_ws,
                true,
            )
            .await?;

            wf_run.external_session_id = boxed_sess.external_session_id();
            wf_run.active_profile_id = Some(profile.id.clone());
            save_run(ctx, wf_run).await?;

            let mut events = boxed_sess
                .take_events()
                .ok_or_else(|| Error::Other("无法获取 Agent 会话事件流".into()))?;
            let sess: Arc<dyn AgentSession> = Arc::from(boxed_sess);
            *ctl.session.lock().unwrap() = Some(sess.clone());
            *ctl.capabilities.lock().unwrap() = Some(caps);

            let cp_store = CheckpointStore::new(ctx.paths.clone());

            loop {
                if check_early_stop(ctx, &task.id, ctl).await? {
                    let _ = sess.close().await;
                    *ctl.session.lock().unwrap() = None;
                    return Ok(());
                }
                if ctl
                    .profile_switch_requested
                    .load(std::sync::atomic::Ordering::SeqCst)
                {
                    let _ = sess.close().await;
                    *ctl.session.lock().unwrap() = None;
                    continue 'session_loop;
                }

                // 决定本轮输入：优先消费已排队的持久化追问（QueuedFollowup），否则若是首轮则发送初始目标提示词
                let (turn_prompt, turn_annotations) =
                    match pop_next_queued_followup(ctx, &task.id, &wf_run.id).await? {
                        Some(fu) => (fu.message, fu.line_annotations),
                        None => {
                            let cur_turn_seq = current_turn_seq(ctx, &task.id).await?;
                            if cur_turn_seq == 0 {
                                (
                                    build_initial_turn_prompt(task, context_bundle, false),
                                    Vec::new(),
                                )
                            } else {
                                // 没有更多排队追问：跳出轮次循环，进入 D-10 独立验收！
                                break;
                            }
                        }
                    };

                let turn_seq = next_turn_seq(ctx, &task.id).await?;
                wf_run.active_turn_seq = turn_seq;
                save_run(ctx, wf_run).await?;

                verify_run_lease(ctx, wf_run).await?;
                let (summary, _) = drive_single_agent_turn(
                    ctx,
                    &task.id,
                    &wf_run.id,
                    &profile.id,
                    turn_seq,
                    turn_prompt,
                    turn_annotations,
                    &sess,
                    &mut events,
                    ctl,
                )
                .await?;

                if check_early_stop(ctx, &task.id, ctl).await? {
                    let _ = sess.close().await;
                    *ctl.session.lock().unwrap() = None;
                    return Ok(());
                }

                // 捕获隐藏引用检查点并推进 CompleteTurn
                verify_run_lease(ctx, wf_run).await?;
                let captured = cp_store
                    .capture_turn_checkpoint(ws, &task.id, turn_seq, &summary)
                    .await?;
                wf_run.candidate_hash = Some(captured.checkpoint.tree_hash.clone());
                save_run(ctx, wf_run).await?;

                let _ = exec_cmd(
                    ctx,
                    &task.id,
                    Some(&wf_run.id),
                    TaskCommand::CaptureCheckpoint {
                        checkpoint: captured.checkpoint.clone(),
                    },
                )
                .await?;
                *task = exec_cmd(
                    ctx,
                    &task.id,
                    Some(&wf_run.id),
                    TaskCommand::CompleteTurn {
                        turn_id: format!("turn-{turn_seq}"),
                        turn_seq,
                        summary,
                        candidate_hash: Some(captured.checkpoint.tree_hash),
                    },
                )
                .await?;

                // 若本轮结束后尚有新入队的持久化追问，继续在同一会话内执行下一轮
                if has_queued_followups(ctx, &task.id).await? {
                    continue;
                }

                // 进入 D-10 非 Agent 独立验收门禁（VAL-01）
                let val_res = self.run_validation(&task.id).await?;
                *task = reload_task(ctx, &task.id).await?;

                if val_res.is_passed() {
                    let _ = sess.close().await;
                    *ctl.session.lock().unwrap() = None;
                    if !task.spec.approval.delivery_required {
                        let _ = self
                            .land_task_deliverables(
                                &CallerInfo::desktop(),
                                &task.id,
                                LandDeliverablesInput {
                                    sync_jira_comment: false,
                                    complete_task: true,
                                    ..Default::default()
                                },
                            )
                            .await?;
                    }
                    return Ok(());
                }

                // D-10 独立验收未通过：若未超过自动自愈次数上限，将客观失败证据注入修复轮次重试！
                if repair_attempts_used < task.spec.execution.max_repair_attempts {
                    repair_attempts_used += 1;
                    *task = exec_cmd(
                        ctx,
                        &task.id,
                        Some(&wf_run.id),
                        TaskCommand::TransitionStatus {
                            expected_revision: None,
                            next_status: TaskStatus::Running,
                            reason: Some(format!(
                                "D-10 独立验收未通过，启动第 {repair_attempts_used}/{} 次自动修复",
                                task.spec.execution.max_repair_attempts
                            )),
                        },
                    )
                    .await?;
                    let repair_fid = uuid::Uuid::new_v4().to_string();
                    let repair_prompt =
                        build_validation_repair_prompt(&val_res, repair_attempts_used);
                    let _ = exec_cmd(
                        ctx,
                        &task.id,
                        Some(&wf_run.id),
                        TaskCommand::QueueFollowup {
                            followup_id: repair_fid,
                            message: repair_prompt,
                            line_annotations: Vec::new(),
                        },
                    )
                    .await?;
                    continue;
                } else {
                    let _ = sess.close().await;
                    *ctl.session.lock().unwrap() = None;
                    let failed_checks: Vec<String> = val_res
                        .checks
                        .iter()
                        .filter(|c| c.required && !c.passed)
                        .map(|c| format!("{}: {}", c.check_id, c.summary))
                        .collect();
                    *task = exec_cmd(
                        ctx,
                        &task.id,
                        Some(&wf_run.id),
                        TaskCommand::FailTask {
                            expected_revision: None,
                            error: format!(
                                "D-10 独立验收未通过（已重试 {repair_attempts_used} 次）：{}",
                                failed_checks.join("; ")
                            ),
                        },
                    )
                    .await?;
                    return Ok(());
                }
            }

            // 当前已无待派发追问但工作区此前已有改动：执行一次独立验收收敛状态
            let _ = sess.close().await;
            *ctl.session.lock().unwrap() = None;
            let val_res = self.run_validation(&task.id).await?;
            *task = reload_task(ctx, &task.id).await?;
            if val_res.is_passed() && !task.spec.approval.delivery_required {
                let _ = self
                    .land_task_deliverables(
                        &CallerInfo::desktop(),
                        &task.id,
                        LandDeliverablesInput {
                            sync_jira_comment: false,
                            complete_task: true,
                            ..Default::default()
                        },
                    )
                    .await?;
            }
            return Ok(());
        }
    }

    /// 受治理工作流（`GovernedWorkflow`）拓扑波次并行 DAG 执行器 + `Integrator` 合并 + D-10 最终独立验收。
    async fn run_governed_workflow_dag(
        self: &Arc<Self>,
        ctx: &Arc<AppContext>,
        task: &mut Task,
        wf_run: &mut WorkflowRun,
        main_ws: &PreparedWorkspace,
        context_bundle: &str,
        ctl: &Arc<ActiveTaskControl>,
    ) -> Result<()> {
        if task.status == TaskStatus::Planning {
            *task = exec_cmd(
                ctx,
                &task.id,
                Some(&wf_run.id),
                TaskCommand::TransitionStatus {
                    expected_revision: None,
                    next_status: TaskStatus::Running,
                    reason: Some("开始按拓扑波次执行受治理 DAG 工作流".into()),
                },
            )
            .await?;
        }

        let plan = task
            .plan
            .clone()
            .ok_or_else(|| Error::Other("受治理工作流缺少已生成计划 DAG".into()))?;
        let waves = topological_waves(&plan.nodes)?;
        let cp_store = CheckpointStore::new(ctx.paths.clone());
        let mut wave_summaries: Vec<String> = Vec::new();

        for (wave_idx, wave_nodes) in waves.into_iter().enumerate() {
            if check_early_stop(ctx, &task.id, ctl).await? {
                return Ok(());
            }

            // 波次中仅包含纯宿主控制面节点（Integrator / Validator / Delivery）时，由平台自身引擎执行而非拉起 Agent 会话
            let agent_nodes: Vec<PlanNode> = wave_nodes
                .into_iter()
                .filter(|n| {
                    !matches!(
                        n.role,
                        RoleKind::Integrator | RoleKind::Validator | RoleKind::Delivery
                    )
                })
                .collect();
            if agent_nodes.is_empty() {
                continue;
            }

            let is_parallel_wave = agent_nodes.len() > 1
                && main_ws.checkout_mode != CheckoutMode::ScratchWorkspace
                && main_ws.repo_path.is_some();

            if !is_parallel_wave {
                for node in agent_nodes {
                    if check_early_stop(ctx, &task.id, ctl).await? {
                        return Ok(());
                    }
                    let summary = self
                        .execute_single_dag_node(
                            ctx,
                            task,
                            wf_run,
                            &node,
                            main_ws,
                            context_bundle,
                            &wave_summaries.join("\n"),
                            ctl,
                        )
                        .await?;
                    wave_summaries.push(format!("- [{}] {}: {}", node.id, node.title, summary));
                    let seq = next_turn_seq(ctx, &task.id).await?;
                    verify_run_lease(ctx, wf_run).await?;
                    let cp = cp_store
                        .capture_turn_checkpoint(
                            main_ws,
                            &task.id,
                            seq,
                            &format!("DAG 节点 {} 完成", node.title),
                        )
                        .await?;
                    let _ = exec_cmd(
                        ctx,
                        &task.id,
                        Some(&wf_run.id),
                        TaskCommand::CaptureCheckpoint {
                            checkpoint: cp.checkpoint,
                        },
                    )
                    .await?;
                }
            } else {
                // 并行波次：每个子节点独立 Sub-Worktree + Semaphore 并发限流 + Integrator 自动合并（PRD §9.2 / AG-04）
                let repo_path = main_ws.repo_path.clone().unwrap();
                let (head_commit, _) = cp_store.snapshot_workspace_tree_hash(main_ws).await?;
                let base_ref = main_ws.base_commit.clone().unwrap_or(head_commit);
                let approved_hashes = load_approved_hook_hashes(ctx, &repo_path).await?;
                let sem = Arc::new(Semaphore::new(
                    task.spec.execution.max_parallel_nodes.max(1) as usize,
                ));
                let prior_notes = wave_summaries.join("\n");

                let mut handles = tokio::task::JoinSet::new();
                for (position, node) in agent_nodes.into_iter().enumerate() {
                    let permit_sem = sem.clone();
                    let rt = self.clone();
                    let c_ctx = ctx.clone();
                    let c_task = task.clone();
                    let c_run_id = wf_run.id.clone();
                    let lease_id = wf_run.lease_id.clone();
                    let fencing_token = wf_run.fencing_token;
                    let c_repo = repo_path.clone();
                    let c_base = base_ref.clone();
                    let c_hashes = approved_hashes.clone();
                    let c_ctx_bundle = context_bundle.to_string();
                    let c_prior = prior_notes.clone();
                    let c_ctl = ctl.clone();

                    handles.spawn(async move {
                        let _permit = permit_sem
                            .acquire_owned()
                            .await
                            .map_err(|e| Error::Other(e.to_string()))?;
                        let mgr = WorktreeManager::new(c_ctx.paths.clone());
                        let node_ws = mgr
                            .prepare_node_worktree(
                                &c_task.id, &node.id, &c_repo, &c_base, &c_hashes,
                            )
                            .await?;
                        let mut dummy_run = WorkflowRun {
                            id: c_run_id,
                            task_id: c_task.id.clone(),
                            attempt: 1,
                            runtime: c_task.spec.execution.runtime.clone(),
                            status: "running".into(),
                            checkout_mode: CheckoutMode::IsolatedWorktree,
                            worktree_path: Some(node_ws.root_path.to_string_lossy().to_string()),
                            branch_name: node_ws.branch_name.clone(),
                            base_commit: node_ws.base_commit.clone(),
                            external_session_id: None,
                            active_profile_id: None,
                            active_turn_id: None,
                            active_turn_seq: 0,
                            candidate_hash: None,
                            lease_id,
                            fencing_token,
                            error: None,
                            started_at: chrono::Utc::now().timestamp_millis(),
                            updated_at: chrono::Utc::now().timestamp_millis(),
                        };
                        let summary_res = rt
                            .execute_single_dag_node(
                                &c_ctx,
                                &c_task,
                                &mut dummy_run,
                                &node,
                                &node_ws,
                                &c_ctx_bundle,
                                &c_prior,
                                &c_ctl,
                            )
                            .await;
                        match summary_res {
                            Ok(summary) => {
                                mgr.commit_node_worktree(&node_ws, &node.id, &node.title)
                                    .await?;
                                Ok((position, (node, node_ws, summary)))
                            }
                            Err(e) => {
                                let _ = mgr.teardown_workspace(&node_ws, None, true).await;
                                Err(e)
                            }
                        }
                    });
                }

                let mut completed = Vec::new();
                while let Some(res) = handles.join_next().await {
                    completed.push(res.map_err(|e| Error::Other(e.to_string()))??);
                }
                completed.sort_by_key(|(position, _)| *position);
                let finished_nodes: Vec<_> = completed.into_iter().map(|(_, item)| item).collect();

                let mgr = WorktreeManager::new(ctx.paths.clone());
                let branch_names: Vec<String> = finished_nodes
                    .iter()
                    .filter_map(|(_, nws, _)| nws.branch_name.clone())
                    .collect();

                verify_run_lease(ctx, wf_run).await?;
                let merge_outcome = mgr.integrate_node_branches(main_ws, &branch_names).await?;
                for (_, nws, _) in &finished_nodes {
                    let _ = mgr.teardown_workspace(nws, None, true).await;
                }

                match merge_outcome {
                    IntegrationOutcome::Merged { .. } => {
                        for (node, _, summary) in finished_nodes {
                            wave_summaries
                                .push(format!("- [{}] {}: {}", node.id, node.title, summary));
                        }
                        let seq = next_turn_seq(ctx, &task.id).await?;
                        verify_run_lease(ctx, wf_run).await?;
                        let cp = cp_store
                            .capture_turn_checkpoint(
                                main_ws,
                                &task.id,
                                seq,
                                &format!("并行波次 #{} 合并完成", wave_idx + 1),
                            )
                            .await?;
                        let _ = exec_cmd(
                            ctx,
                            &task.id,
                            Some(&wf_run.id),
                            TaskCommand::CaptureCheckpoint {
                                checkpoint: cp.checkpoint.clone(),
                            },
                        )
                        .await?;
                        let _ = exec_cmd(
                            ctx,
                            &task.id,
                            Some(&wf_run.id),
                            TaskCommand::CompleteTurn {
                                turn_id: format!("wave-{}", wave_idx + 1),
                                turn_seq: seq,
                                summary: format!(
                                    "并行波次 #{} 已由 Integrator 无冲突合并",
                                    wave_idx + 1
                                ),
                                candidate_hash: Some(cp.checkpoint.tree_hash),
                            },
                        )
                        .await?;
                    }
                    IntegrationOutcome::Conflict {
                        conflicted_branch,
                        conflicting_files,
                    } => {
                        return Err(Error::Conflict(format!(
                            "并行节点分支 `{conflicted_branch}` 合并发生写路径冲突：{:?}",
                            conflicting_files
                        )));
                    }
                }
            }
        }

        // 所有 DAG 节点执行并集成完毕后，统一运行 D-10 非 Agent 独立验收门禁！
        let val_res = self.run_validation(&task.id).await?;
        *task = reload_task(ctx, &task.id).await?;
        if !val_res.is_passed() {
            return Err(Error::Other(
                "受治理 DAG 工作流最终 D-10 独立验收未通过".into(),
            ));
        }
        if !task.spec.approval.delivery_required {
            let _ = self
                .land_task_deliverables(
                    &CallerInfo::desktop(),
                    &task.id,
                    LandDeliverablesInput {
                        sync_jira_comment: false,
                        complete_task: true,
                        ..Default::default()
                    },
                )
                .await?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_single_dag_node(
        &self,
        ctx: &Arc<AppContext>,
        task: &Task,
        wf_run: &mut WorkflowRun,
        node: &PlanNode,
        node_ws: &PreparedWorkspace,
        context_bundle: &str,
        prior_summaries: &str,
        ctl: &Arc<ActiveTaskControl>,
    ) -> Result<String> {
        let profile = resolve_profile_for_role(ctx, &task.spec, node.role.as_str()).await?;
        let has_key = ctx.has_agent_secret(&profile.id).unwrap_or(false);
        let policies = default_provider_policies();
        let (adapter, _caps, _) = create_adapter_for_profile(
            &profile,
            ComplianceCheckpoint::NodeSchedule,
            &policies,
            has_key,
        )
        .await
        .map_err(|e| Error::PolicyDenied(e.to_string()))?;

        let started_at = chrono::Utc::now().timestamp_millis();
        let mut attempt = NodeAttempt {
            id: uuid::Uuid::new_v4().to_string(),
            run_id: wf_run.id.clone(),
            task_id: task.id.clone(),
            node_id: node.id.clone(),
            role: node.role.as_str().to_string(),
            attempt: 1,
            status: "running".into(),
            profile_id: Some(profile.id.clone()),
            worktree_path: Some(node_ws.root_path.to_string_lossy().to_string()),
            branch_name: node_ws.branch_name.clone(),
            external_session_id: None,
            output_hash: None,
            summary: String::new(),
            error: None,
            started_at,
            finished_at: None,
        };
        save_node_attempt(ctx, &attempt).await?;

        let read_only_node = node.role.is_read_only() || task.spec.workflow_id == "code-review-v1";
        let api_key = ctx.agent_secret(&profile.id).ok().flatten();
        let mut boxed_sess = adapter
            .open_session(SessionOpenRequest {
                task_id: format!("{}-{}", task.id, node.id),
                app_paths: ctx.paths.clone(),
                workspace_root: node_ws.root_path.clone(),
                git_common_dir: node_ws.git_common_dir.clone(),
                interaction_mode: if node.role == RoleKind::Planner {
                    InteractionMode::Plan
                } else {
                    InteractionMode::Build
                },
                permission_mode: task.spec.permission_mode,
                model: profile.model.clone(),
                system_instructions: Some(format!(
                    "当前执行工作流节点 [{}] ({})，职责角色：{}。",
                    node.id,
                    node.title,
                    node.role.as_str()
                )),
                api_key,
                extra_args: Vec::new(),
                allow_network: true,
                read_only_workspace: read_only_node,
            })
            .await
            .map_err(|e| Error::Other(e.to_string()))?;

        attempt.external_session_id = boxed_sess.external_session_id();
        save_node_attempt(ctx, &attempt).await?;

        let mut events = boxed_sess
            .take_events()
            .ok_or_else(|| Error::Other("无法获取 DAG 节点事件流".into()))?;
        let sess: Arc<dyn AgentSession> = Arc::from(boxed_sess);

        let mut node_prompt = format!(
            "## 总任务目标\n{}\n\n## 当前节点职责：`{}` ({})\n",
            task.spec.objective,
            node.title,
            node.role.as_str()
        );
        if !node.write_paths.is_empty() {
            node_prompt.push_str(&format!(
                "- 本节点独占允许写入路径：`{}`（严禁修改范围外文件）\n",
                node.write_paths.join(", ")
            ));
        } else if !node.allowed_paths.is_empty() {
            node_prompt.push_str(&format!(
                "- 本节点允许修改路径：`{}`\n",
                node.allowed_paths.join(", ")
            ));
        }
        if !prior_summaries.trim().is_empty() {
            node_prompt.push_str(&format!("\n## 前置波次节点产出摘要\n{prior_summaries}\n"));
        }
        if !context_bundle.trim().is_empty() {
            node_prompt.push_str(&format!("\n## 受控上下文参考\n{context_bundle}\n"));
        }

        let turn_seq = next_turn_seq(ctx, &task.id).await?;
        verify_run_lease(ctx, wf_run).await?;
        let res = drive_single_agent_turn(
            ctx,
            &task.id,
            &wf_run.id,
            &profile.id,
            turn_seq,
            node_prompt,
            Vec::new(),
            &sess,
            &mut events,
            ctl,
        )
        .await;
        let _ = sess.close().await;

        match res {
            Ok((summary, _)) => {
                let cp_store = CheckpointStore::new(ctx.paths.clone());
                let out_hash = cp_store
                    .snapshot_workspace_tree_hash(node_ws)
                    .await
                    .ok()
                    .map(|(h, _)| h);
                attempt.status = "succeeded".into();
                attempt.output_hash = out_hash;
                attempt.summary = summary.clone();
                attempt.finished_at = Some(chrono::Utc::now().timestamp_millis());
                save_node_attempt(ctx, &attempt).await?;
                Ok(summary)
            }
            Err(err) => {
                attempt.status = "failed".into();
                attempt.error = Some(err.to_string());
                attempt.finished_at = Some(chrono::Utc::now().timestamp_millis());
                let _ = save_node_attempt(ctx, &attempt).await;
                Err(err)
            }
        }
    }

    // ==================== 工作区持久化与恢复辅助 ====================

    async fn prepare_and_persist_workspace(
        &self,
        ctx: &Arc<AppContext>,
        task: &Task,
        run_id: &str,
        ctl: &Arc<ActiveTaskControl>,
    ) -> Result<PreparedWorkspace> {
        if let Some(existing) = self.load_or_reconstruct_workspace(ctx, &task.id).await?
            && existing.root_path.exists()
        {
            return Ok(existing);
        }

        let repo_path = task
            .spec
            .execution
            .workspace_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let approved_hashes = match &repo_path {
            Some(rp) => load_approved_hook_hashes(ctx, rp).await?,
            None => HashSet::new(),
        };

        let mgr = WorktreeManager::new(ctx.paths.clone());
        let mut ws = mgr
            .prepare_workspace(
                &task.id,
                task.spec.effective_checkout_mode(),
                repo_path.as_deref(),
                &approved_hashes,
            )
            .await?;

        // 若 `.seevon/worktree.toml` 包含未审批钩子或 `.env` 克隆请求，创建哈希绑定审批单等待人工决策（PRD §11.2）
        if let Some(ref pending_hook) = ws.pending_recipe_approval {
            let approval_id = uuid::Uuid::new_v4().to_string();
            let approval = Approval {
                id: approval_id.clone(),
                task_id: task.id.clone(),
                subject_type: "worktree_hook".into(),
                subject_id: Some(pending_hook.config_sha256.clone()),
                subject_version: 1,
                requested_action: format!(
                    "批准仓库冷启动配方 `{}` 初始化钩子（SHA-256: {}）",
                    pending_hook.recipe_path,
                    &pending_hook.config_sha256[..12.min(pending_hook.config_sha256.len())]
                ),
                status: ApprovalStatus::Pending,
                actor: None,
                decision_note: None,
                payload_json: serde_json::to_string(pending_hook).ok(),
                expires_at: None,
                created_at: chrono::Utc::now().timestamp_millis(),
                decided_at: None,
            };
            let _ = exec_cmd(
                ctx,
                &task.id,
                Some(run_id),
                TaskCommand::RequestApproval {
                    expected_revision: None,
                    approval,
                },
            )
            .await?;

            wait_until_unblocked(ctx, &task.id, ctl).await?;
            if let Some(ref rp) = repo_path {
                let refreshed_hashes = load_approved_hook_hashes(ctx, rp).await?;
                if refreshed_hashes.contains(&pending_hook.config_sha256) {
                    ws = mgr
                        .prepare_workspace(
                            &task.id,
                            task.spec.effective_checkout_mode(),
                            Some(rp.as_path()),
                            &refreshed_hashes,
                        )
                        .await?;
                }
            }
        }

        let meta_dir = ctx.paths.artifacts_dir().join(&task.id);
        std::fs::create_dir_all(&meta_dir)?;
        std::fs::write(
            meta_dir.join("workspace-meta.json"),
            serde_json::to_vec_pretty(&ws)?,
        )?;
        Ok(ws)
    }

    async fn load_or_reconstruct_workspace(
        &self,
        ctx: &Arc<AppContext>,
        task_id: &str,
    ) -> Result<Option<PreparedWorkspace>> {
        let meta_file = ctx
            .paths
            .artifacts_dir()
            .join(task_id)
            .join("workspace-meta.json");
        if let Ok(bytes) = std::fs::read(&meta_file)
            && let Ok(ws) = serde_json::from_slice::<PreparedWorkspace>(&bytes)
        {
            return Ok(Some(ws));
        }

        let tid = task_id.to_string();
        let (task_opt, run_opt) = ctx
            .run_ws(move |w| Ok((w.get_task(&tid)?, w.get_latest_workflow_run(&tid)?)))
            .await?;
        let (Some(task), Some(run)) = (task_opt, run_opt) else {
            return Ok(None);
        };
        let Some(wt_path) = run
            .worktree_path
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
        else {
            return Ok(None);
        };
        let repo_path = task
            .spec
            .execution
            .workspace_path
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from);
        Ok(Some(PreparedWorkspace {
            checkout_mode: run.checkout_mode,
            root_path: wt_path,
            git_common_dir: repo_path.as_ref().map(|r| r.join(".git")),
            repo_path,
            branch_name: run.branch_name,
            base_commit: run.base_commit,
            pre_existing_dirty_files: Vec::new(),
            cloned_caches: Vec::new(),
            shared_env: Default::default(),
            pending_recipe_approval: None,
        }))
    }

    async fn reenter_running_for_followup(
        &self,
        ctx: &Arc<AppContext>,
        task_id: &str,
    ) -> Result<Task> {
        let tid = task_id.to_string();
        let agg = ctx
            .run_ws(move |ws| ws.load_task_aggregate(&tid))
            .await?
            .ok_or_else(|| Error::Other("自主任务不存在".into()))?;
        for pending in agg
            .approvals
            .iter()
            .filter(|a| a.status == ApprovalStatus::Pending && a.subject_type == "delivery")
        {
            let aid = pending.id.clone();
            let sv = pending.subject_version;
            let _ = exec_cmd(
                ctx,
                task_id,
                None,
                TaskCommand::DecideApproval {
                    expected_revision: None,
                    approval_id: aid,
                    subject_version: Some(sv),
                    approved: false,
                    actor: "user-followup".into(),
                    note: Some("用户追加修改批注或追问，继续执行".into()),
                },
            )
            .await;
        }

        let cur = reload_task(ctx, task_id).await?;
        if cur.status != TaskStatus::Running && cur.status.can_transition_to(TaskStatus::Running) {
            exec_cmd(
                ctx,
                task_id,
                None,
                TaskCommand::TransitionStatus {
                    expected_revision: None,
                    next_status: TaskStatus::Running,
                    reason: Some("执行追加修改指令".into()),
                },
            )
            .await
        } else {
            Ok(cur)
        }
    }
}

// ==================== 内部单轮驱动、DAG 拓扑与提示词构建辅助 ====================

async fn verify_run_lease(ctx: &Arc<AppContext>, run: &WorkflowRun) -> Result<()> {
    let key = run
        .lease_id
        .clone()
        .ok_or_else(|| Error::Conflict("缺少工作区租约".into()))?;
    let token = run.fencing_token;
    if !ctx
        .run_ws(move |ws| ws.heartbeat_workspace_lease(&key, token, WORKSPACE_LEASE_TTL_MS))
        .await?
    {
        return Err(Error::Conflict("工作区租约已失效，停止写入".into()));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn drive_single_agent_turn(
    ctx: &Arc<AppContext>,
    task_id: &str,
    run_id: &str,
    profile_id: &str,
    turn_seq: u32,
    prompt: String,
    line_annotations: Vec<LineAnnotation>,
    sess: &Arc<dyn AgentSession>,
    events: &mut seevon_agent_gateway::EventStream,
    ctl: &Arc<ActiveTaskControl>,
) -> Result<(String, Option<ProposedPlan>)> {
    let formatted_prompt = format_prompt_with_annotations(&prompt, &line_annotations);
    let turn_id = sess
        .start_turn(TurnRequest {
            prompt: prompt.clone(),
            line_annotations,
        })
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

    *ctl.active_turn_id.lock().unwrap() = Some(turn_id.clone());
    let _ = exec_cmd(
        ctx,
        task_id,
        Some(run_id),
        TaskCommand::StartTurn {
            run_id: run_id.to_string(),
            turn_id: turn_id.clone(),
            turn_seq,
            prompt: formatted_prompt,
            profile_id: Some(profile_id.to_string()),
        },
    )
    .await?;

    let mut accumulated_text = String::new();
    let mut proposed_plan: Option<ProposedPlan> = None;

    while let Some(ev) = events.recv().await {
        match ev {
            SessionEvent::SessionOpened { .. } | SessionEvent::TurnStarted { .. } => {}
            SessionEvent::MessageDelta {
                turn_id: t_opt,
                item_id,
                stream_kind,
                delta,
            } => {
                if stream_kind == "assistant" {
                    accumulated_text.push_str(&delta);
                }
                let _ = exec_cmd(
                    ctx,
                    task_id,
                    Some(run_id),
                    TaskCommand::AppendAgentDelta {
                        run_id: Some(run_id.to_string()),
                        turn_id: t_opt.or_else(|| Some(turn_id.clone())),
                        item_id,
                        stream_kind,
                        delta,
                    },
                )
                .await;
            }
            SessionEvent::PlanProposed { proposed } => {
                proposed_plan = Some(proposed.clone());
                let _ = exec_cmd(
                    ctx,
                    task_id,
                    Some(run_id),
                    TaskCommand::ProposePlan {
                        expected_revision: None,
                        proposed,
                        approval_id: None,
                    },
                )
                .await;
            }
            SessionEvent::ToolCompleted {
                turn_id: t_opt,
                tool_name,
                summary,
                ok,
            } => {
                let _ = exec_cmd(
                    ctx,
                    task_id,
                    Some(run_id),
                    TaskCommand::CompleteAgentTool {
                        run_id: Some(run_id.to_string()),
                        turn_id: t_opt.or_else(|| Some(turn_id.clone())),
                        tool_name,
                        summary,
                        ok,
                    },
                )
                .await;
            }
            SessionEvent::PermissionRequested {
                request_id,
                tool_name,
                summary,
                raw_params,
            } => {
                let approval = Approval {
                    id: uuid::Uuid::new_v4().to_string(),
                    task_id: task_id.to_string(),
                    subject_type: "tool_permission".into(),
                    subject_id: Some(request_id),
                    subject_version: 1,
                    requested_action: format!("{tool_name}: {summary}"),
                    status: ApprovalStatus::Pending,
                    actor: None,
                    decision_note: None,
                    payload_json: Some(raw_params.to_string()),
                    expires_at: Some(chrono::Utc::now().timestamp_millis() + 30 * 60 * 1000),
                    created_at: chrono::Utc::now().timestamp_millis(),
                    decided_at: None,
                };
                let _ = exec_cmd(
                    ctx,
                    task_id,
                    Some(run_id),
                    TaskCommand::RequestApproval {
                        expected_revision: None,
                        approval,
                    },
                )
                .await?;
            }
            SessionEvent::InputRequested {
                request_id,
                questions,
            } => {
                *ctl.pending_input_req_id.lock().unwrap() = Some(request_id);
                let _ = exec_cmd(
                    ctx,
                    task_id,
                    Some(run_id),
                    TaskCommand::RequestInput {
                        expected_revision: None,
                        questions,
                        reason: "Agent 请求补充澄清信息".into(),
                    },
                )
                .await?;
            }
            SessionEvent::UsageUpdated {
                input_tokens,
                output_tokens,
                cost_usd_micros,
                cost_unknown,
            } => {
                let _ = exec_cmd(
                    ctx,
                    task_id,
                    Some(run_id),
                    TaskCommand::UpdateAgentUsage {
                        run_id: Some(run_id.to_string()),
                        input_tokens,
                        output_tokens,
                        cost_usd_micros,
                        cost_unknown,
                    },
                )
                .await;
            }
            SessionEvent::TurnCompleted { summary, .. } => {
                *ctl.active_turn_id.lock().unwrap() = None;
                let final_summary = if !summary.trim().is_empty() {
                    summary
                } else {
                    truncate_one_line(&accumulated_text, 240)
                };
                return Ok((final_summary, proposed_plan));
            }
            SessionEvent::TurnInterrupted { .. } => {
                *ctl.active_turn_id.lock().unwrap() = None;
                return Ok(("轮次已由用户中断".into(), proposed_plan));
            }
            SessionEvent::SessionFailed { error } => {
                *ctl.active_turn_id.lock().unwrap() = None;
                return Err(Error::Other(error));
            }
        }
    }

    *ctl.active_turn_id.lock().unwrap() = None;
    Ok((truncate_one_line(&accumulated_text, 240), proposed_plan))
}

#[allow(clippy::too_many_arguments)]
async fn open_or_resume_agent_session(
    ctx: &Arc<AppContext>,
    task_id: &str,
    profile: &AgentProfile,
    ws: &PreparedWorkspace,
    external_session_id: Option<&str>,
    interaction_mode: InteractionMode,
    permission_mode: PermissionMode,
    read_only_workspace: bool,
    allow_network: bool,
) -> Result<(Box<dyn AgentSession>, AgentCapabilities)> {
    let has_key = ctx.has_agent_secret(&profile.id).unwrap_or(false);
    let api_key = ctx.agent_secret(&profile.id).ok().flatten();
    let policies = default_provider_policies();

    let checkpoint = if external_session_id.is_some() {
        ComplianceCheckpoint::SessionResume
    } else {
        ComplianceCheckpoint::SessionOpen
    };
    let (adapter, caps, _) = create_adapter_for_profile(profile, checkpoint, &policies, has_key)
        .await
        .map_err(|e| Error::PolicyDenied(e.to_string()))?;

    let open_req = SessionOpenRequest {
        task_id: task_id.to_string(),
        app_paths: ctx.paths.clone(),
        workspace_root: ws.root_path.clone(),
        git_common_dir: ws.git_common_dir.clone(),
        interaction_mode,
        permission_mode,
        model: profile.model.clone(),
        system_instructions: None,
        api_key,
        extra_args: Vec::new(),
        allow_network,
        read_only_workspace,
    };

    if let Some(ext_id) = external_session_id
        && caps.resume_session
        && let Ok(resumed) = adapter
            .resume_session(SessionResumeRequest {
                external_session_id: ext_id.to_string(),
                open: open_req.clone(),
            })
            .await
    {
        return Ok((resumed, caps));
    }

    let opened = adapter
        .open_session(open_req)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;
    Ok((opened, caps))
}

async fn resolve_profile_for_role(
    ctx: &Arc<AppContext>,
    spec: &TaskSpec,
    role: &str,
) -> Result<AgentProfile> {
    let explicit_id = spec
        .role_profiles
        .get(role)
        .or(spec.default_profile_id.as_ref())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let profiles = ctx.run_ws(|ws| ws.list_agent_profiles()).await?;
    if let Some(ref pid) = explicit_id {
        let mut found = profiles
            .into_iter()
            .find(|p| p.id == *pid)
            .ok_or_else(|| Error::Other(format!("指定的 Agent Profile `{pid}` 不存在")))?;
        if !found.enabled {
            return Err(Error::Other(format!(
                "Agent Profile `{}` 当前已禁用",
                found.name
            )));
        }
        found.has_api_key = ctx.has_agent_secret(&found.id).unwrap_or(false);
        return Ok(found);
    }

    if let Some(mut matched) = profiles
        .iter()
        .find(|p| p.enabled && p.role_default.as_deref() == Some(role))
        .cloned()
        .or_else(|| profiles.into_iter().find(|p| p.enabled))
    {
        matched.has_api_key = ctx.has_agent_secret(&matched.id).unwrap_or(false);
        return Ok(matched);
    }

    Err(Error::Other(
        "尚未配置已启用的 Agent Profile；请前往「智能体」页面探测并一键采纳本机 CLI 或添加 API Key"
            .into(),
    ))
}

fn build_plan_for_spec(spec: &TaskSpec) -> Result<Plan> {
    match spec.track {
        ExecutionTrack::FastThread => Ok(synthesize_fast_thread_plan(spec, 1)),
        ExecutionTrack::GovernedWorkflow => {
            let templates = builtin_workflow_templates();
            let tpl = templates
                .into_iter()
                .find(|t| t.id == spec.workflow_id)
                .unwrap_or_else(|| {
                    builtin_workflow_templates()
                        .into_iter()
                        .find(|t| t.id == "software-delivery-v1")
                        .unwrap()
                });
            Ok(tpl.instantiate_plan(&spec.objective, &spec.acceptance_criteria, 1))
        }
    }
}

fn topological_waves(nodes: &[PlanNode]) -> Result<Vec<Vec<PlanNode>>> {
    let mut remaining: HashMap<String, PlanNode> =
        nodes.iter().map(|n| (n.id.clone(), n.clone())).collect();
    let mut completed: HashSet<String> = HashSet::new();
    let mut waves = Vec::new();

    while !remaining.is_empty() {
        let mut ready: Vec<PlanNode> = remaining
            .values()
            .filter(|n| n.depends_on.iter().all(|dep| completed.contains(dep)))
            .cloned()
            .collect();
        ready.sort_by(|a, b| a.id.cmp(&b.id));
        if ready.is_empty() {
            return Err(Error::Other("计划 DAG 存在循环依赖或悬空前置节点".into()));
        }
        for n in &ready {
            remaining.remove(&n.id);
            completed.insert(n.id.clone());
        }
        waves.push(ready);
    }
    Ok(waves)
}

fn build_initial_turn_prompt(task: &Task, context_bundle: &str, planning_only: bool) -> String {
    let mut out = String::new();
    if planning_only {
        out.push_str(
            "你正处于只读方案规划模式（Plan Mode）。请分析代码库与上下文，给出清晰的实施步骤、预计影响文件路径以及验收要点，不要修改任何文件。\n\n",
        );
    }
    out.push_str(&format!("## 任务目标\n{}\n", task.spec.objective));
    if !task.spec.acceptance_criteria.is_empty() {
        out.push_str("\n## 验收标准\n");
        for (i, c) in task.spec.acceptance_criteria.iter().enumerate() {
            out.push_str(&format!("{}. {c}\n", i + 1));
        }
    }
    if !task.spec.execution.allowed_paths.is_empty() {
        out.push_str(&format!(
            "\n## 允许修改的路径范围\n仅允许修改匹配以下白名单的文件：`{}`\n",
            task.spec.execution.allowed_paths.join(", ")
        ));
    }
    if !context_bundle.trim().is_empty() {
        out.push_str(&format!("\n## 关联上下文快照\n{context_bundle}\n"));
    }
    out
}

fn build_validation_repair_prompt(val: &ValidationResult, attempt: u32) -> String {
    let mut prompt = format!(
        "D-10 非 Agent 独立验收门禁未通过（自动修复尝试 #{attempt}）。请根据以下客观检查输出定位并修复全部失败项：\n\n"
    );
    for c in val.checks.iter().filter(|c| !c.passed) {
        prompt.push_str(&format!(
            "### 失败项 `{}`\n- 摘要：{}\n",
            c.check_id, c.summary
        ));
        if let Some(ref cmd) = c.command {
            prompt.push_str(&format!("- 执行命令：`{cmd}`\n"));
        }
        if !c.output_excerpt.trim().is_empty() {
            prompt.push_str(&format!("```\n{}\n```\n", c.output_excerpt.trim()));
        }
    }
    prompt
}

fn build_provider_handoff_summary(agg: &TaskAggregate) -> String {
    let title = agg
        .task
        .as_ref()
        .map(|t| t.title.as_str())
        .unwrap_or("未命名任务");
    let turns = agg.checkpoints.len();
    let latest_cp = agg
        .checkpoints
        .last()
        .map(|c| {
            format!(
                "Turn #{}: {} ({} files)",
                c.turn_seq, c.summary, c.files_changed
            )
        })
        .unwrap_or_else(|| "尚无已完成检查点".into());
    format!("跨 Provider 热切换交接（任务：{title}，已完成 {turns} 轮，最近检查点：{latest_cp}）")
}

fn apply_default_intelligence_settings(ctx: &AppContext, spec: &mut TaskSpec) {
    let cfg = ctx.config().intelligence;
    if spec
        .execution
        .workspace_path
        .as_deref()
        .is_none_or(|p| p.trim().is_empty())
        && !cfg.default_workspace_path.trim().is_empty()
        && !spec
            .deliverables
            .iter()
            .all(|d| matches!(d, DeliverableKind::Document | DeliverableKind::Summary))
    {
        spec.execution.workspace_path = Some(cfg.default_workspace_path);
    }
}

async fn exec_cmd(
    ctx: &Arc<AppContext>,
    task_id: &str,
    run_id: Option<&str>,
    cmd: TaskCommand,
) -> Result<Task> {
    let tid = task_id.to_string();
    let rid = run_id.map(str::to_string);
    let (task, envs) = ctx
        .run_ws(move |ws| ws.execute_task_command(&tid, rid.as_deref(), cmd))
        .await?;
    ctx.publish_task_events(&envs);
    Ok(task)
}

async fn reload_task(ctx: &Arc<AppContext>, task_id: &str) -> Result<Task> {
    let tid = task_id.to_string();
    ctx.run_ws(move |ws| ws.get_task(&tid))
        .await?
        .ok_or_else(|| Error::Other("自主任务不存在".into()))
}

async fn save_run(ctx: &Arc<AppContext>, run: &WorkflowRun) -> Result<()> {
    let r = run.clone();
    ctx.run_ws(move |ws| ws.save_workflow_run(&r)).await
}

async fn save_node_attempt(ctx: &Arc<AppContext>, attempt: &NodeAttempt) -> Result<()> {
    let a = attempt.clone();
    ctx.run_ws(move |ws| ws.save_node_attempt(&a)).await
}

async fn current_turn_seq(ctx: &Arc<AppContext>, task_id: &str) -> Result<u32> {
    let tid = task_id.to_string();
    let cps = ctx.run_ws(move |ws| ws.list_task_checkpoints(&tid)).await?;
    Ok(cps.last().map(|c| c.turn_seq).unwrap_or(0))
}

async fn next_turn_seq(ctx: &Arc<AppContext>, task_id: &str) -> Result<u32> {
    Ok(current_turn_seq(ctx, task_id).await? + 1)
}

async fn has_queued_followups(ctx: &Arc<AppContext>, task_id: &str) -> Result<bool> {
    let tid = task_id.to_string();
    let list = ctx.run_ws(move |ws| ws.list_queued_followups(&tid)).await?;
    Ok(list
        .iter()
        .any(|f| f.status == QueuedFollowupStatus::Queued))
}

async fn pop_next_queued_followup(
    ctx: &Arc<AppContext>,
    task_id: &str,
    run_id: &str,
) -> Result<Option<QueuedFollowup>> {
    let tid = task_id.to_string();
    let list = ctx.run_ws(move |ws| ws.list_queued_followups(&tid)).await?;
    let Some(next) = list
        .into_iter()
        .find(|f| f.status == QueuedFollowupStatus::Queued)
    else {
        return Ok(None);
    };
    let fid = next.id.clone();
    let _ = exec_cmd(
        ctx,
        task_id,
        Some(run_id),
        TaskCommand::DispatchQueuedFollowup { followup_id: fid },
    )
    .await?;
    Ok(Some(next))
}

async fn load_approved_hook_hashes(
    ctx: &Arc<AppContext>,
    repo_path: &Path,
) -> Result<HashSet<String>> {
    let recipe_file = repo_path.join(".seevon").join("worktree.toml");
    let Ok(bytes) = std::fs::read(&recipe_file) else {
        return Ok(HashSet::new());
    };
    let sha = seevon_execution::sha256_hex(&bytes);
    let canon = std::fs::canonicalize(repo_path)
        .unwrap_or_else(|_| repo_path.to_path_buf())
        .to_string_lossy()
        .to_string();
    let raw = repo_path.to_string_lossy().to_string();
    let sha_c = sha.clone();
    let approved = ctx
        .run_ws(move |ws| {
            Ok(ws.is_worktree_hook_approved(&canon, &sha_c)?
                || ws.is_worktree_hook_approved(&raw, &sha_c)?)
        })
        .await?;
    let mut set = HashSet::new();
    if approved {
        set.insert(sha);
    }
    Ok(set)
}

async fn check_early_stop(
    ctx: &Arc<AppContext>,
    task_id: &str,
    ctl: &Arc<ActiveTaskControl>,
) -> Result<bool> {
    if ctl
        .cancel_requested
        .load(std::sync::atomic::Ordering::SeqCst)
    {
        let cur = reload_task(ctx, task_id).await?;
        if cur.status == TaskStatus::Cancelling {
            let _ = exec_cmd(
                ctx,
                task_id,
                Some(&ctl.run_id),
                TaskCommand::CompleteCancellation {
                    expected_revision: None,
                },
            )
            .await?;
        }
        return Ok(true);
    }
    if ctl
        .pause_requested
        .load(std::sync::atomic::Ordering::SeqCst)
    {
        return Ok(true);
    }
    let cur = reload_task(ctx, task_id).await?;
    if cur.status == TaskStatus::Cancelling {
        let _ = exec_cmd(
            ctx,
            task_id,
            Some(&ctl.run_id),
            TaskCommand::CompleteCancellation {
                expected_revision: None,
            },
        )
        .await?;
        return Ok(true);
    }
    Ok(cur.status == TaskStatus::Paused || cur.status.is_terminal())
}

async fn wait_until_unblocked(
    ctx: &Arc<AppContext>,
    task_id: &str,
    ctl: &Arc<ActiveTaskControl>,
) -> Result<()> {
    loop {
        if ctl
            .cancel_requested
            .load(std::sync::atomic::Ordering::SeqCst)
            || ctl
                .pause_requested
                .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Ok(());
        }
        let cur = reload_task(ctx, task_id).await?;
        if !matches!(
            cur.status,
            TaskStatus::AwaitingApproval | TaskStatus::NeedsInput
        ) {
            return Ok(());
        }
        tokio::select! {
            _ = ctl.wake.notified() => {}
            _ = tokio::time::sleep(Duration::from_millis(500)) => {}
        }
    }
}

fn truncate_one_line(s: &str, max_chars: usize) -> String {
    let joined = s
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if joined.is_empty() {
        return "轮次执行完成".into();
    }
    match joined.char_indices().nth(max_chars) {
        Some((idx, _)) => format!("{}…", &joined[..idx]),
        None => joined,
    }
}
