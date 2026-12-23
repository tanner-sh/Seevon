//! Claude Code 有状态双向 `stream-json` 会话适配器（PRD §7.2 / AG-02）：
//! - 启动官方 `claude --print --verbose --input-format stream-json --output-format stream-json`；
//! - 原生支持 `--resume <session_id>`、`Plan` 模式切换、双向 `control_request` / `control_response`（`can_use_tool` 动态权限回调、`AskUserQuestion` 结构化澄清提问、`interrupt` 中断当前轮次）；
//! - **零污染铁律**：绝不修改用户 `~/.claude/settings.json` 或安装全局 HTTP Hook。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use async_trait::async_trait;
use seevon_domain::{
    InteractionMode, PermissionMode, ProposedPlan, ProviderType, UserQuestion, UserQuestionOption,
};
use seevon_execution::{ProcessGroupSupervisor, SandboxPolicy};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin};
use tokio::sync::{Mutex, mpsc};
use uuid::Uuid;

use crate::adapter::{
    AgentAdapter, AgentCapabilities, AgentSession, EventStream, GatewayError, GatewayResult,
    PermissionDecision, ProviderModelCatalog, ProviderModelOption, ProviderStatus,
    ReasoningEffortOption, SessionEvent, SessionOpenRequest, SessionResumeRequest, SteerInput,
    TurnId, TurnRequest, UserInputResponse, format_prompt_with_annotations,
};
use crate::discovery::capabilities_for;
use crate::redact::SecretRedactor;

pub struct ClaudeStreamJsonAdapter {
    binary_path: PathBuf,
    custom_args: Vec<String>,
}

impl ClaudeStreamJsonAdapter {
    pub fn new(binary_path: PathBuf, custom_args: Vec<String>) -> Self {
        Self {
            binary_path,
            custom_args,
        }
    }
}

#[async_trait]
impl AgentAdapter for ClaudeStreamJsonAdapter {
    async fn probe(&self) -> GatewayResult<ProviderStatus> {
        Ok(ProviderStatus {
            provider_type: ProviderType::ClaudeCode,
            installed: self.binary_path.is_file(),
            executable_path: Some(self.binary_path.to_string_lossy().to_string()),
            version: None,
            detail: "claude bidirectional stream-json".into(),
            healthy: self.binary_path.is_file(),
        })
    }

    async fn capabilities(&self) -> GatewayResult<AgentCapabilities> {
        Ok(capabilities_for(ProviderType::ClaudeCode, false))
    }

    async fn open_session(
        &self,
        request: SessionOpenRequest,
    ) -> GatewayResult<Box<dyn AgentSession>> {
        let sess =
            ClaudeSession::spawn(&self.binary_path, &self.custom_args, request, None).await?;
        Ok(Box::new(sess))
    }

    async fn resume_session(
        &self,
        request: SessionResumeRequest,
    ) -> GatewayResult<Box<dyn AgentSession>> {
        let sess = ClaudeSession::spawn(
            &self.binary_path,
            &self.custom_args,
            request.open,
            Some(request.external_session_id),
        )
        .await?;
        Ok(Box::new(sess))
    }
}

struct PendingClaudeControl {
    tool_name: String,
    original_input: Value,
}

struct ClaudeSession {
    gate: crate::permissions::ToolGate,
    session_id: Arc<StdMutex<Option<String>>>,
    stdin: Arc<Mutex<ChildStdin>>,
    turn_counter: AtomicU64,
    active_turn: Arc<StdMutex<Option<String>>>,
    pending_controls: Arc<StdMutex<HashMap<String, PendingClaudeControl>>>,
    events_rx: Option<EventStream>,
    _child: Mutex<Child>,
    supervisor: Arc<ProcessGroupSupervisor>,
}

