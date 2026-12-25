//! D-10 幂等交付引擎（`DeliverableEngine`，PRD §12 / VAL-01 / DEL-01）：
//! - 硬门禁：仅当 `TaskAggregate::is_candidate_verified()` 为真且工作区实时树哈希仍严格等于已验证 `candidate_hash` 时放行交付；
//! - 全链路幂等键：`<task_id>:<kind>:<candidate_hash>`，重复调用直接复用已有回执，绝不重复创建 GitLab MR 或重复发表 Jira 评论；
//! - 权限红线：仅支持向非受保护特性分支推送并创建/复用 MR，严禁调用 `mr_merge`（L3 特权合并永不自动触发）。

use std::path::{Path, PathBuf};
use std::time::Duration;

use seevon_core::{Error, Result, Service};
use seevon_domain::{
    Artifact, ArtifactKind, CheckoutMode, DeliverableKind, LinkRelation, ObjectKind, ObjectLink,
    Task, TaskCommand, TaskSourceKind, TaskStatus, ValidationResult,
};
use seevon_execution::{CheckpointStore, PreparedWorkspace, sha256_hex};
use seevon_gitlab::NewMergeRequest;
use seevon_workspace::DocInput;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::context::{
    ATTENTION_EVENT, AppContext, JIRA_ISSUE_CHANGED_EVENT, WORKSPACE_SYNCED_EVENT,
};
use crate::policy::{CallerInfo, RiskLevel, enforce_and_audit};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LandDeliverablesInput {
    #[serde(default)]
    pub deliverables: Option<Vec<DeliverableKind>>,
    #[serde(default)]
    pub apply_patch_to_repo: bool,
    #[serde(default)]
    pub target_repo_path: Option<String>,
    #[serde(default)]
    pub gitlab_project: Option<String>,
    #[serde(default)]
    pub target_branch: Option<String>,
    #[serde(default)]
    pub mr_title: Option<String>,
    #[serde(default)]
    pub mr_description: Option<String>,
    #[serde(default)]
    pub doc_id: Option<String>,
    #[serde(default)]
    pub doc_title: Option<String>,
    #[serde(default)]
    pub publish_wiki_parent_id: Option<String>,
    #[serde(default = "default_true")]
    pub sync_jira_comment: bool,
    #[serde(default = "default_true")]
    pub complete_task: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LandDeliverablesOutput {
    pub task: Task,
    pub artifacts: Vec<Artifact>,
    pub applied_patch_target: Option<String>,
    pub jira_comment_synced: Option<String>,
    pub source_todo_completed: Option<String>,
}

async fn apply_once(
    ctx: &AppContext,
    store: &CheckpointStore,
    task_id: &str,
    hash: &str,
    target: &Path,
    patch: &[u8],
) -> Result<()> {
    let location = std::fs::canonicalize(target)?;
    let key = format!(
        "patch:{task_id}:{hash}:{}",
        sha256_hex(location.as_os_str().as_encoded_bytes())
    );
    let lookup = key.clone();
    let state = ctx.run_ws(move |ws| ws.get_meta(&lookup)).await?;
    if state.as_deref() == Some("done") {
        return Ok(());
    }
    // 文件系统错误和 git 预检失败都发生在持久化认领之前。
    let prepared = store.prepare_patch_bytes(&location, patch).await?;
    if state.is_some() {
        // 仅当反向预检通过且正向预检失败时补记已落地的回执，不重放未知写入。
        if prepared.already_applied().await? {
            return ctx.run_ws(move |ws| ws.set_meta(&key, "done")).await;
        }
        return Err(Error::Conflict(
            "补丁正在应用或上次操作未确认，请先核对目标仓库".into(),
        ));
    }
    let checked = prepared.check().await?;
    let action = key.clone();
    if !ctx.run_ws(move |ws| ws.claim_action(&action)).await? {
        return Err(Error::Conflict(
            "补丁已由其他执行实例认领，请刷新交付状态".into(),
        ));
    }
    checked.apply().await?;
    ctx.run_ws(move |ws| ws.set_meta(&key, "done")).await
}

#[must_use]
pub(super) struct DeliveryLock(std::fs::File);

impl Drop for DeliveryLock {
    fn drop(&mut self) {
        // 并行启动的子进程可能暂时持有同一文件描述符的副本，不能只依赖最后一次关闭。
        let _ = self.0.unlock();
    }
}

pub(super) fn lock_delivery(ctx: &AppContext, task_id: &str) -> Result<DeliveryLock> {
    // 串行化同一任务的跨进程交付，包含远程 MR 检查与最终回执落库。
    let lock_dir = ctx.paths.artifacts_dir();
    std::fs::create_dir_all(&lock_dir)?;
    let delivery_lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(lock_dir.join(format!(".{}.lock", sha256_hex(task_id.as_bytes()))))?;
    try_lock_delivery(delivery_lock)
}

fn try_lock_delivery(file: std::fs::File) -> Result<DeliveryLock> {
    match file.try_lock() {
        Ok(()) => Ok(DeliveryLock(file)),
        Err(std::fs::TryLockError::WouldBlock) => {
            Err(Error::Conflict("该任务正在交付，请等待当前操作完成".into()))
        }
        Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

// 调用者持有跨进程交付锁。只回退状态，不重放任何可能已成功的写入。
pub(super) async fn reset_interrupted_delivery(ctx: &AppContext, task_id: &str) -> Result<Task> {
    let tid = task_id.to_string();
    let (task, envs) = ctx
        .run_ws(move |ws| {
            let current = ws
                .get_task(&tid)?
                .ok_or_else(|| Error::Other("自主任务不存在".into()))?;
            if current.status != TaskStatus::Delivering {
                return Ok((current, Vec::new()));
            }
            ws.execute_task_command(
                &tid,
                None,
                TaskCommand::TransitionStatus {
                    expected_revision: Some(current.revision),
                    next_status: TaskStatus::Verifying,
                    reason: Some("交付中断，请先核对目标状态和交付回执".into()),
                },
            )
        })
        .await?;
    ctx.publish_task_events(&envs);
    Ok(task)
}

/// 校验独立验收新鲜度并幂等落地所选交付物。
pub async fn land_deliverables(
    ctx: &AppContext,
    caller: &CallerInfo,
    task_id: &str,
    ws: &PreparedWorkspace,
    input: LandDeliverablesInput,
) -> Result<LandDeliverablesOutput> {
    let _lock = lock_delivery(ctx, task_id)?;
    let result = land_locked(ctx, caller, task_id, ws, input).await;
    if result.is_err() {
        reset_interrupted_delivery(ctx, task_id).await?;
    }
    result
}

async fn land_locked(
    ctx: &AppContext,
    caller: &CallerInfo,
    task_id: &str,
    ws: &PreparedWorkspace,
    input: LandDeliverablesInput,
) -> Result<LandDeliverablesOutput> {
    let tid = task_id.to_string();
    let agg = ctx
        .run_ws(move |w| w.load_task_aggregate(&tid))
        .await?
        .ok_or_else(|| Error::Other("自主任务不存在".into()))?;
    let task = agg
        .task
        .as_ref()
        .ok_or_else(|| Error::Other("自主任务不存在".into()))?
        .clone();

    // 1. VAL-01 硬门禁：校验聚合内 ValidationResult 与当前工作区实时树哈希 100% 一致
    if !agg.is_candidate_verified() {
        return Err(Error::Conflict(
            "违反独立验收门禁（VAL-01）：当前候选改动尚未通过最新的非 Agent 独立验收".into(),
        ));
    }
    let verified_hash = agg
        .candidate_hash
        .clone()
        .ok_or_else(|| Error::Conflict("缺少候选产物哈希，请先运行独立验收".into()))?;
    let validation = agg
        .latest_validation
        .clone()
        .ok_or_else(|| Error::Conflict("缺少独立验收记录".into()))?;

    let cp_store = CheckpointStore::new(ctx.paths.clone());
    let answer = agg
        .checkpoints
        .iter()
        .rev()
        .find(|c| c.tree_hash == verified_hash && !c.summary.trim().is_empty());
    let research = task.spec.is_research();
    if research {
        let digest = answer.map(|cp| sha256_hex(cp.summary.as_bytes()));
        if !validation.checks.iter().any(|c| {
            c.check_id == "answer-present" && c.passed && Some(&c.output_excerpt) == digest.as_ref()
        }) {
            return Err(Error::Conflict("调研回答已变化，请重新验收".into()));
        }
    }
    // 回收后的只读任务仅可重放已归档回执，不能从失效工作区发起新写入。
    if research && task.status == TaskStatus::Delivered && !ws.root_path.exists() {
        if input.apply_patch_to_repo
            || input.gitlab_project.is_some()
            || input.publish_wiki_parent_id.is_some()
            || input.deliverables.as_ref().is_some_and(|k| !k.is_empty())
        {
            return Err(Error::Conflict(
                "调研工作区已回收，请从回答保存笔记或知识库".into(),
            ));
        }
        return Ok(LandDeliverablesOutput {
            task,
            artifacts: agg.artifacts,
            applied_patch_target: None,
            jira_comment_synced: None,
            source_todo_completed: None,
        });
    }
    let (live_tree_hash, skipped) = cp_store.snapshot_workspace_tree_hash(ws).await?;
    if research && !skipped.is_empty() {
        return Err(Error::Conflict(
            "存在未纳入验收的工作区内容，禁止归档".into(),
        ));
    }
    if live_tree_hash != verified_hash {
        return Err(Error::Conflict(format!(
            "工作区文件在验收后发生了未验证变更（验收哈希 {} vs 当前实时哈希 {}），请重新运行独立验收后再交付",
            &verified_hash[..12.min(verified_hash.len())],
            &live_tree_hash[..12.min(live_tree_hash.len())]
        )));
    }

    let mut requested_kinds = input
        .deliverables
        .clone()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| {
            if task.spec.deliverables.is_empty() {
                vec![DeliverableKind::Patch, DeliverableKind::TestReport]
            } else {
                task.spec.deliverables.clone()
            }
        });

    if ws.checkout_mode == CheckoutMode::ScratchWorkspace {
        if input.apply_patch_to_repo
            || input.deliverables.as_ref().is_some_and(|items| {
                items.iter().any(|kind| {
                    matches!(kind, DeliverableKind::Patch | DeliverableKind::MergeRequest)
                })
            })
        {
            return Err(Error::Other("临时沙箱不支持 Git 补丁或合并请求".into()));
        }
        requested_kinds
            .retain(|kind| !matches!(kind, DeliverableKind::Patch | DeliverableKind::MergeRequest));
        if requested_kinds.is_empty() {
            requested_kinds.push(DeliverableKind::Summary);
        }
    }

    let no_changes = if let Some(base) = ws.base_commit.as_deref() {
        run_git_cmd(
            &ws.root_path,
            &["rev-parse", &format!("{base}^{{tree}}")],
            &[],
        )
        .await?
        .trim()
            == verified_hash
    } else {
        false
    };
    if (no_changes || research)
        && (input.apply_patch_to_repo || requested_kinds.contains(&DeliverableKind::MergeRequest))
    {
        return Err(Error::Conflict(
            "只读调研或空变更不能应用补丁或创建合并请求".into(),
        ));
    }
    if no_changes || research {
        requested_kinds.retain(|k| *k != DeliverableKind::Patch);
        if answer.is_some() && !requested_kinds.contains(&DeliverableKind::Summary) {
            requested_kinds.push(DeliverableKind::Summary);
        }
        if requested_kinds.is_empty() {
            return Err(Error::Conflict("没有可交付的内容".into()));
        }
    }
    let report = answer.filter(|_| research || no_changes).map(|c| {
        format!(
            "# {}\n\n{}\n\n---\n\n版本 `{}` · 第 {} 轮 · 业务结论待核实\n",
            task.title,
            c.summary,
            ws.base_commit.as_deref().unwrap_or(&verified_hash),
            c.turn_seq
        )
    });
    let report_key = report
        .as_ref()
        .map(|s| sha256_hex(s.as_bytes()))
        .unwrap_or_else(|| verified_hash.clone());

    // 2. 预先检查外部 L2 写权限门禁（确保无权时不产生半成品状态）
    if requested_kinds.contains(&DeliverableKind::MergeRequest) {
        if input
            .target_branch
            .as_deref()
            .or(task.spec.execution.target_branch.as_deref())
            .is_none_or(|s| s.trim().is_empty())
        {
            return Err(Error::Other("请先确认 MR 目标分支".into()));
        }
        enforce_and_audit(
            ctx,
            caller,
            "task_land_deliverables:mr",
            &format!("task:{task_id}"),
            RiskLevel::ExternalWrite(Service::Gitlab),
            "推送任务分支并幂等创建 GitLab MR",
        )?;
    }
    if input
        .publish_wiki_parent_id
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
    {
        enforce_and_audit(
            ctx,
            caller,
            "task_land_deliverables:wiki",
            &format!("task:{task_id}"),
            RiskLevel::ExternalWrite(Service::Confluence),
            "发布任务产出文档至 Confluence",
        )?;
    }

    // 3. 若任务尚未处于 DELIVERING / DELIVERED，推进至 DELIVERING（若挂起有 delivery 审批单则自动由当前操作人批准）
    if task.status != TaskStatus::Delivering && task.status != TaskStatus::Delivered {
        if let Some(pending_deliv) = agg.approvals.iter().find(|a| {
            a.status == seevon_domain::ApprovalStatus::Pending && a.subject_type == "delivery"
        }) {
            let aid = pending_deliv.id.clone();
            let sv = pending_deliv.subject_version;
            let actor = caller.actor.clone();
            let tid_inner = task_id.to_string();
            let (_, envs) = ctx
                .run_ws(move |w| {
                    w.execute_task_command(
                        &tid_inner,
                        None,
                        TaskCommand::DecideApproval {
                            expected_revision: None,
                            approval_id: aid,
                            subject_version: Some(sv),
                            approved: true,
                            actor,
                            note: Some("用户触发交付落地自动确认".into()),
                        },
                    )
                })
                .await?;
            ctx.publish_task_events(&envs);
        }

        let tid_check = task_id.to_string();
        let cur_task = ctx
            .run_ws(move |w| w.get_task(&tid_check))
            .await?
            .ok_or_else(|| Error::Other("自主任务不存在".into()))?;
        if cur_task.status != TaskStatus::Delivering && cur_task.status != TaskStatus::Delivered {
            let tid_start = task_id.to_string();
            let vh = verified_hash.clone();
            let (_, envs) = ctx
                .run_ws(move |w| {
                    w.execute_task_command(
                        &tid_start,
                        None,
                        TaskCommand::StartDelivery {
                            expected_revision: None,
                            candidate_hash: vh,
                        },
                    )
                })
                .await?;
            ctx.publish_task_events(&envs);
        }
    }

    let art_dir = ctx.paths.artifacts_dir().join(task_id);
    std::fs::create_dir_all(&art_dir)?;
    let short_hash = &verified_hash[..12.min(verified_hash.len())];

    let mut landed_artifacts = Vec::new();
    let mut applied_patch_target = None;

    for kind in &requested_kinds {
        match kind {
            DeliverableKind::Patch => {
                let idem_key = format!("{task_id}:patch:{verified_hash}");
                let existing = lookup_idempotent_artifact(ctx, task_id, &idem_key).await?;
                let patch_bytes = cp_store
                    .export_verified_patch_bytes(ws, &verified_hash)
                    .await?;
                let patch_file = art_dir.join(format!("patch-{short_hash}.diff"));
                std::fs::write(&patch_file, &patch_bytes)?;

                if input.apply_patch_to_repo
                    && !patch_bytes.iter().all(|b| b.is_ascii_whitespace())
                {
                    let target_repo = input
                        .target_repo_path
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(PathBuf::from)
                        .or_else(|| ws.repo_path.clone())
                        .or_else(|| {
                            task.spec
                                .execution
                                .workspace_path
                                .as_deref()
                                .filter(|s| !s.trim().is_empty())
                                .map(PathBuf::from)
                        })
                        .ok_or_else(|| Error::Other("未指定要应用补丁的目标本地仓库目录".into()))?;
                    if target_repo != ws.root_path {
                        apply_once(
                            ctx,
                            &cp_store,
                            task_id,
                            &verified_hash,
                            &target_repo,
                            &patch_bytes,
                        )
                        .await?;
                    }
                    applied_patch_target = Some(target_repo.to_string_lossy().to_string());
                }

                if let Some(art) = existing {
                    landed_artifacts.push(art);
                } else {
                    let line_count = patch_bytes.split(|&b| b == b'\n').filter(|l| !l.is_empty()).count();
                    landed_artifacts.push(Artifact {
                        id: uuid::Uuid::new_v4().to_string(),
                        task_id: task_id.to_string(),
                        kind: ArtifactKind::Patch,
                        title: format!("验证通过代码补丁 ({short_hash})"),
                        summary: format!(
                            "共 {line_count} 行 Diff，已绑定独立验收哈希 {short_hash}"
                        ),
                        storage_ref: Some(patch_file.to_string_lossy().to_string()),
                        external_url: None,
                        candidate_hash: Some(verified_hash.clone()),
                        idempotency_key: Some(idem_key),
                        receipt_json: Some(
                            json!({
                                "patchBytes": patch_bytes.len(),
                                "appliedTarget": applied_patch_target,
                            })
                            .to_string(),
                        ),
                        verified: true,
                        created_at: chrono::Utc::now().timestamp_millis(),
                    });
                }
            }
            DeliverableKind::TestReport => {
                let evidence_key = if research {
                    sha256_hex(validation.evidence_hash.as_bytes())
                } else {
                    verified_hash.clone()
                };
                let idem_key = format!("{task_id}:test_report:{evidence_key}");
                if let Some(art) = lookup_idempotent_artifact(ctx, task_id, &idem_key).await? {
                    landed_artifacts.push(art);
                } else {
                    let report_md = render_validation_markdown(&task, &validation);
                    let report_file = art_dir.join(format!(
                        "validation-{}.md",
                        &evidence_key[..12.min(evidence_key.len())]
                    ));
                    std::fs::write(&report_file, report_md.as_bytes())?;
                    landed_artifacts.push(Artifact {
                        id: uuid::Uuid::new_v4().to_string(),
                        task_id: task_id.to_string(),
                        kind: ArtifactKind::TestReport,
                        title: format!("D-10 独立验收报告 ({short_hash})"),
                        summary: format!(
                            "{} / {} 项检查通过（证据哈希 {}）",
                            validation.checks.iter().filter(|c| c.passed).count(),
                            validation.checks.len(),
                            &validation.evidence_hash[..12.min(validation.evidence_hash.len())]
                        ),
                        storage_ref: Some(report_file.to_string_lossy().to_string()),
                        external_url: None,
                        candidate_hash: Some(verified_hash.clone()),
                        idempotency_key: Some(idem_key),
                        receipt_json: Some(serde_json::to_string(&validation)?),
                        verified: true,
                        created_at: chrono::Utc::now().timestamp_millis(),
                    });
                }
            }
            DeliverableKind::Summary => {
                let idem_key = format!("{task_id}:summary:{report_key}");
                if let Some(art) = lookup_idempotent_artifact(ctx, task_id, &idem_key).await? {
                    landed_artifacts.push(art);
                } else {
                    let summary_md = match &report {
                        Some(body) => body.clone(),
                        None => synthesize_workspace_markdown(&task, ws, &validation).await,
                    };
                    let summary_file = art_dir.join(format!(
                        "summary-{}.md",
                        &report_key[..12.min(report_key.len())]
                    ));
                    std::fs::write(&summary_file, summary_md.as_bytes())?;
                    landed_artifacts.push(Artifact {
                        id: uuid::Uuid::new_v4().to_string(),
                        task_id: task_id.to_string(),
                        kind: ArtifactKind::Summary,
                        title: if report.is_some(){format!("分析报告 · {}",task.title)}else{format!("任务执行摘要：{}", task.title)},
                        summary: truncate_summary(&summary_md, 180),
                        storage_ref: Some(summary_file.to_string_lossy().to_string()),
                        external_url: None,
                        candidate_hash: Some(verified_hash.clone()),
                        idempotency_key: Some(idem_key),
                        receipt_json: Some(json!({ "candidateHash": verified_hash,"answerTurn":report.as_ref().and_then(|_|answer.map(|c|c.turn_seq)),"contentHash":sha256_hex(summary_md.as_bytes()) }).to_string()),
                        verified: true,
                        created_at: chrono::Utc::now().timestamp_millis(),
                    });
                }
            }
            DeliverableKind::Document => {
                let idem_key = format!("{task_id}:document:{report_key}");
                if let Some(art) = lookup_idempotent_artifact(ctx, task_id, &idem_key).await? {
                    landed_artifacts.push(art);
                } else {
                    let doc_body = match &report {
                        Some(body) => body.clone(),
                        None => synthesize_workspace_markdown(&task, ws, &validation).await,
                    };
                    let doc_title = input
                        .doc_title
                        .clone()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| format!("{}（任务产出）", task.title));
                    let doc_id_opt = input.doc_id.clone().filter(|s| !s.trim().is_empty());
                    let task_id_link = task.id.clone();
                    let saved_doc = ctx
                        .run_ws(move |w| {
                            w.save_task_doc(
                                &task_id_link,
                                DocInput {
                                    id: doc_id_opt,
                                    kind: "page".into(),
                                    title: doc_title,
                                    content: doc_body,
                                    tags: vec!["smart-work".into()],
                                    ..Default::default()
                                },
                            )
                        })
                        .await?;
                    ctx.emit_empty(WORKSPACE_SYNCED_EVENT);

                    let mut external_url = None;
                    if let Some(parent_id) = input
                        .publish_wiki_parent_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        let (storage, _) = Box::pin(crate::wiki_ops::clean_or_upload_kb_storage(
                            ctx,
                            &saved_doc.content,
                            None,
                        ))
                        .await?;
                        let published = Box::pin(crate::wiki_ops::ws_publish_to_wiki(
                            ctx,
                            Some(saved_doc.id.clone()),
                            Some("create".into()),
                            parent_id.to_string(),
                            saved_doc.title.clone(),
                            storage,
                            Vec::new(),
                        ))
                        .await?;
                        external_url = Some(published.url);
                    }

                    landed_artifacts.push(Artifact {
                        id: uuid::Uuid::new_v4().to_string(),
                        task_id: task_id.to_string(),
                        kind: ArtifactKind::Document,
                        title: saved_doc.title.clone(),
                        summary: format!("已沉淀至本地知识库页面 `{}`", saved_doc.id),
                        storage_ref: Some(format!("ws://doc/{}", saved_doc.id)),
                        external_url,
                        candidate_hash: Some(verified_hash.clone()),
                        idempotency_key: Some(idem_key),
                        receipt_json: Some(json!({ "docId": saved_doc.id }).to_string()),
                        verified: true,
                        created_at: chrono::Utc::now().timestamp_millis(),
                    });
                }
            }
            DeliverableKind::MergeRequest => {
                let idem_key = format!("{task_id}:merge_request:{verified_hash}");
                if let Some(art) = lookup_idempotent_artifact(ctx, task_id, &idem_key).await? {
                    landed_artifacts.push(art);
                } else {
                    let art = create_idempotent_gitlab_mr(
                        ctx,
                        &task,
                        ws,
                        &verified_hash,
                        &idem_key,
                        &validation,
                        &input,
                    )
                    .await?;
                    landed_artifacts.push(art);
                }
            }
        }
    }

    // 4. 提交 ConfirmDelivery 领域事件并落盘全部新增交付物
    let tid_confirm = task_id.to_string();
    let vh_confirm = verified_hash.clone();
    let arts_to_save = landed_artifacts.clone();
    let complete_flag = input.complete_task;
    let (updated_task, envs) = ctx
        .run_ws(move |w| {
            w.execute_task_command(
                &tid_confirm,
                None,
                TaskCommand::ConfirmDelivery {
                    expected_revision: None,
                    candidate_hash: vh_confirm,
                    artifacts: arts_to_save,
                    complete_task: complete_flag,
                },
            )
        })
        .await?;
    ctx.publish_task_events(&envs);

    // 5. 来源待办联动自动完成（PRD §4.2）与幂等 `[Seevon:<task_id>]` Jira 评论同步（PRD §12）
    let mut source_todo_completed = None;
    let mut linked_jira_key = None;

    if updated_task.status == TaskStatus::Delivered {
        match updated_task.spec.source.kind {
            TaskSourceKind::TodoDelegation => {
                if let Some(ref todo_id) = updated_task.spec.source.ref_id {
                    let lookup = todo_id.clone();
                    if let Ok(Some(todo)) = ctx.run_ws(move |w| w.todo(&lookup)).await {
                        if todo.ref_system.as_deref() == Some("jira") {
                            linked_jira_key = todo.ref_key.clone();
                        }
                        if !todo.done
                            && ctx.config().intelligence.auto_complete_source_todo
                            && crate::workspace_ops::set_todo_done(ctx, &todo.id, true)
                                .await
                                .is_ok()
                        {
                            source_todo_completed = Some(todo.id);
                        }
                    }
                }
            }
            TaskSourceKind::Jira => {
                linked_jira_key = updated_task.spec.source.ref_id.clone();
            }
            _ => {}
        }

        let mut jira_comment_synced = None;
        if input.sync_jira_comment
            && let Some(raw_key) = linked_jira_key
            && let Some(issue_key) = seevon_jira::normalize_issue_key(&raw_key)
            && enforce_and_audit(
                ctx,
                caller,
                "task_land_deliverables:jira_comment",
                &issue_key,
                RiskLevel::ExternalWrite(Service::Jira),
                "回写自主任务交付回执评论",
            )
            .is_ok()
            && let Ok(jira) = ctx.jira()
        {
            let marker = format!("[Seevon:{}]", updated_task.id);
            let key = format!(
                "jira-comment:{}:{issue_key}:{}",
                updated_task.id,
                sha256_hex(jira.base_url().as_bytes())
            );
            let lookup = key.clone();
            let state = ctx.run_ws(move |ws| ws.get_meta(&lookup)).await?;
            let confirmed = state.as_deref() == Some("done")
                || jira
                    .issue(&issue_key)
                    .await?
                    .comments
                    .iter()
                    .any(|c| c.body.contains(&marker));
            if !confirmed {
                let claim = key.clone();
                if !ctx.run_ws(move |ws| ws.claim_action(&claim)).await? {
                    return Err(Error::Conflict(
                        "Jira 评论正在提交或回执未知，请先核对远端".into(),
                    ));
                }
                let body = format_jira_delivery_comment(
                    &marker,
                    &updated_task.title,
                    short_hash,
                    &landed_artifacts,
                );
                if let Err(error) = jira.add_comment(&issue_key, &body, None).await {
                    if matches!(
                        error,
                        Error::Http {
                            status: 400 | 403 | 401 | 422,
                            ..
                        } | Error::Unauthorized { .. }
                            | Error::Forbidden { .. }
                    ) {
                        ctx.run_ws(move |ws| ws.release_pending_action(&key))
                            .await?;
                    }
                    return Err(error);
                }
                ctx.emit(JIRA_ISSUE_CHANGED_EVENT, &issue_key);
            }
            if state.as_deref() != Some("done") {
                ctx.run_ws(move |ws| ws.set_meta(&key, "done")).await?;
            }
            jira_comment_synced = Some(issue_key);
        }

        ctx.emit_empty(ATTENTION_EVENT);
        return Ok(LandDeliverablesOutput {
            task: updated_task,
            artifacts: landed_artifacts,
            applied_patch_target,
            jira_comment_synced,
            source_todo_completed,
        });
    }

    Ok(LandDeliverablesOutput {
        task: updated_task,
        artifacts: landed_artifacts,
        applied_patch_target,
        jira_comment_synced: None,
        source_todo_completed,
    })
}

