use super::*;

pub(super) async fn load_aggregate(ctx: &Arc<AppContext>, id: &str) -> Result<TaskAggregate> {
    let tid = id.to_owned();
    ctx.run_ws(move |w| w.load_task_aggregate(&tid))
        .await?
        .ok_or_else(|| Error::Other("任务不存在".into()))
}
pub(super) async fn change(
    ctx: &Arc<AppContext>,
    task: &str,
    run: &str,
    change: Change,
) -> Result<Task> {
    exec_cmd(ctx, task, Some(run), TaskCommand::Workflow { change }).await
}
#[derive(Deserialize)]
pub(super) struct ReviewDecision {
    pub decision: String,
    pub summary: String,
}
pub(super) fn review_decision(s: &str) -> Option<ReviewDecision> {
    let s = s.trim();
    let json = s
        .strip_prefix("```json")
        .and_then(|v| v.strip_suffix("```"))
        .unwrap_or(s);
    let d: ReviewDecision = serde_json::from_str(json).ok()?;
    (!d.summary.trim().is_empty()
        && matches!(d.decision.as_str(), "approved" | "changes_requested"))
    .then_some(d)
}
impl ActiveTaskControl {
    pub(super) async fn stop_nodes(&self) {
        let children: Vec<_> = self.nodes.lock().unwrap().values().cloned().collect();
        for c in children {
            c.cancel_requested
                .store(true, std::sync::atomic::Ordering::Release);
            if let Some(session) = c.current_session() {
                let _ = tokio::time::timeout(Duration::from_secs(4), session.close()).await;
            }
        }
    }
    pub(super) async fn ask(
        &self,
        ctx: &Arc<AppContext>,
        task: &str,
        provider_id: String,
        questions: Vec<seevon_domain::UserQuestion>,
        permission: Option<String>,
    ) -> Result<()> {
        let (node_id, attempt_id) = self
            .node
            .clone()
            .ok_or_else(|| Error::Other("缺少节点执行标识".into()))?;
        // Only query a frozen result from this dispatch. Never interpret it as permission.
        // Missing results, cycles and interactive decisions fall through to the user.
        if permission.is_none()
            && let [q] = questions.as_slice()
            && q.options.is_empty()
            && let Some(source) = q.header.as_deref().and_then(|h| h.strip_prefix("@node:"))
            && let Some(answer) = {
                let upstream = self.upstream.lock().unwrap();
                upstream.get(&node_id).and_then(|m| m.get(source)).cloned()
            }
            && let Some(session) = self.current_session()
        {
            change(
                ctx,
                task,
                &self.run_id,
                Change::Message {
                    node_id: node_id.clone(),
                    from: source.into(),
                    message: format!(
                        "{} · 已冻结产物 {}",
                        truncate_one_line(&q.question, 400),
                        answer
                    ),
                },
            )
            .await?;
            let result = tokio::time::timeout(
                Duration::from_secs(4),
                session.respond_input(UserInputResponse {
                    request_id: provider_id.clone(),
                    answers: HashMap::from([(q.id.clone(), vec![answer])]),
                }),
            )
            .await;
            if matches!(result, Ok(Ok(()))) {
                return Ok(());
            }
        }
        let request = NodeRequest {
            id: uuid::Uuid::new_v4().to_string(),
            node_id,
            attempt_id,
            provider_id,
            questions,
            permission,
            created_at: chrono::Utc::now().timestamp_millis(),
            status: "pending".into(),
            answers: HashMap::new(),
            approved: None,
        };
        change(
            ctx,
            task,
            &self.run_id,
            Change::Request {
                request: Box::new(request),
            },
        )
        .await?;
        Ok(())
    }
}

impl IntelligenceRuntime {
    pub async fn reply_to_node(
        &self,
        task_id: &str,
        id: &str,
        answers: HashMap<String, String>,
        approved: Option<bool>,
    ) -> Result<Task> {
        let ctx = self.upgrade_ctx()?;
        let active = self.active.lock().await.get(task_id).cloned();
        let _lock = match &active {
            Some(a) => Some(a.replies.lock().await),
            None => None,
        };
        let state = load_aggregate(&ctx, task_id).await?;
        let mut request = state
            .requests()
            .find(|r| r.id == id)
            .cloned()
            .ok_or_else(|| Error::Conflict("请求已失效".into()))?;
        if request.status == "delivered"
            && request.answers == answers
            && request.approved == approved
        {
            return reload_task(&ctx, task_id).await;
        }
        if request.status != "pending"
            || request.permission.is_some() != approved.is_some()
            || (approved.is_some()
                && (chrono::Utc::now().timestamp_millis() - request.created_at > 1_800_000
                    || !answers.is_empty()))
            || request
                .questions
                .iter()
                .any(|q| answers.get(&q.id).is_none_or(|s| s.trim().is_empty()))
            || answers.len() != request.questions.len()
        {
            return Err(Error::Conflict(
                "答复已记录、已过期或与问题不匹配，请刷新核对".into(),
            ));
        }
        let parent = active
            .as_ref()
            .ok_or_else(|| Error::Conflict("会话不在线，需先恢复任务".into()))?;
        let child = parent
            .nodes
            .lock()
            .unwrap()
            .get(&request.attempt_id)
            .cloned()
            .ok_or_else(|| Error::Conflict("原节点已结束，禁止转发给其他节点".into()))?;
        let session = child
            .current_session()
            .ok_or_else(|| Error::Other("会话已结束".into()))?;
        request.status = "recorded".into();
        request.answers = answers.clone();
        request.approved = approved;
        change(
            &ctx,
            task_id,
            &parent.run_id,
            Change::Request {
                request: Box::new(request.clone()),
            },
        )
        .await?;
        let result = if let Some(value) = approved {
            session
                .respond_permission(PermissionDecision {
                    request_id: request.provider_id.clone(),
                    approved: value,
                    allow_for_session: false,
                    note: None,
                })
                .await
        } else {
            session
                .respond_input(UserInputResponse {
                    request_id: request.provider_id.clone(),
                    answers: answers
                        .into_iter()
                        .map(|(k, v)| (k, v.lines().map(str::to_owned).collect()))
                        .collect(),
                })
                .await
        };
        request.status = if result.is_ok() {
            "delivered"
        } else {
            "unknown"
        }
        .into();
        let task = change(
            &ctx,
            task_id,
            &parent.run_id,
            Change::Request {
                request: Box::new(request),
            },
        )
        .await?;
        parent.wake.notify_waiters();
        result.map_err(|_| {
            Error::Other("答复已记录，但送达状态未知。请核实原会话，避免重复发送".into())
        })?;
        Ok(task)
    }
}