impl ClaudeSession {
    async fn spawn(
        binary: &Path,
        custom_args: &[String],
        req: SessionOpenRequest,
        resume_id: Option<String>,
    ) -> GatewayResult<Self> {
        let supervisor = Arc::new(
            ProcessGroupSupervisor::new(
                &req.app_paths.cache_dir,
                &format!("claude-{}", req.task_id),
            )
            .map_err(|e| GatewayError::Other(e.to_string()))?,
        );
        let mut policy =
            SandboxPolicy::for_workspace(req.app_paths.clone(), req.workspace_root.clone());
        policy.git_common_dir = req.git_common_dir.clone();
        policy.allow_network = req.allow_network;
        policy.read_only_workspace =
            req.read_only_workspace || req.interaction_mode == InteractionMode::Plan;
        if let Some(home) = dirs::home_dir() {
            let claude_dir = home.join(".claude");
            if claude_dir.exists() {
                policy.extra_write_paths.push(claude_dir);
            }
        }
        if let Some(ref key) = req.api_key
            && !key.trim().is_empty()
        {
            policy
                .env_overrides
                .insert("ANTHROPIC_API_KEY".into(), key.trim().to_string());
        }

        let perm_flag = claude_permission_mode_str(req.interaction_mode);
        let mut args = vec![
            "--print".to_string(),
            "--verbose".to_string(),
            "--input-format".to_string(),
            "stream-json".to_string(),
            "--output-format".to_string(),
            "stream-json".to_string(),
            "--permission-prompt-tool".to_string(),
            "stdio".to_string(),
            "--permission-mode".to_string(),
            perm_flag.to_string(),
        ];
        if let Some(ref model) = req.model {
            args.push("--model".into());
            args.push(model.clone());
        }
        if let Some(effort) = req
            .reasoning_effort
            .as_deref()
            .map(str::trim)
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 48
                    && s.chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            })
        {
            args.push("--effort".into());
            args.push(effort.to_string());
        }
        if let Some(ref sys) = req.system_instructions
            && !sys.trim().is_empty()
        {
            args.push("--append-system-prompt".into());
            args.push(sys.clone());
        }
        if let Some(ref rid) = resume_id {
            args.push("--resume".into());
            args.push(rid.clone());
        }
        args.extend(custom_args.iter().cloned());
        args.extend(req.extra_args.iter().cloned());

        let mut child = supervisor
            .spawn_sandboxed(binary, &args, &policy, true)
            .map_err(|e| GatewayError::ProcessExited(e.to_string()))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| GatewayError::ProcessExited("无法获取 claude stdin".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| GatewayError::ProcessExited("无法获取 claude stdout".into()))?;

        let stdin_arc = Arc::new(Mutex::new(stdin));
        let session_id = Arc::new(StdMutex::new(resume_id));
        let active_turn = Arc::new(StdMutex::new(None::<String>));
        let pending_controls: Arc<StdMutex<HashMap<String, PendingClaudeControl>>> =
            Arc::new(StdMutex::new(HashMap::new()));
        let redactor = Arc::new(SecretRedactor::with_secret(req.api_key.as_deref()));
        let (ev_tx, ev_rx) = mpsc::channel::<SessionEvent>(512);

        let reader_stdin = stdin_arc.clone();
        let reader_sess = session_id.clone();
        let reader_turn = active_turn.clone();
        let reader_ctrls = pending_controls.clone();
        let reader_redactor = redactor.clone();
        let gate = crate::permissions::ToolGate::new(&req);
        let reader_gate = gate.clone();

        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            let mut turn_text = String::new();
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(frame) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                if let Some(sid) = frame.get("session_id").and_then(Value::as_str) {
                    let is_new = {
                        let mut guard = reader_sess.lock().unwrap();
                        if guard.as_deref() != Some(sid) {
                            *guard = Some(sid.to_string());
                            true
                        } else {
                            false
                        }
                    };
                    if is_new {
                        let _ = ev_tx
                            .send(SessionEvent::SessionOpened {
                                external_session_id: sid.to_string(),
                                protocol: "claude-stream-json".into(),
                            })
                            .await;
                    }
                }

                match frame.get("type").and_then(Value::as_str).unwrap_or("") {
                    "assistant" => {
                        if let Some(blocks) =
                            frame.pointer("/message/content").and_then(Value::as_array)
                        {
                            let cur_tid = reader_turn.lock().unwrap().clone();
                            for block in blocks {
                                match block.get("type").and_then(Value::as_str).unwrap_or("") {
                                    "text" => {
                                        if let Some(txt) = block.get("text").and_then(Value::as_str)
                                            && !txt.is_empty()
                                        {
                                            let clean = reader_redactor.redact(txt);
                                            turn_text.push_str(&clean);
                                            let _ = ev_tx
                                                .send(SessionEvent::MessageDelta {
                                                    turn_id: cur_tid.clone(),
                                                    item_id: "assistant".into(),
                                                    stream_kind: "assistant".into(),
                                                    delta: clean,
                                                })
                                                .await;
                                        }
                                    }
                                    "thinking" => {
                                        if let Some(th) =
                                            block.get("thinking").and_then(Value::as_str)
                                            && !th.is_empty()
                                        {
                                            let _ = ev_tx
                                                .send(SessionEvent::MessageDelta {
                                                    turn_id: cur_tid.clone(),
                                                    item_id: "thinking".into(),
                                                    stream_kind: "reasoning".into(),
                                                    delta: reader_redactor.redact(th),
                                                })
                                                .await;
                                        }
                                    }
                                    "tool_use" => {
                                        let name = block
                                            .get("name")
                                            .and_then(Value::as_str)
                                            .unwrap_or("tool");
                                        if name == "ExitPlanMode" {
                                            let plan_txt = block
                                                .pointer("/input/plan")
                                                .and_then(Value::as_str)
                                                .unwrap_or_default();
                                            let steps: Vec<String> = plan_txt
                                                .lines()
                                                .map(str::trim)
                                                .filter(|l| !l.is_empty())
                                                .map(str::to_string)
                                                .collect();
                                            let _ = ev_tx
                                                .send(SessionEvent::PlanProposed {
                                                    proposed: ProposedPlan {
                                                        version: 1,
                                                        summary: steps
                                                            .first()
                                                            .cloned()
                                                            .unwrap_or_else(|| {
                                                                "Claude 规划方案".into()
                                                            }),
                                                        steps,
                                                        affected_paths: Vec::new(),
                                                        acceptance_criteria: Vec::new(),
                                                    },
                                                })
                                                .await;
                                        } else {
                                            let _ = ev_tx
                                                .send(SessionEvent::ToolCompleted {
                                                    turn_id: cur_tid.clone(),
                                                    tool_name: name.to_string(),
                                                    summary: reader_redactor.redact(
                                                        &block
                                                            .get("input")
                                                            .map(|v| v.to_string())
                                                            .unwrap_or_default(),
                                                    ),
                                                    ok: true,
                                                })
                                                .await;
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                    "control_request" => {
                        let req_id = frame
                            .get("request_id")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        let subtype = frame
                            .pointer("/request/subtype")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if subtype == "can_use_tool" {
                            let tool_name = frame
                                .pointer("/request/tool_name")
                                .and_then(Value::as_str)
                                .unwrap_or("tool")
                                .to_string();
                            let input_val = frame
                                .pointer("/request/input")
                                .cloned()
                                .unwrap_or_else(|| json!({}));

                            if tool_name == "AskUserQuestion" {
                                let questions = parse_claude_questions(&input_val);
                                reader_ctrls.lock().unwrap().insert(
                                    req_id.clone(),
                                    PendingClaudeControl {
                                        tool_name,
                                        original_input: input_val,
                                    },
                                );
                                let _ = ev_tx
                                    .send(SessionEvent::InputRequested {
                                        request_id: req_id,
                                        questions,
                                    })
                                    .await;
                            } else if frame["request"]["blocked_path"].is_null()
                                && input_val.get("rawInput").is_none()
                                && reader_gate.allows(&tool_name, &input_val)
                            {
                                let _ = write_claude_line(
                                    &reader_stdin,
                                    &json!({
                                        "type": "control_response",
                                        "response": {
                                            "subtype": "success",
                                            "request_id": req_id,
                                            "response": {
                                                "behavior": "allow",
                                                "updatedInput": input_val,
                                            }
                                        }
                                    }),
                                )
                                .await;
                            } else {
                                let summary = reader_redactor.redact(&input_val.to_string());
                                reader_ctrls.lock().unwrap().insert(
                                    req_id.clone(),
                                    PendingClaudeControl {
                                        tool_name: tool_name.clone(),
                                        original_input: input_val.clone(),
                                    },
                                );
                                let _ = ev_tx
                                    .send(SessionEvent::PermissionRequested {
                                        request_id: req_id,
                                        tool_name,
                                        summary,
                                        raw_params: input_val,
                                    })
                                    .await;
                            }
                        }
                    }
                    "result" => {
                        let subtype = frame
                            .get("subtype")
                            .and_then(Value::as_str)
                            .unwrap_or("success");
                        let is_err = frame
                            .get("is_error")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let tid = reader_turn
                            .lock()
                            .unwrap()
                            .take()
                            .unwrap_or_else(|| "claude-turn".into());

                        let in_tok = frame.pointer("/usage/input_tokens").and_then(Value::as_u64);
                        let out_tok = frame
                            .pointer("/usage/output_tokens")
                            .and_then(Value::as_u64);
                        let cost_micros = frame
                            .get("total_cost_usd")
                            .and_then(Value::as_f64)
                            .map(|usd| (usd * 1_000_000.0).round() as u64);
                        if in_tok.is_some() || out_tok.is_some() || cost_micros.is_some() {
                            let _ = ev_tx
                                .send(SessionEvent::UsageUpdated {
                                    input_tokens: in_tok,
                                    output_tokens: out_tok,
                                    cost_usd_micros: cost_micros,
                                    cost_unknown: cost_micros.is_none(),
                                })
                                .await;
                        }

                        let final_text = frame
                            .get("result")
                            .and_then(Value::as_str)
                            .map(|s| reader_redactor.redact(s))
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| std::mem::take(&mut turn_text));
                        turn_text.clear();

                        if subtype == "error_during_execution" || is_err {
                            let _ = ev_tx
                                .send(SessionEvent::SessionFailed {
                                    error: if final_text.is_empty() {
                                        "Claude Code 执行出错".into()
                                    } else {
                                        final_text
                                    },
                                })
                                .await;
                        } else {
                            let _ = ev_tx
                                .send(SessionEvent::TurnCompleted {
                                    turn_id: tid,
                                    summary: final_text.trim().to_string(),
                                })
                                .await;
                        }
                    }
                    _ => {}
                }
            }
        });

        Ok(Self {
            gate,
            session_id,
            stdin: stdin_arc,
            turn_counter: AtomicU64::new(1),
            active_turn,
            pending_controls,
            events_rx: Some(ev_rx),
            _child: Mutex::new(child),
            supervisor,
        })
    }
}