/// 将已验证补丁一键安全应用至目标本地仓库目录。
pub async fn apply_verified_task_patch(
    ctx: &AppContext,
    task_id: &str,
    ws: &PreparedWorkspace,
    target_repo_path: Option<&str>,
) -> Result<String> {
    let tid = task_id.to_string();
    let agg = ctx
        .run_ws(move |w| w.load_task_aggregate(&tid))
        .await?
        .ok_or_else(|| Error::Other("自主任务不存在".into()))?;
    if !agg.is_candidate_verified() {
        return Err(Error::Conflict(
            "违反独立验收门禁（VAL-01）：仅允许应用已通过独立验收的补丁".into(),
        ));
    }
    let verified_hash = agg
        .candidate_hash
        .ok_or_else(|| Error::Conflict("缺少已验证候选哈希".into()))?;
    let task = agg
        .task
        .ok_or_else(|| Error::Other("自主任务不存在".into()))?;

    let cp_store = CheckpointStore::new(ctx.paths.clone());
    if task.spec.is_research() {
        return Err(Error::Conflict("只读调研没有可应用的补丁".into()));
    }
    let patch_bytes = cp_store
        .export_verified_patch_bytes(ws, &verified_hash)
        .await?;
    if patch_bytes.iter().all(|b| b.is_ascii_whitespace()) {
        return Err(Error::Other("当前任务无文件差异可应用".into()));
    }
    let target = target_repo_path
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| ws.repo_path.clone())
        .or_else(|| {
            task.spec
                .execution
                .workspace_path
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(PathBuf::from)
        })
        .ok_or_else(|| Error::Other("未指定要应用补丁的目标本地仓库目录".into()))?;
    if target != ws.root_path {
        apply_once(
            ctx,
            &cp_store,
            task_id,
            &verified_hash,
            &target,
            &patch_bytes,
        )
        .await?;
    }
    Ok(target.to_string_lossy().to_string())
}

