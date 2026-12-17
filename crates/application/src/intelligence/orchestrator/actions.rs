use super::*;
use serde_json::{Value, json};

/// Nothing in this API accepts a caller-supplied path, command or delivery result.
#[derive(Deserialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum NodeAction {
    Reply {
        request_id: String,
        #[serde(default)]
        answers: HashMap<String, String>,
        approved: Option<bool>,
    },
    Pause {
        node_id: String,
        run_id: String,
    },
    Resume {
        node_id: String,
        run_id: String,
    },
    Retry {
        node_id: String,
        revision: u32,
        #[serde(default)]
        fresh: bool,
    },
    Replan {
        revision: u32,
        dynamic: bool,
        instruction: String,
        allowed_paths: Option<Vec<String>>,
        criteria: Option<Vec<String>>,
    },
    Rework {
        revision: u32,
        node_id: String,
        candidate: String,
        message: String,
        #[serde(default)]
        annotations: Vec<LineAnnotation>,
    },
    Resolve {
        id: String,
        candidate: String,
    },
    Message {
        node_id: String,
        message: String,
        run_id: String,
    },
    Resources,
    Release {
        attempt_id: String,
    },
    Patch {
        attempt_id: String,
    },
    Hibernate {
        node_id: String,
        run_id: String,
        #[serde(default)]
        reason: Option<String>,
    },
    Wake {
        node_id: String,
        revision: u32,
        #[serde(default)]
        fresh: bool,
    },
    SelectCandidate {
        revision: u32,
        node_id: String,
        attempt_id: String,
    },
    EditPlan {
        revision: u32,
        summary: String,
        nodes: Vec<PlanNode>,
        #[serde(default)]
        allowed_paths: Option<Vec<String>>,
        #[serde(default)]
        criteria: Option<Vec<String>>,
    },
}
impl IntelligenceRuntime {
    pub async fn coordinate(self: &Arc<Self>, task_id: &str, action: NodeAction) -> Result<Value> {
        use NodeAction::*;
        let ctx = self.upgrade_ctx()?;
        let state = load_aggregate(&ctx, task_id).await?;
        let task = state
            .task
            .as_ref()
            .ok_or_else(|| Error::Other("任务不存在".into()))?;
        let live = self.active.lock().await.get(task_id).cloned();
        let conflict = || Error::Conflict("执行版本或目标已失效，请刷新后重试".into());
        let node = |id: &str| {
            task.plan
                .as_ref()
                .and_then(|p| p.nodes.iter().find(|n| n.id == id))
                .ok_or_else(conflict)
        };
        let uid = || uuid::Uuid::new_v4().to_string();
        let (revision, change_request) = match action {
            Reply {
                request_id,
                answers,
                approved,
            } => {
                return Ok(json!(
                    self.reply_to_node(task_id, &request_id, answers, approved)
                        .await?
                ));
            }
            Resources | Release { .. } | Patch { .. } => {
                let main = self
                    .load_or_reconstruct_workspace(&ctx, task_id)
                    .await?
                    .ok_or_else(conflict)?;
                let mgr = WorktreeManager::new(ctx.paths.clone());
                let mut rows = vec![];
                let mut paths = HashSet::new();
                for e in state.workflow.iter().rev() {
                    let Change::Attempt { record: a } = e else {
                        continue;
                    };
                    if !a.worktree_path.as_ref().is_some_and(|p| {
                        Path::new(p)
                            .starts_with(ctx.paths.worktrees_dir().join(format!("{task_id}-nodes")))
                    }) {
                        continue;
                    }
                    let out = state.workflow.iter().find_map(|v| match v {
                        Change::Output {
                            attempt_id,
                            base,
                            commit,
                            ..
                        } if attempt_id == &a.id => Some((base, commit)),
                        _ => None,
                    });
                    if let Patch { attempt_id } = &action {
                        if attempt_id != &a.id {
                            continue;
                        }
                        let (base, commit) = out.ok_or_else(conflict)?;
                        return Ok(json!({"patch":mgr.child_patch(&main,base,commit).await?}));
                    }
                    if !paths.insert(a.worktree_path.clone()) {
                        continue;
                    }
                    let release = matches!(&action,Release{attempt_id} if attempt_id==&a.id);
                    let released = state
                        .workflow
                        .iter()
                        .any(|v| matches!(v,Change::Released{attempt_id} if attempt_id==&a.id));
                    let integrated = state.workflow.iter().any(
                        |v| matches!(v,Change::Integrated{attempts,..} if attempts.contains(&a.id)),
                    );
                    let result = if released {
                        Err(Error::Other("已回收".into()))
                    } else if a.status == "hibernated" || state.is_attempt_hibernated(&a.id) {
                        Err(Error::Other("会话已休眠，保留工作区供唤醒恢复".into()))
                    } else if live.is_some() || task.status != TaskStatus::Delivered {
                        Err(Error::Other("保留至交付且会话关闭".into()))
                    } else if let Some((_, commit)) = out
                        && (integrated || state.is_comparison_task())
                        && a.status == "succeeded"
                    {
                        mgr.inspect_child(&main, task_id, a, commit, release).await
                    } else {
                        Err(Error::Other("未集成或进程状态待核实".into()))
                    };
                    if release {
                        if !released {
                            result?;
                            change(
                                &ctx,
                                task_id,
                                &a.run_id,
                                Change::Released {
                                    attempt_id: a.id.clone(),
                                },
                            )
                            .await?;
                        }
                        return Ok(json!(true));
                    }
                    rows.push(json!({"nodeId":a.node_id,"attemptId":a.id,"branch":a.branch_name,"path":a.worktree_path,"bytes":result.as_ref().ok(),"reason":result.err().map(|e|e.to_string()),"patch":out.is_some()}));
                }
                if !matches!(action, Resources) {
                    return Err(conflict());
                }
                return Ok(json!(rows));
            }
            Pause {
                ref node_id,
                ref run_id,
            }
            | Resume {
                ref node_id,
                ref run_id,
            } => {
                let pause = matches!(action, Pause { .. });
                let parent = live
                    .as_ref()
                    .filter(|c| &c.run_id == run_id)
                    .ok_or_else(conflict)?;
                if !matches!(node(node_id)?.role, RoleKind::Developer | RoleKind::Qa) {
                    return Err(conflict());
                }
                let message = if pause {
                    parent.held.lock().unwrap().insert(node_id.clone());
                    let child = parent
                        .nodes
                        .lock()
                        .unwrap()
                        .values()
                        .find(|c| c.node.as_ref().is_some_and(|(n, _)| n == node_id))
                        .cloned();
                    if let Some(c) = child {
                        c.cancel_requested
                            .store(true, std::sync::atomic::Ordering::Release);
                        if let Some(s) = c.current_session() {
                            let _ = s.close().await;
                        }
                    }
                    "已暂停节点。继续时将从保存的输入重开会话"
                } else {
                    parent.held.lock().unwrap().remove(node_id);
                    "已恢复调度"
                };
                parent.wake.notify_waiters();
                change(
                    &ctx,
                    task_id,
                    run_id,
                    Change::Notice {
                        node_id: node_id.clone(),
                        message: message.into(),
                    },
                )
                .await?;
                return Ok(json!(true));
            }
            Message {
                node_id,
                message,
                run_id,
            } => {
                let parent = live
                    .as_ref()
                    .filter(|c| c.run_id == run_id)
                    .ok_or_else(conflict)?;
                let child = parent
                    .nodes
                    .lock()
                    .unwrap()
                    .values()
                    .find(|c| c.node.as_ref().is_some_and(|(n, _)| n == &node_id))
                    .cloned()
                    .ok_or_else(conflict)?;
                let session = child.current_session().ok_or_else(conflict)?;
                let turn_id = child.current_turn_id().ok_or_else(conflict)?;
                if message.trim().is_empty() {
                    return Err(conflict());
                }
                session
                    .steer_turn(
                        turn_id,
                        SteerInput {
                            message: message.clone(),
                            line_annotations: vec![],
                        },
                    )
                    .await
                    .map_err(|e| {
                        Error::Other(format!("当前节点不支持实时引导，请在结束后定向返工 · {e}"))
                    })?;
                change(
                    &ctx,
                    task_id,
                    &run_id,
                    Change::Message {
                        node_id,
                        from: "user".into(),
                        message,
                    },
                )
                .await?;
                return Ok(json!(true));
            }
            Resolve { id, candidate } => {
                if live.is_some()
                    || state.candidate_hash.as_ref() != Some(&candidate)
                    || !state
                        .workflow
                        .iter()
                        .any(|e| matches!(e,Change::Feedback{id:other,..} if other==&id))
                {
                    return Err(conflict());
                }
                change(&ctx, task_id, "user", Change::Resolved { id, candidate }).await?;
                return Ok(json!(true));
            }
            Retry {
                node_id,
                revision,
                fresh,
            } => {
                if !matches!(
                    node(&node_id)?.role,
                    RoleKind::Developer | RoleKind::Qa | RoleKind::Reviewer
                ) {
                    return Err(conflict());
                }
                (
                    revision,
                    Change::Retry {
                        node_id,
                        id: uid(),
                        fresh,
                    },
                )
            }
            Rework {
                revision,
                node_id,
                candidate,
                message,
                annotations,
            } => {
                if message.trim().is_empty() && annotations.is_empty()
                    || state.candidate_hash.as_ref() != Some(&candidate)
                    || !matches!(node(&node_id)?.role, RoleKind::Developer | RoleKind::Qa)
                {
                    return Err(conflict());
                }
                let ws = self
                    .load_or_reconstruct_workspace(&ctx, task_id)
                    .await?
                    .ok_or_else(conflict)?;
                if CheckpointStore::new(ctx.paths.clone())
                    .snapshot_workspace_tree_hash(&ws)
                    .await?
                    .0
                    != candidate
                {
                    return Err(Error::Conflict(
                        "代码已变化，请刷新差异并重新定位批注".into(),
                    ));
                }
                (
                    revision,
                    Change::Feedback {
                        id: uid(),
                        node_id,
                        candidate,
                        message,
                        annotations,
                    },
                )
            }
            Hibernate {
                node_id,
                run_id,
                reason,
            } => {
                let parent = live
                    .as_ref()
                    .filter(|c| c.run_id == run_id)
                    .ok_or_else(conflict)?;
                if !matches!(node(&node_id)?.role, RoleKind::Developer | RoleKind::Qa) {
                    return Err(conflict());
                }
                let child = parent
                    .nodes
                    .lock()
                    .unwrap()
                    .values()
                    .find(|c| c.node.as_ref().is_some_and(|(n, _)| n == &node_id))
                    .cloned()
                    .ok_or_else(conflict)?;
                let why = reason
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "用户主动休眠节点，已释放进程并保留工作区".into());
                *child.hibernate_reason.lock().unwrap() = Some(why);
                child
                    .hibernate_requested
                    .store(true, std::sync::atomic::Ordering::Release);
                parent.hibernated.lock().unwrap().insert(node_id.clone());
                if let Some(s) = child.current_session() {
                    let _ = s.close().await;
                }
                parent.wake.notify_waiters();
                return Ok(json!(true));
            }
            Wake {
                node_id,
                revision,
                fresh,
            } => {
                if !matches!(node(&node_id)?.role, RoleKind::Developer | RoleKind::Qa) {
                    return Err(conflict());
                }
                (
                    revision,
                    Change::Retry {
                        node_id,
                        id: uid(),
                        fresh,
                    },
                )
            }
            SelectCandidate {
                revision,
                node_id,
                attempt_id,
            } => {
                if !state.is_comparison_task() {
                    return Err(conflict());
                }
                let (commit, tree_hash) = state
                    .workflow
                    .iter()
                    .rev()
                    .find_map(|e| match e {
                        Change::CandidateEvaluated {
                            node_id: n,
                            attempt_id: a,
                            commit,
                            tree_hash,
                            ..
                        } if n == &node_id && a == &attempt_id => {
                            Some((commit.clone(), tree_hash.clone()))
                        }
                        _ => None,
                    })
                    .ok_or_else(conflict)?;
                (
                    revision,
                    Change::CandidateSelected {
                        node_id,
                        attempt_id,
                        commit,
                        tree_hash,
                    },
                )
            }
            EditPlan {
                revision,
                summary,
                nodes,
                allowed_paths,
                criteria,
            } => {
                if allowed_paths.as_ref().is_some_and(|paths| {
                    paths.len() > 64
                        || paths
                            .iter()
                            .any(|p| !planning::safe_path(p.trim_end_matches("/**")))
                }) || criteria.as_ref().is_some_and(|v| {
                    v.len() > 100 || v.iter().any(|c| c.trim().is_empty() || c.len() > 4096)
                }) {
                    return Err(Error::PolicyDenied("写入范围或验收条件无效".into()));
                }
                if task.spec.effective_checkout_mode() != CheckoutMode::IsolatedWorktree
                    || task.spec.execution.workspace_path.is_none()
                {
                    return Err(Error::Other(
                        "可视化编辑计划需要已绑定仓库的隔离工作区".into(),
                    ));
                }
                let mut preview_spec = task.spec.clone();
                preview_spec.workflow_id = "dynamic-v1".into();
                if let Some(paths) = &allowed_paths {
                    preview_spec.execution.allowed_paths = paths.clone();
                }
                if let Some(c) = &criteria {
                    preview_spec.acceptance_criteria = c.clone();
                }
                let mut preview_plan = build_plan_for_spec(&preview_spec)?;
                planning::validate_and_apply_nodes(
                    &mut preview_plan,
                    summary.clone(),
                    nodes.clone(),
                    &preview_spec,
                )?;
                let previous = task.plan.as_ref().or_else(|| {
                    state.workflow.iter().rev().find_map(|e| match e {
                        Change::PlanRequest { previous, .. } => previous.as_deref(),
                        _ => None,
                    })
                });
                let version = previous.map_or(1, |p| p.version + 1);
                (
                    revision,
                    Change::PlanRequest {
                        instruction: "可视化工作流编辑器修改计划".into(),
                        dynamic: true,
                        allowed_paths,
                        criteria,
                        previous_paths: task.spec.execution.allowed_paths.clone(),
                        version,
                        previous: previous.cloned().map(Box::new),
                        custom_nodes: Some(nodes),
                        summary: Some(summary),
                    },
                )
            }
            Replan {
                revision,
                dynamic,
                instruction,
                allowed_paths,
                criteria,
            } => {
                if allowed_paths.as_ref().is_some_and(|paths| {
                    paths.len() > 64
                        || paths
                            .iter()
                            .any(|p| !planning::safe_path(p.trim_end_matches("/**")))
                }) || criteria.as_ref().is_some_and(|v| {
                    v.len() > 100 || v.iter().any(|c| c.trim().is_empty() || c.len() > 4096)
                }) {
                    return Err(Error::PolicyDenied("写入范围或验收条件无效".into()));
                }
                if task.spec.effective_checkout_mode() != CheckoutMode::IsolatedWorktree
                    || task.spec.execution.workspace_path.is_none()
                {
                    return Err(Error::Other("仅支持已绑定仓库的隔离工作区".into()));
                }
                let previous = task.plan.as_ref().or_else(|| {
                    state.workflow.iter().rev().find_map(|e| match e {
                        Change::PlanRequest { previous, .. } => previous.as_deref(),
                        _ => None,
                    })
                });
                let version = previous.map_or(1, |p| p.version + 1);
                (
                    revision,
                    Change::PlanRequest {
                        instruction,
                        dynamic,
                        allowed_paths,
                        criteria,
                        previous_paths: task.spec.execution.allowed_paths.clone(),
                        version,
                        previous: previous.cloned().map(Box::new),
                        custom_nodes: None,
                        summary: None,
                    },
                )
            }
        };
        state
            .check_revision(Some(revision))
            .map_err(|_| conflict())?;
        if let Some(parent) = live.as_ref() {
            let idle_plan_wait = task.status == TaskStatus::AwaitingApproval
                && parent.nodes.lock().unwrap().is_empty()
                && matches!(change_request, Change::PlanRequest { .. });
            if !idle_plan_wait {
                return Err(Error::Conflict(
                    "请先暂停当前运行，等待会话停止后再调整计划或重试节点".into(),
                ));
            }
            parent
                .pause_requested
                .store(true, std::sync::atomic::Ordering::SeqCst);
            parent.wake.notify_waiters();
            for _ in 0..40 {
                if !self.active.lock().await.contains_key(task_id) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        }
        let next = exec_cmd(
            &ctx,
            task_id,
            None,
            TaskCommand::Reschedule {
                expected_revision: revision,
                change: change_request,
            },
        )
        .await?;
        self.spawn_task_execution(task_id.to_owned()).await;
        Ok(json!(next))
    }
}