#[async_trait]
impl AgentSession for ClaudeSession {
    fn external_session_id(&self) -> Option<String> {
        self.session_id.lock().unwrap().clone()
    }

    async fn start_turn(&self, turn: TurnRequest) -> GatewayResult<TurnId> {
        let seq = self.turn_counter.fetch_add(1, Ordering::Relaxed);
        let tid = format!("claude-turn-{seq}");
        *self.active_turn.lock().unwrap() = Some(tid.clone());
        let text = format_prompt_with_annotations(&turn.prompt, &turn.line_annotations);
        write_claude_line(
            &self.stdin,
            &json!({
                "type": "user",
                "message": {
                    "role": "user",
                    "content": [{ "type": "text", "text": text }]
                }
            }),
        )
        .await?;
        Ok(tid)
    }

    async fn steer_turn(&self, _turn: TurnId, input: SteerInput) -> GatewayResult<()> {
        let text = format_prompt_with_annotations(&input.message, &input.line_annotations);
        write_claude_line(
            &self.stdin,
            &json!({
                "type": "user",
                "message": {
                    "role": "user",
                    "content": [{ "type": "text", "text": text }]
                }
            }),
        )
        .await
    }

    async fn interrupt_turn(&self, _turn: TurnId) -> GatewayResult<()> {
        write_claude_line(
            &self.stdin,
            &json!({
                "type": "control_request",
                "request_id": format!("int-{}", Uuid::new_v4().simple()),
                "request": { "subtype": "interrupt" }
            }),
        )
        .await
    }