async fn lookup_idempotent_artifact(
    ctx: &AppContext,
    task_id: &str,
    idempotency_key: &str,
) -> Result<Option<Artifact>> {
    let tid = task_id.to_string();
    let ikey = idempotency_key.to_string();
    ctx.run_ws(move |w| w.find_artifact_by_idempotency_key(&tid, &ikey))
        .await
}

async fn create_idempotent_gitlab_mr(
    ctx: &AppContext,
    task: &Task,
    ws: &PreparedWorkspace,
    verified_hash: &str,
    idempotency_key: &str,
    validation: &ValidationResult,
    input: &LandDeliverablesInput,
) -> Result<Artifact> {
    if ws.checkout_mode == CheckoutMode::ScratchWorkspace {
        return Err(Error::Other(
            "无仓库沙箱任务无法创建 GitLab 合并请求".into(),
        ));
    }
    let project = input
        .gitlab_project
        .as_deref()
        .or(task.spec.execution.repository_ref.as_deref())
        .or(task.spec.project_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            Error::Other("未指定 GitLab 目标项目（project），请在交付选项或任务规格中填写".into())
        })?
        .to_string();

    let target_branch = input
        .target_branch
        .as_deref()
        .or(task.spec.execution.target_branch.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Error::Other("请先确认 MR 目标分支".into()))?
        .to_string();

    let source_branch = ws
        .branch_name
        .clone()
        .unwrap_or_else(|| format!("seevon/task-{}", &task.id[..8.min(task.id.len())]));

    // 严禁向受保护主干分支直接推送
    let lower_src = source_branch.to_ascii_lowercase();
    if matches!(
        lower_src.as_str(),
        "main" | "master" | "production" | "prod" | "release"
    ) || source_branch == target_branch
    {
        return Err(Error::PolicyDenied(format!(
            "安全门禁拒绝向受保护或同目标分支 `{source_branch}` 直接推送代码，请使用独立特性分支（如 seevon/task-*）"
        )));
    }

    // 在隔离分支提交当前已验证快照（若存在未提交改动）并推送到远端
    commit_and_push_feature_branch(
        ctx,
        &ws.root_path,
        &source_branch,
        &task.title,
        &validation.candidate_hash,
    )
    .await?;

    let gl = ctx.gitlab()?;
    let title = input
        .mr_title
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| task.title.clone());
    let description = input
        .mr_description
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| render_validation_markdown(task, validation));

    // `GitlabClient::mr_create` 内置按 `(source_branch, target_branch, state=opened)` 去重幂等
    let mr = gl
        .mr_create(
            &project,
            &NewMergeRequest {
                source_branch: source_branch.clone(),
                target_branch: target_branch.clone(),
                title: title.clone(),
                description,
                remove_source_branch: true,
                squash: false,
            },
        )
        .await?;

    let ref_key = format!("{project}!{}", mr.iid);
    let task_id_link = task.id.clone();
    let ref_key_clone = ref_key.clone();
    ctx.run_ws(move |w| {
        w.add_object_link(&ObjectLink {
            source_type: ObjectKind::Task.as_str().into(),
            source_id: task_id_link,
            target_type: ObjectKind::Gitlab.as_str().into(),
            target_id: ref_key_clone,
            relation: LinkRelation::ProducedBy.as_str().into(),
            created_at: chrono::Utc::now().timestamp_millis(),
        })
    })
    .await?;

    Ok(Artifact {
        id: uuid::Uuid::new_v4().to_string(),
        task_id: task.id.clone(),
        kind: ArtifactKind::MergeRequest,
        title: format!("!{} {}", mr.iid, mr.title),
        summary: format!("{} -> {} ({})", mr.source_branch, mr.target_branch, ref_key),
        storage_ref: Some(ref_key),
        external_url: Some(mr.web_url.clone()),
        candidate_hash: Some(verified_hash.to_string()),
        idempotency_key: Some(idempotency_key.to_string()),
        receipt_json: Some(
            json!({
                "project": project,
                "iid": mr.iid,
                "webUrl": mr.web_url,
                "sourceBranch": mr.source_branch,
                "targetBranch": mr.target_branch,
            })
            .to_string(),
        ),
        verified: true,
        created_at: chrono::Utc::now().timestamp_millis(),
    })
}

