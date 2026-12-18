//! Readiness-driven dispatch. Only the host can integrate, verify and publish.
use super::*;
use seevon_execution::sha256_hex;

#[derive(Clone)]
struct Product {
    commit: String,
    attempt: String,
    summary: String,
    worktree_path: Option<String>,
    files: Vec<String>,
}
async fn integrate(
    manager: &WorktreeManager,
    ws: &PreparedWorkspace,
    commits: &[String],
) -> Result<()> {
    if !commits.is_empty()
        && let IntegrationOutcome::Conflict {
            conflicted_branch,
            conflicting_files,
        } = manager.integrate_node_branches(ws, commits).await?
    {
        return Err(Error::Conflict(format!(
            "合并 {conflicted_branch} 冲突 {conflicting_files:?}。已保留所有节点分支，请在节点工作区解决后重试"
        )));
    }
    Ok(())
}

fn inputs(node: &PlanNode, events: &[Change]) -> (String, String, bool) {
    let mut message = String::new();
    let mut key = String::new();
    let mut fresh = true;
    for e in events {
        match e {
            Change::PlanRequest { .. } => fresh = true,
            Change::Attempt { record } if record.node_id == node.id => fresh = true,
            Change::Feedback {
                id,
                node_id,
                message: m,
                annotations,
                ..
            } if node_id == &node.id => {
                fresh = true;
                key.push_str(id);
                if !events
                    .iter()
                    .any(|c| matches!(c,Change::Resolved{id:done,..} if done==id))
                {
                    message.push_str(&format_prompt_with_annotations(m, annotations));
                }
            }
            Change::Retry {
                node_id,
                id,
                fresh: f,
            } if node_id == &node.id => {
                key.push_str(id);
                fresh = *f;
            }
            Change::Message {
                node_id,
                from,
                message: m,
            } if node_id == &node.id && from == "user" => {
                message.push_str(&format!("\n来自 {from} 的参考信息 {m}"));
            }
            _ => {}
        }
    }
    (key, message, fresh)
}