    async fn set_modes(
        &self,
        interaction: InteractionMode,
        permission: PermissionMode,
    ) -> GatewayResult<()> {
        self.gate.set_modes(interaction, permission);
        let mode_str = claude_permission_mode_str(interaction);
        write_claude_line(
            &self.stdin,
            &json!({
                "type": "control_request",
                "request_id": format!("mode-{}", Uuid::new_v4().simple()),
                "request": {
                    "subtype": "set_permission_mode",
                    "mode": mode_str,
                }
            }),
        )
        .await
    }

    async fn respond_permission(&self, decision: PermissionDecision) -> GatewayResult<()> {
        let pending = self
            .pending_controls
            .lock()
            .unwrap()
            .remove(&decision.request_id)
            .ok_or_else(|| {
                GatewayError::Protocol(format!(
                    "未找到待响应的 Claude 权限请求：{}",
                    decision.request_id
                ))
            })?;
        let resp_body = if decision.approved {
            json!({
                "behavior": "allow",
                "updatedInput": pending.original_input,
            })
        } else {
            json!({
                "behavior": "deny",
                "message": decision.note.unwrap_or_else(|| "用户拒绝了该工具调用".into()),
            })
        };
        write_claude_line(
            &self.stdin,
            &json!({
                "type": "control_response",
                "response": {
                    "subtype": "success",
                    "request_id": decision.request_id,
                    "response": resp_body,
                }
            }),
        )
        .await
    }