async fn commit_and_push_feature_branch(
    ctx: &AppContext,
    repo_dir: &Path,
    branch_name: &str,
    title: &str,
    expected_tree: &str,
) -> Result<()> {
    // 确保处于目标特性分支
    let _ = run_git_cmd(repo_dir, &["checkout", "-B", branch_name], &[]).await;
    let status = run_git_cmd(repo_dir, &["status", "--porcelain"], &[]).await?;
    if !status.trim().is_empty() {
        run_git_cmd(repo_dir, &["add", "-A"], &[]).await?;
        let commit_res = run_git_cmd(
            repo_dir,
            &[
                "-c",
                "user.name=Seevon Smart Work",
                "-c",
                "user.email=seevon@local",
                "commit",
                "-m",
                &format!("feat: {title}"),
            ],
            &[],
        )
        .await;
        if let Err(e) = commit_res
            && !e.to_string().contains("nothing to commit")
        {
            return Err(e);
        }
    }

    if run_git_cmd(repo_dir, &["rev-parse", "HEAD^{tree}"], &[])
        .await?
        .trim()
        != expected_tree
    {
        return Err(Error::Conflict(
            "提交内容与验收版本不同，已停止推送，请重新验收".into(),
        ));
    }

    // 检查是否存在 `origin` 远端；若存在则通过一次性 0700 GIT_ASKPASS 脚本安全注入 PAT（绝不污染 .git/config）
    let remote_url = run_git_cmd(repo_dir, &["remote", "get-url", "origin"], &[])
        .await
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let Some(remote) = remote_url else {
        return Ok(());
    };

    let mut askpass_guard: Option<PathBuf> = None;
    let mut env_pairs: Vec<(String, String)> = vec![("GIT_TERMINAL_PROMPT".into(), "0".into())];

    if (remote.starts_with("http://") || remote.starts_with("https://"))
        && let Ok(svc_ctx) = ctx.context(Service::Gitlab)
    {
        let helper_dir = ctx.paths.cache_dir.join("askpass");
        std::fs::create_dir_all(&helper_dir)?;
        let script_path = helper_dir.join(format!(
            "askpass-{}.sh",
            &sha256_hex(uuid::Uuid::new_v4().as_bytes())[..12]
        ));
        let script = "#!/bin/sh\ncase \"$1\" in\n  *Username*|*username*) echo \"oauth2\" ;;\n  *) printf '%s\\n' \"$SEEVON_EPHEMERAL_GIT_PAT\" ;;\nesac\n";
        std::fs::write(&script_path, script)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o700))?;
        }
        env_pairs.push((
            "GIT_ASKPASS".into(),
            script_path.to_string_lossy().to_string(),
        ));
        env_pairs.push(("SEEVON_EPHEMERAL_GIT_PAT".into(), svc_ctx.token));
        askpass_guard = Some(script_path);
    }

    let push_res = run_git_cmd(
        repo_dir,
        &[
            "push",
            "-u",
            "origin",
            &format!("HEAD:refs/heads/{branch_name}"),
        ],
        &env_pairs,
    )
    .await;

    if let Some(script_path) = askpass_guard {
        let _ = std::fs::remove_file(script_path);
    }
    push_res.map(|_| ())
}