impl IntelligenceRuntime {
    pub(super) async fn schedule(
        self: &Arc<Self>,
        ctx: &Arc<AppContext>,
        task: &Task,
        run: &WorkflowRun,
        main: &PreparedWorkspace,
        bundle: &str,
        ctl: &Arc<ActiveTaskControl>,
    ) -> Result<bool> {
        let plan = task
            .plan
            .as_ref()
            .ok_or_else(|| Error::Other("计划缺失".into()))?;
        let manager = WorktreeManager::new(ctx.paths.clone());
        let isolated =
            main.checkout_mode == CheckoutMode::IsolatedWorktree && main.repo_path.is_some();
        let limit = if isolated {
            task.spec.execution.max_parallel_nodes.clamp(1, 2)
        } else {
            1
        } as usize;
        let mut pending: Vec<_> = plan
            .nodes
            .iter()
            .filter(|n| matches!(n.role, RoleKind::Developer | RoleKind::Qa))
            .cloned()
            .collect();
        let writer_ids: HashSet<_> = pending.iter().map(|n| n.id.clone()).collect();
        let mut products = HashMap::<String, Product>::new();
        let mut workers = tokio::task::JoinSet::new();
        let mut failure = None;
        let base = if isolated {
            manager
                .commit_node_worktree(main, "baseline", "保留任务现有改动")
                .await?
                .ok_or_else(|| Error::Other("缺少可用的集成基线".into()))?
        } else {
            String::new()
        };
        let cp = CheckpointStore::new(ctx.paths.clone());
        let input_tree = cp.snapshot_workspace_tree_hash(main).await?.0;
        while !pending.is_empty() || !workers.is_empty() {
            if check_early_stop(ctx, &task.id, ctl).await? {
                return Ok(false);
            }
            while failure.is_none() && workers.len() < limit {
                let Some(pos) = pending.iter().position(|n| {
                    !ctl.held.lock().unwrap().contains(&n.id)
                        && !ctl.hibernated.lock().unwrap().contains(&n.id)
                        && n.depends_on
                            .iter()
                            .all(|id| !writer_ids.contains(id) || products.contains_key(id))
                }) else {
                    break;
                };
                let node = pending.remove(pos);
                let runtime = self.clone();
                let c = ctx.clone();
                let t = task.clone();
                let mut r = run.clone();
                let w = main.clone();
                let control = ctl.clone();
                let root = base.clone();
                let mut notes = plan.summary.clone();
                let mut deps = vec![];
                for dep in &node.depends_on {
                    if let Some(out) = products.get(dep) {
                        notes.push_str(&format!("\n[{dep} @ {}] {}", out.commit, out.summary));
                        deps.push(out.commit.clone());
                    }
                }
                let upstream = node
                    .depends_on
                    .iter()
                    .filter_map(|id| {
                        products
                            .get(id)
                            .filter(|p| !p.summary.trim().is_empty())
                            .map(|p| {
                                (
                                    id.clone(),
                                    format!(
                                        "[{} @ {}] {}",
                                        id,
                                        p.commit,
                                        truncate_one_line(&p.summary, 3000)
                                    ),
                                )
                            })
                    })
                    .collect();
                ctl.upstream
                    .lock()
                    .unwrap()
                    .insert(node.id.clone(), upstream);
                let context = bundle.to_owned();
                workers.spawn(async move {
                    let product = runtime
                        .run_writer(
                            &c, &t, &mut r, &w, &node, &root, deps, &context, notes, &control,
                        )
                        .await;
                    (node, product)
                });
            }
            if workers.is_empty() {
                if failure.is_some() {
                    break;
                }
                if !ctl.hibernated.lock().unwrap().is_empty() {
                    break;
                }
                if ctl.held.lock().unwrap().is_empty() {
                    return Err(Error::Other("没有可调度节点，请核对依赖".into()));
                }
                tokio::select! {_=ctl.wake.notified()=>{},_=tokio::time::sleep(Duration::from_millis(500))=>{}}
                continue;
            }
            let Some(joined) =
                (tokio::select! {v=workers.join_next()=>v,_=ctl.wake.notified()=>continue})
            else {
                break;
            };
            let (node, res) = joined.map_err(|e| Error::Other(e.to_string()))?;
            match res {
                Ok(product) => {
                    products.insert(node.id, product);
                }
                Err(_) if ctl.hibernated.lock().unwrap().contains(&node.id) => {}
                Err(_) if ctl.held.lock().unwrap().contains(&node.id) => pending.push(node),
                Err(e) => {
                    failure.get_or_insert(e);
                }
            }
        }
        if let Some(e) = failure {
            return Err(e);
        }
        if !ctl.hibernated.lock().unwrap().is_empty() {
            let cur = reload_task(ctx, &task.id).await?;
            if cur.status != TaskStatus::Paused && cur.status.can_transition_to(TaskStatus::Paused)
            {
                let _ = exec_cmd(
                    ctx,
                    &task.id,
                    Some(&run.id),
                    TaskCommand::TransitionStatus {
                        expected_revision: None,
                        next_status: TaskStatus::Paused,
                        reason: Some("节点已休眠释放进程，保留工作区与检查点，唤醒后可继续".into()),
                    },
                )
                .await?;
            }
            return Ok(false);
        }
        if check_early_stop(ctx, &task.id, ctl).await? {
            return Ok(false);
        }
        verify_run_lease(ctx, run).await?;
        let compare = task.spec.workflow_id == "compare-candidates-v1";
        let ordered: Vec<_> = if compare {
            let state = load_aggregate(ctx, &task.id).await?;
            let chosen = state
                .selected_candidate()
                .and_then(|(node_id, attempt_id, commit)| {
                    products
                        .get(node_id)
                        .filter(|p| p.attempt == attempt_id && p.commit == commit)
                });
            if let Some(winner) = chosen {
                vec![winner]
            } else {
                let approved_cmds = ctx.config().intelligence.approved_validation_commands;
                let validator = IndependentValidator::new(ctx.paths.clone());
                for node in plan
                    .nodes
                    .iter()
                    .filter(|n| matches!(n.role, RoleKind::Developer | RoleKind::Qa))
                {
                    let Some(prod) = products.get(&node.id) else {
                        continue;
                    };
                    let cand_ws = prod
                        .worktree_path
                        .as_deref()
                        .map(PathBuf::from)
                        .filter(|p| p.exists())
                        .map(|root_path| PreparedWorkspace {
                            root_path,
                            branch_name: None,
                            base_commit: Some(base.clone()),
                            pending_recipe_approval: None,
                            ..main.clone()
                        })
                        .unwrap_or_else(|| main.clone());
                    let val = validator
                        .validate(&task.id, &task.spec, &cand_ws, &approved_cmds)
                        .await?;
                    let patch = if !base.is_empty() && !prod.commit.is_empty() {
                        manager
                            .child_patch(main, &base, &prod.commit)
                            .await
                            .unwrap_or_default()
                    } else {
                        String::new()
                    };
                    let diff_summary = truncate_one_line(
                        if patch.trim().is_empty() {
                            &prod.summary
                        } else {
                            &patch
                        },
                        500,
                    );
                    let val_summary = val
                        .checks
                        .iter()
                        .map(|c| {
                            format!("{}:{}", c.check_id, if c.passed { "通过" } else { "失败" })
                        })
                        .collect::<Vec<_>>()
                        .join(" · ");
                    change(
                        ctx,
                        &task.id,
                        &run.id,
                        Change::CandidateEvaluated {
                            node_id: node.id.clone(),
                            attempt_id: prod.attempt.clone(),
                            commit: prod.commit.clone(),
                            tree_hash: val.candidate_hash.clone(),
                            files: prod.files.clone(),
                            validation_passed: val.is_passed(),
                            validation_summary: val_summary,
                            diff_summary,
                        },
                    )
                    .await?;
                }
                let cur = reload_task(ctx, &task.id).await?;
                if cur.status != TaskStatus::AwaitingApproval
                    && cur.status.can_transition_to(TaskStatus::AwaitingApproval)
                {
                    let _ = exec_cmd(
                        ctx,
                        &task.id,
                        Some(&run.id),
                        TaskCommand::TransitionStatus {
                            expected_revision: None,
                            next_status: TaskStatus::AwaitingApproval,
                            reason: Some("已完成多方案独立评估，请对比差异并手选其一".into()),
                        },
                    )
                    .await?;
                }
                return Ok(false);
            }
        } else {
            plan.nodes
                .iter()
                .filter_map(|n| products.get(&n.id))
                .collect()
        };
        if isolated {
            if manager.head(main).await? != base
                || cp.snapshot_workspace_tree_hash(main).await?.0 != input_tree
            {
                return Err(Error::Conflict(
                    "集成区在执行期间发生变化，已保留子分支".into(),
                ));
            }
            let commits: Vec<_> = ordered.iter().map(|out| out.commit.clone()).collect();
            integrate(&manager, main, &commits).await?;
        }
        let seq = next_turn_seq(ctx, &task.id).await?;
        let captured = cp
            .capture_turn_checkpoint(main, &task.id, seq, "开发节点已集成")
            .await?
            .checkpoint;
        let candidate = captured.tree_hash.clone();
        verify_run_lease(ctx, run).await?;
        exec_cmd(
            ctx,
            &task.id,
            Some(&run.id),
            TaskCommand::CaptureCheckpoint {
                checkpoint: captured,
            },
        )
        .await?;
        exec_cmd(
            ctx,
            &task.id,
            Some(&run.id),
            TaskCommand::CompleteTurn {
                turn_id: format!("integrate-{}", run.id),
                turn_seq: seq,
                summary: "集成候选已冻结".into(),
                candidate_hash: Some(candidate.clone()),
            },
        )
        .await?;
        change(
            ctx,
            &task.id,
            &run.id,
            Change::Integrated {
                candidate: candidate.clone(),
                attempts: ordered.iter().map(|o| o.attempt.clone()).collect(),
            },
        )
        .await?;
        for review in plan.nodes.iter().filter(|n| n.role == RoleKind::Reviewer) {
            let report = ordered
                .iter()
                .map(|p| p.summary.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            self.execute_single_dag_node(
                ctx,
                task,
                &mut run.clone(),
                review,
                main,
                bundle,
                &format!("候选 {candidate}\n{report}"),
                ctl,
            )
            .await?;
            if cp.snapshot_workspace_tree_hash(main).await?.0 != candidate {
                return Err(Error::Conflict("审查期间候选发生变化".into()));
            }
        }
        Ok(true)
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_writer(
        &self,
        ctx: &Arc<AppContext>,
        task: &Task,
        run: &mut WorkflowRun,
        main: &PreparedWorkspace,
        node: &PlanNode,
        base: &str,
        deps: Vec<String>,
        bundle: &str,
        mut notes: String,
        ctl: &Arc<ActiveTaskControl>,
    ) -> Result<Product> {
        let mgr = WorktreeManager::new(ctx.paths.clone());
        let state = load_aggregate(ctx, &task.id).await?;
        let (key, message, fresh) = inputs(node, &state.workflow);
        let profile = resolve_profile_for_role(ctx, &task.spec, node.role.as_str()).await?;
        let fingerprint = sha256_hex(&serde_json::to_vec(&(
            node,
            &deps,
            &key,
            &profile.id,
            profile.updated_at,
            &task.spec.acceptance_criteria,
            &task.spec.execution.allowed_paths,
            &main.base_commit,
            state
                .context_snapshot
                .as_ref()
                .map(|snapshot| &snapshot.content_hash),
            &task.spec.permission_mode,
        ))?);
        let mut attempts = state.workflow.iter().filter_map(|e| match e {
            Change::Attempt { record: a } if a.node_id == node.id => Some(a.as_ref()),
            _ => None,
        });
        let previous = attempts.next_back();
        if !base.is_empty()
            && let Some(a) = previous
            && a.status == "succeeded"
            && let Some((commit, files)) = state.workflow.iter().rev().find_map(|e| match e {
                Change::Output {
                    attempt_id,
                    commit,
                    files,
                    fingerprint: f,
                    ..
                } if attempt_id == &a.id && f == &fingerprint => {
                    Some((commit.clone(), files.clone()))
                }
                _ => None,
            })
            && mgr.has_commit(main, &commit).await
        {
            change(
                ctx,
                &task.id,
                &run.id,
                Change::Notice {
                    node_id: node.id.clone(),
                    message: "复用已完成的节点产物".into(),
                },
            )
            .await?;
            return Ok(Product {
                commit,
                attempt: a.id.clone(),
                summary: a.summary.clone(),
                worktree_path: a.worktree_path.clone(),
                files,
            });
        }
        if let Some(prev) = previous {
            notes.push_str(&format!(
                "\n上一轮摘要（只作参考） {}",
                truncate_one_line(&prev.summary, 1500)
            ));
        }
        notes.push_str(&message);
        let mut retained_start = None;
        let ws = if let Some(repo) = main.repo_path.as_ref().filter(|_| !base.is_empty()) {
            let approved = load_approved_hook_hashes(ctx, repo).await?;
            let name = if !fresh && let Some(prev) = previous {
                if !matches!(prev.status.as_str(), "succeeded" | "failed" | "hibernated")
                    || prev.finished_at.is_none()
                {
                    return Err(Error::Conflict("原进程状态待核实，请从集成基线新建".into()));
                }
                retained_start = Some(
                    state
                        .workflow
                        .iter()
                        .rev()
                        .find_map(|e| match e {
                            Change::Source {
                                node_id,
                                run_id,
                                base,
                                dependencies,
                            } if node_id == &node.id
                                && run_id == &prev.run_id
                                && dependencies == &deps =>
                            {
                                Some(base.clone())
                            }
                            _ => None,
                        })
                        .ok_or_else(|| {
                            Error::Conflict("原工作区依赖已变化或无法核验，请新建".into())
                        })?,
                );
                let path = Path::new(prev.worktree_path.as_deref().unwrap_or(""));
                if !path.join(".git").is_file()
                    || !path
                        .starts_with(ctx.paths.worktrees_dir().join(format!("{}-nodes", task.id)))
                {
                    return Err(Error::Other("原工作区不可用，请从检查点新建".into()));
                }
                path.file_name()
                    .and_then(|n| n.to_str())
                    .ok_or_else(|| Error::Other("工作区标识无效".into()))?
                    .to_owned()
            } else {
                format!("{}-{}", node.id, uuid::Uuid::new_v4().simple())
            };
            let mut ws = mgr
                .prepare_node_worktree(&task.id, &name, repo, base, &approved)
                .await?;
            ws.working_subdir = main.working_subdir.clone();
            if ws.pending_recipe_approval.is_some() {
                return Err(Error::PolicyDenied("工作区配方变更，需重新审批".into()));
            }
            if fresh {
                integrate(&mgr, &ws, &deps).await?;
            }
            ws
        } else {
            main.clone()
        };
        let start = if base.is_empty() {
            String::new()
        } else if let Some(initial) = retained_start {
            mgr.check_ancestry(&ws, &initial).await?;
            initial
        } else {
            mgr.head(&ws).await?
        };
        change(
            ctx,
            &task.id,
            &run.id,
            Change::Source {
                node_id: node.id.clone(),
                run_id: run.id.clone(),
                base: start.clone(),
                dependencies: deps,
            },
        )
        .await?;
        let summary = self
            .execute_single_dag_node(ctx, task, run, node, &ws, bundle, &notes, ctl)
            .await?;
        verify_run_lease(ctx, run).await?;
        let (commit, files) = if base.is_empty() {
            (String::new(), vec![])
        } else {
            let commit = mgr
                .commit_node_worktree(&ws, &node.id, &node.title)
                .await?
                .ok_or_else(|| Error::Other("节点提交缺失".into()))?;
            mgr.check_ancestry(&ws, &start).await?;
            let files = mgr.changed_files(&ws, &start).await?;
            if let Some(bad) = files.iter().find(|p| {
                let Some(p) = ws.relative_to_scope(p) else {
                    return true;
                };
                !planning::covered(p, &node.write_paths)
                    || !planning::covered(p, &task.spec.execution.allowed_paths)
            }) {
                return Err(Error::PolicyDenied(format!(
                    "节点 {} 改动越界，已阻止集成 {bad}",
                    node.title
                )));
            }
            (commit, files)
        };
        let state = load_aggregate(ctx, &task.id).await?;
        let attempt = state
            .workflow
            .iter()
            .rev()
            .find_map(|e| match e {
                Change::Attempt { record: a }
                    if a.node_id == node.id && a.run_id == run.id && a.status == "succeeded" =>
                {
                    Some(a.id.clone())
                }
                _ => None,
            })
            .ok_or_else(|| Error::Conflict("节点尝试已过期".into()))?;
        change(
            ctx,
            &task.id,
            &run.id,
            Change::Output {
                base: start,
                node_id: node.id.clone(),
                attempt_id: attempt.clone(),
                version: task.plan.as_ref().map_or(1, |p| p.version),
                commit: commit.clone(),
                files: files.clone(),
                fingerprint,
            },
        )
        .await?;
        Ok(Product {
            attempt,
            commit,
            summary,
            worktree_path: Some(ws.root_path.to_string_lossy().to_string()),
            files,
        })
    }
}