    async fn respond_input(&self, response: UserInputResponse) -> GatewayResult<()> {
        let pending = self
            .pending_controls
            .lock()
            .unwrap()
            .remove(&response.request_id)
            .ok_or_else(|| {
                GatewayError::Protocol(format!(
                    "未找到待响应的 Claude 提问：{}",
                    response.request_id
                ))
            })?;
        let _ = pending.tool_name;
        let mut updated = pending.original_input;
        let mut flat_answers = serde_json::Map::new();
        for (k, vals) in response.answers {
            flat_answers.insert(k, json!(vals.join(", ")));
        }
        if let Some(obj) = updated.as_object_mut() {
            obj.insert("answers".into(), Value::Object(flat_answers));
        }
        write_claude_line(
            &self.stdin,
            &json!({
                "type": "control_response",
                "response": {
                    "subtype": "success",
                    "request_id": response.request_id,
                    "response": {
                        "behavior": "allow",
                        "updatedInput": updated,
                    }
                }
            }),
        )
        .await
    }

    fn take_events(&mut self) -> Option<EventStream> {
        self.events_rx.take()
    }

    async fn close(&self) -> GatewayResult<()> {
        self.supervisor.kill_all_and_cleanup();
        Ok(())
    }
}

fn claude_permission_mode_str(interaction: InteractionMode) -> &'static str {
    // Let the host evaluate individual requests even in automatic modes.
    match interaction {
        InteractionMode::Plan => "plan",
        InteractionMode::Build => "default",
    }
}