async fn run_git_cmd(cwd: &Path, args: &[&str], envs: &[(String, String)]) -> Result<String> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.current_dir(cwd)
        .arg("-c")
        .arg("core.hooksPath=/dev/null")
        .args(args)
        .stdin(std::process::Stdio::null());
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let out = tokio::time::timeout(Duration::from_secs(60), cmd.output())
        .await
        .map_err(|_| Error::Other(format!("执行 git {:?} 超时", args)))??;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(Error::Other(format!("git {:?} 失败：{stderr}", args)));
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

pub fn render_validation_markdown(task: &Task, val: &ValidationResult) -> String {
    let mut md = format!(
        "# 独立验收报告：{}\n\n- **任务 ID**：`{}`\n- **候选哈希**：`{}`\n- **证据哈希**：`{}`\n- **总体结论**：{}\n\n## 检查明细\n\n",
        task.title,
        task.id,
        val.candidate_hash,
        val.evidence_hash,
        if val.is_passed() {
            "通过 (PASSED)"
        } else {
            "未通过 (FAILED)"
        }
    );
    for check in &val.checks {
        md.push_str(&format!(
            "### {} `{}` ({} ms)\n- 结论：{}\n",
            if check.passed {
                "[PASS]"
            } else if !check.required {
                "[WARN]"
            } else {
                "[FAIL]"
            },
            check.check_id,
            check.duration_ms,
            check.summary
        ));
        if let Some(ref cmd) = check.command {
            md.push_str(&format!("- 命令：`{cmd}`\n"));
        }
        if !check.output_excerpt.trim().is_empty() {
            md.push_str(&format!("```\n{}\n```\n", check.output_excerpt.trim()));
        }
        md.push('\n');
    }
    md
}

