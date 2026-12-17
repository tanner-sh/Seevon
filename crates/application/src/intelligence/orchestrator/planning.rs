use super::*;

const DYNAMIC: &str = r#"请仅输出 JSON 对象，示例
{"summary":"方案与验收依据","nodes":[{"id":"api","role":"developer","title":"导出逻辑","objective":"完成 CSV 导出","dependsOn":[],"writePaths":["src/export"],"outputs":["接口和测试"]}]}
仅列出本次需要实现或补测的节点，角色仅 developer 或 qa，1 至 8 个。节点 id 用小写英文字母、数字和短横线，依赖只填此列表内的 id。写入范围必须是相对文件或目录，重叠时串行。平台负责审批、集成、审查、独立验收及交付。"#;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Draft {
    summary: String,
    nodes: Vec<PlanNode>,
}

fn invalid(reason: &str) -> Error {
    Error::Other(format!(
        "计划不可执行 · {reason}。请修订后重试或改用固定模板"
    ))
}

pub(super) fn safe_path(p: &str) -> bool {
    !p.is_empty()
        && p.len() <= 512
        && p.trim() == p
        && !p.contains(['\\', '*', '?', ':', '[', ']'])
        && !p.chars().any(char::is_control)
        && !p.split('/').any(|s| {
            matches!(
                s.to_ascii_lowercase().as_str(),
                "" | "." | ".." | ".seevon" | ".git"
            )
        })
}
pub(super) fn covered(path: &str, scopes: &[String]) -> bool {
    scopes.is_empty()
        || scopes.iter().any(|s| {
            let prefix = s.trim_end_matches("/**").trim_end_matches('/');
            path == prefix
                || path
                    .strip_prefix(prefix)
                    .is_some_and(|rest| rest.starts_with('/'))
        })
}

pub(super) fn validate_and_apply_nodes(
    plan: &mut Plan,
    summary: String,
    mut nodes: Vec<PlanNode>,
    spec: &TaskSpec,
) -> Result<()> {
    if !(1..=8).contains(&nodes.len()) || summary.trim().is_empty() {
        return Err(invalid("请提供方案及 1 至 8 个节点"));
    }
    let ids: HashSet<_> = nodes.iter().map(|n| n.id.clone()).collect();
    for node in &mut nodes {
        if node.id.is_empty()
            || node.id.len() > 40
            || !node
                .id
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
            || node.id.starts_with('-')
            || plan.nodes.iter().any(|n| n.id == node.id)
            || !matches!(node.role, RoleKind::Developer | RoleKind::Qa)
            || node.objective.trim().is_empty()
            || node.title.trim().is_empty()
            || node.depends_on.iter().any(|d| !ids.contains(d))
            || node.depends_on.iter().collect::<HashSet<_>>().len() != node.depends_on.len()
        {
            return Err(invalid("节点标识、角色、职责或依赖无效"));
        }
        if node.write_paths.is_empty()
            || node.write_paths.len() > 32
            || !node.allowed_paths.is_empty()
            || !node
                .write_paths
                .iter()
                .all(|p| safe_path(p) && covered(p, &spec.execution.allowed_paths))
        {
            return Err(invalid("节点缺少写入范围、路径不安全或已越界"));
        }
        if node.max_attempts == 0
            || node.max_attempts > spec.execution.max_repair_attempts.saturating_add(1)
            || node.timeout_seconds == 0
            || node.timeout_seconds > spec.execution.max_duration_seconds
        {
            return Err(invalid("节点超出时间或重试预算"));
        }
        if node.depends_on.is_empty() {
            node.depends_on.push("plan".into())
        }
    }
    let idx = plan
        .nodes
        .iter()
        .position(|n| n.role == RoleKind::Integrator)
        .ok_or_else(|| invalid("缺少集成节点"))?;
    plan.nodes[idx].depends_on = nodes.iter().map(|n| n.id.clone()).collect();
    plan.nodes.splice(idx..idx, nodes);
    plan.summary = summary;
    let mut folded = plan.nodes.clone();
    for n in &mut folded {
        for p in &mut n.write_paths {
            *p = p.to_lowercase()
        }
    }
    seevon_domain::validate_dag(&folded, 16, 12).map_err(|e| invalid(&e.to_string()))?;
    Ok(())
}