fn parse_claude_questions(input: &Value) -> Vec<UserQuestion> {
    input
        .get("questions")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .enumerate()
                .map(|(idx, q)| {
                    let q_text = q
                        .get("question")
                        .and_then(Value::as_str)
                        .unwrap_or("请确认实现细节")
                        .to_string();
                    UserQuestion {
                        id: q
                            .get("id")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                            .unwrap_or_else(|| {
                                q_text.clone().chars().take(32).collect::<String>()
                                    + &format!("_{idx}")
                            }),
                        header: q.get("header").and_then(Value::as_str).map(str::to_string),
                        question: q_text,
                        options: q
                            .get("options")
                            .and_then(Value::as_array)
                            .map(|opts| {
                                opts.iter()
                                    .filter_map(|o| {
                                        Some(UserQuestionOption {
                                            label: o.get("label")?.as_str()?.to_string(),
                                            description: o
                                                .get("description")
                                                .and_then(Value::as_str)
                                                .map(str::to_string),
                                        })
                                    })
                                    .collect()
                            })
                            .unwrap_or_default(),
                        multi_select: q
                            .get("multiSelect")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Claude Code 常用模型别名与思考深度预设（同时支持用户手填完整模型 ID 或兼容网关模型名）。
pub fn claude_preset_model_catalog(profile_id: Option<String>) -> ProviderModelCatalog {
    let efforts = vec![
        ReasoningEffortOption {
            value: "low".into(),
            label: "低 (low)".into(),
            description: Some("常规改动与快速响应".into()),
        },
        ReasoningEffortOption {
            value: "medium".into(),
            label: "中 (medium)".into(),
            description: Some("日常开发与平衡质量".into()),
        },
        ReasoningEffortOption {
            value: "high".into(),
            label: "高 (high)".into(),
            description: Some("复杂推理与跨文件重构".into()),
        },
        ReasoningEffortOption {
            value: "max".into(),
            label: "最大 (max)".into(),
            description: Some("高难度定位与深度方案评审".into()),
        },
    ];
    let models = vec![
        ProviderModelOption {
            id: "sonnet".into(),
            label: "Claude Sonnet（官方别名）".into(),
            description: Some("均衡开发与代码理解主力模型".into()),
            group: Some("官方别名".into()),
            is_default: true,
            default_reasoning_effort: Some("medium".into()),
            supported_reasoning_efforts: efforts.clone(),
        },
        ProviderModelOption {
            id: "opus".into(),
            label: "Claude Opus（官方别名）".into(),
            description: Some("复杂架构设计与高难度推理".into()),
            group: Some("官方别名".into()),
            is_default: false,
            default_reasoning_effort: Some("high".into()),
            supported_reasoning_efforts: efforts.clone(),
        },
        ProviderModelOption {
            id: "haiku".into(),
            label: "Claude Haiku（官方别名）".into(),
            description: Some("轻量快速检索与低成本任务".into()),
            group: Some("官方别名".into()),
            is_default: false,
            default_reasoning_effort: Some("low".into()),
            supported_reasoning_efforts: efforts.clone(),
        },
    ];
    ProviderModelCatalog {
        provider_type: ProviderType::ClaudeCode,
        profile_id,
        source: "preset".into(),
        models,
        reasoning_efforts: efforts,
        current_model: None,
        current_reasoning_effort: None,
        fetched_at: chrono::Utc::now().timestamp_millis(),
        message: Some("Claude Code 提供官方别名预设，也可直接输入完整模型 ID 或兼容网关模型名。".into()),
    }
}

async fn write_claude_line(stdin: &Mutex<ChildStdin>, val: &Value) -> GatewayResult<()> {
    let mut line = serde_json::to_vec(val).map_err(|e| GatewayError::Protocol(e.to_string()))?;
    line.push(b'\n');
    let mut guard = stdin.lock().await;
    guard
        .write_all(&line)
        .await
        .map_err(|e| GatewayError::ProcessExited(format!("写入 claude stdin 失败：{e}")))?;
    guard
        .flush()
        .await
        .map_err(|e| GatewayError::ProcessExited(format!("刷新 claude stdin 失败：{e}")))?;
    Ok(())
}