async fn synthesize_workspace_markdown(
    task: &Task,
    ws: &PreparedWorkspace,
    validation: &ValidationResult,
) -> String {
    // 若工作区（尤其是 ScratchWorkspace 调研/文档工作流）产出了 `.md` 文件，优先汇总其正文
    if let Ok(mut rd) = tokio::fs::read_dir(&ws.root_path).await {
        let mut md_files = Vec::new();
        while let Ok(Some(entry)) = rd.next_entry().await {
            let p = entry.path();
            if entry.file_type().await.is_ok_and(|ty| ty.is_file())
                && p.extension().and_then(|e| e.to_str()) == Some("md")
                && p.file_name().and_then(|n| n.to_str()) != Some("README.md")
                && let Ok(text) = tokio::fs::read_to_string(&p).await
                && !text.trim().is_empty()
            {
                md_files.push((
                    p.file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_default(),
                    text,
                ));
            }
        }
        md_files.sort_by(|a, b| a.0.cmp(&b.0));
        if !md_files.is_empty() {
            let mut combined = String::new();
            for (_, text) in md_files {
                combined.push_str(&text);
                combined.push_str("\n\n");
            }
            return combined.trim().to_string();
        }
    }
    render_validation_markdown(task, validation)
}

fn truncate_summary(s: &str, max_chars: usize) -> String {
    let single = s
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    match single.char_indices().nth(max_chars) {
        Some((idx, _)) => format!("{}…", &single[..idx]),
        None => single,
    }
}