fn expand(plan: &mut Plan, text: &str, spec: &TaskSpec) -> Result<()> {
    let raw = text.trim();
    let raw = raw
        .strip_prefix("```json")
        .and_then(|v| v.strip_suffix("```"))
        .unwrap_or(raw);
    if raw.len() > 65536 {
        return Err(invalid("提案过长"));
    }
    let draft: Draft = serde_json::from_str(raw).map_err(|_| invalid("规划器未返回有效 JSON"))?;
    validate_and_apply_nodes(plan, draft.summary, draft.nodes, spec)
}

impl IntelligenceRuntime {
    pub(super) async fn plan_before_build(
        self: &Arc<Self>,
        ctx: &Arc<AppContext>,
        task: &mut Task,
        run: &mut WorkflowRun,
        ws: &PreparedWorkspace,
        bundle: &str,
        ctl: &Arc<ActiveTaskControl>,
    ) -> Result<bool> {
        let dynamic = task.spec.workflow_id == "dynamic-v1";
        if dynamic && (ws.checkout_mode != CheckoutMode::IsolatedWorktree || ws.repo_path.is_none())
        {
            return Err(invalid("动态分工要求单仓库隔离工作区"));
        }
        loop {
            if check_early_stop(ctx, &task.id, ctl).await? {
                return Ok(false);
            }
            if task.plan.as_ref().is_some_and(|p| p.frozen) {
                return Ok(true);
            }
            if task.status == TaskStatus::AwaitingApproval {
                wait_until_unblocked(ctx, &task.id, ctl).await?;
                *task = reload_task(ctx, &task.id).await?;
                continue;
            }
            if !matches!(task.status, TaskStatus::Planning | TaskStatus::Running) {
                return Ok(false);
            }
            let agg = load_aggregate(ctx, &task.id).await?;
            let latest_req = agg.workflow.iter().rev().find_map(|c| match c {
                Change::PlanRequest {
                    instruction,
                    version,
                    custom_nodes,
                    summary,
                    ..
                } => Some((
                    *version,
                    instruction.clone(),
                    custom_nodes.clone(),
                    summary.clone(),
                )),
                _ => None,
            });
            let (version, request, custom_nodes, custom_summary) =
                latest_req.unwrap_or((1, String::new(), None, None));
            let mut plan = build_plan_for_spec(&task.spec)?;
            plan.version = task.plan.as_ref().map_or(version, |p| p.version + 1);
            let direct_nodes = custom_nodes.or_else(|| {
                (task.plan.is_none() && !task.spec.custom_nodes.is_empty())
                    .then(|| task.spec.custom_nodes.clone())
            });
            if let Some(nodes) = direct_nodes {
                let mut wrapper_spec = task.spec.clone();
                wrapper_spec.workflow_id = "dynamic-v1".into();
                let mut custom_plan = build_plan_for_spec(&wrapper_spec)?;
                custom_plan.version = plan.version;
                let summary = custom_summary
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| format!("可视化编辑计划：{}", task.spec.objective));
                validate_and_apply_nodes(&mut custom_plan, summary, nodes, &task.spec)?;
                let approval_id = (dynamic || task.spec.requires_plan_approval())
                    .then(|| uuid::Uuid::new_v4().to_string());
                *task = exec_cmd(
                    ctx,
                    &task.id,
                    Some(&run.id),
                    TaskCommand::CreatePlan {
                        expected_revision: None,
                        plan: custom_plan,
                        approval_id,
                    },
                )
                .await?;
                continue;
            }
            let mut prior = format!(
                "验收标准 {:?}，允许路径 {:?}，时间上限 {} 秒，最多修复 {} 次。用户补充 {}",
                task.spec.acceptance_criteria,
                task.spec.execution.allowed_paths,
                task.spec.execution.max_duration_seconds,
                task.spec.execution.max_repair_attempts,
                request
            );
            if let Some(p) = task.plan.as_ref() {
                let note = agg
                    .approvals
                    .iter()
                    .find(|a| a.subject_type == "plan" && a.status == ApprovalStatus::Rejected)
                    .and_then(|a| a.decision_note.as_deref())
                    .unwrap_or("");
                prior.push_str(&format!("\n上一版 {}。退回说明 {}", p.summary, note));
            }
            if let Some(Change::PlanRequest {
                previous: Some(p), ..
            }) = agg
                .workflow
                .iter()
                .rev()
                .find(|e| matches!(e, Change::PlanRequest { .. }))
            {
                prior.push_str(&format!(
                    "\n原计划 {}。未变化的节点保留 id 和范围。",
                    serde_json::to_string(p)?
                ));
            }
            for node in plan
                .nodes
                .clone()
                .iter_mut()
                .filter(|n| matches!(n.role, RoleKind::Context | RoleKind::Planner))
            {
                if node.role == RoleKind::Planner {
                    node.objective.push_str(if dynamic {
                        DYNAMIC
                    } else {
                        "请输出实际技术方案、预计修改范围与验收步骤。仅规划，不得修改文件。"
                    });
                }
                let summary = self
                    .execute_single_dag_node(ctx, task, run, node, ws, bundle, &prior, ctl)
                    .await?;
                if node.role == RoleKind::Context {
                    prior.push_str(&summary);
                } else if dynamic {
                    expand(&mut plan, &summary, &task.spec)?;
                } else {
                    if summary.trim().is_empty() {
                        return Err(invalid("规划结果为空"));
                    }
                    plan.summary = summary;
                }
            }
            if check_early_stop(ctx, &task.id, ctl).await? {
                return Ok(false);
            }
            let approval_id = (dynamic || task.spec.requires_plan_approval())
                .then(|| uuid::Uuid::new_v4().to_string());
            *task = exec_cmd(
                ctx,
                &task.id,
                Some(&run.id),
                TaskCommand::CreatePlan {
                    expected_revision: None,
                    plan,
                    approval_id,
                },
            )
            .await?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dynamic_graph_is_bounded_and_owned_by_the_host() {
        let mut spec = TaskSpec {
            track: ExecutionTrack::GovernedWorkflow,
            workflow_id: "dynamic-v1".into(),
            ..Default::default()
        };
        spec.execution.allowed_paths = vec!["src".into()];
        let node = |id: &str, path: &str, deps: Vec<&str>| serde_json::json!({"id":id,"title":id,"role":"developer","objective":"test","writePaths":[path],"dependsOn":deps});
        let expand_nodes = |nodes: Vec<serde_json::Value>| {
            let mut plan = build_plan_for_spec(&spec).unwrap();
            expand(
                &mut plan,
                &serde_json::json!({"summary":"v1","nodes":nodes}).to_string(),
                &spec,
            )
        };
        let a = node("api", "src/api", vec![]);
        assert!(expand_nodes(vec![a.clone()]).is_ok());
        assert!(expand_nodes(vec![a.clone(), node("ui", "src/ui", vec![])]).is_ok());
        assert!(expand_nodes(vec![a.clone(), node("ui", "src/api/a", vec!["api"])]).is_ok());
        for b in [
            node("ui", "src/API", vec![]),
            node("ui", "src/../ui", vec![]),
            node("ui", "lib", vec![]),
            node("review", "src/ui", vec![]),
            node("ui", "src/ui", vec!["ui"]),
        ] {
            assert!(expand_nodes(vec![a.clone(), b]).is_err());
        }
        let mut excessive = a;
        excessive["maxAttempts"] = serde_json::json!(50);
        assert!(expand_nodes(vec![excessive]).is_err());
    }
}