fn escape_jira_inline(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if matches!(ch, '\\' | '{' | '}' | '[' | ']' | '*') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// 构造 Jira 交付回执评论（纯 Jira Wiki Markup，不混用 Markdown 反引号，并按中文标点安全规则升级花括号修饰符）。
fn format_jira_delivery_comment(
    marker: &str,
    task_title: &str,
    short_hash: &str,
    artifacts: &[Artifact],
) -> String {
    use seevon_document::jira_markup::{resolve_inline_marks, wrap_inline_mark};

    let safe_title = escape_jira_inline(task_title.trim());
    let title_mark = wrap_inline_mark("*", &safe_title);
    let hash_mark = wrap_inline_mark("{{", short_hash);
    let header = resolve_inline_marks(&format!(
        "{marker} 自主任务 {title_mark} 已通过 D-10 独立验收并完成交付（候选哈希 {hash_mark}）。"
    ));
    let mut body = format!("{header}\n");
    for art in artifacts {
        if let Some(ref url) = art.external_url {
            let label = art
                .title
                .replace('|', "\\|")
                .replace(']', "\\]")
                .trim()
                .to_string();
            if label.is_empty() {
                body.push_str(&format!("* [{url}]\n"));
            } else {
                body.push_str(&format!("* [{label}|{url}]\n"));
            }
        } else {
            body.push_str(&format!("* {}: {}\n", art.title, art.summary));
        }
    }
    body
}

#[cfg(test)]
mod delivery_lock_tests {
    use super::*;

    #[test]
    fn formats_jira_delivery_comment_without_markdown_backticks() {
        let artifacts = vec![
            Artifact {
                id: "a1".into(),
                task_id: "t1".into(),
                kind: ArtifactKind::MergeRequest,
                title: "MR !12 [核心]".into(),
                summary: "修复 SQL".into(),
                storage_ref: None,
                external_url: Some("https://git.example.com/group/repo/-/merge_requests/12".into()),
                candidate_hash: None,
                idempotency_key: None,
                receipt_json: None,
                verified: true,
                created_at: 0,
            },
            Artifact {
                id: "a2".into(),
                task_id: "t1".into(),
                kind: ArtifactKind::Patch,
                title: "本地补丁".into(),
                summary: "已应用".into(),
                storage_ref: None,
                external_url: None,
                candidate_hash: None,
                idempotency_key: None,
                receipt_json: None,
                verified: true,
                created_at: 0,
            },
        ];
        let body = format_jira_delivery_comment(
            "[Seevon:t1]",
            "修复 *SQL* 报错",
            "a1b2c3d4",
            &artifacts,
        );
        assert!(body.starts_with("[Seevon:t1] "));
        assert!(body.contains("*修复 \\*SQL\\* 报错*"), "{body}");
        assert!(body.contains("（候选哈希 {{{}a1b2c3d4{}}}）。"), "{body}");
        assert!(!body.contains('`'), "Jira 评论不应残留 Markdown 反引号：{body}");
        assert!(
            body.contains("* [MR !12 [核心\\]|https://git.example.com/group/repo/-/merge_requests/12]"),
            "{body}"
        );
        assert!(body.contains("* 本地补丁: 已应用"), "{body}");
    }

    #[test]
    fn delivery_lock_releases_even_with_a_duplicate_handle() {
        let lock = tempfile::NamedTempFile::new().unwrap();
        let acquire = || try_lock_delivery(lock.reopen().unwrap());
        let held = acquire().unwrap();
        // 模拟并行启动子进程时尚未关闭的文件描述符副本。
        let duplicate = held.0.try_clone().unwrap();
        assert!(matches!(acquire(), Err(Error::Conflict(_))));
        drop(held);
        let next = acquire().unwrap();
        drop(duplicate);
        assert!(matches!(acquire(), Err(Error::Conflict(_))));
        drop(next);
        drop(acquire().unwrap());
    }
}

#[cfg(test)]
mod patch_tests {
    use super::*;
    use seevon_core::{AppPaths, secrets::Store};
    use std::sync::Arc;

    #[tokio::test]
    async fn patch_retry_after_io_failure_and_recovery_after_lost_receipt() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = AppPaths::from_home(tmp.path().join("home"));
        let ctx = AppContext::open(
            paths.clone(),
            Store::File(paths.dev_credentials_file()),
            Arc::new(crate::context::NoopEventSink),
            false,
        )
        .unwrap();
        let target = tmp.path().canonicalize().unwrap();
        let key = format!(
            "patch:t:h:{}",
            sha256_hex(target.as_os_str().as_encoded_bytes())
        );
        let patch = "diff --git a/file b/file\n--- a/file\n+++ b/file\n@@ -1 +1 @@\n-old\n+new\n";
        let mut broken = paths.clone();
        broken.cache_dir = target.join("file");
        std::fs::write(target.join("file"), "old\n").unwrap();
        assert!(
            apply_once(
                &ctx,
                &CheckpointStore::new(broken),
                "t",
                "h",
                &target,
                patch.as_bytes()
            )
            .await
            .is_err()
        );
        assert_eq!(ctx.workspace.get_meta(&key).unwrap(), None);
        let store = CheckpointStore::new(paths);
        assert!(
            apply_once(&ctx, &store, "t", "h", &target, b"invalid")
                .await
                .is_err()
        );
        assert_eq!(ctx.workspace.get_meta(&key).unwrap(), None);
        apply_once(&ctx, &store, "t", "h", &target, patch.as_bytes())
            .await
            .unwrap();
        ctx.workspace.set_meta(&key, "pending").unwrap();
        apply_once(&ctx, &store, "t", "h", &target, patch.as_bytes())
            .await
            .unwrap();
        assert_eq!(
            ctx.workspace.get_meta(&key).unwrap().as_deref(),
            Some("done")
        );
        assert_eq!(
            std::fs::read_to_string(target.join("file")).unwrap(),
            "new\n"
        );
    }
}
