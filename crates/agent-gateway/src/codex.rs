//! OpenAI Codex CLI 适配器（PRD §7.2 / AG-02 / AG-03）：
//! - **首选**：`CodexAppServerAdapter`（`codex app-server --listen stdio://` 有状态全双工 JSON-RPC 2.0，原生支持多轮线程、`turn/steer`、`turn/interrupt`、双向审批与结构化提问）；
//! - **回退**：`CodexExecAdapter`（`codex exec --json` 无头批处理回退，对 `steer_turn` 显式返回 `GatewayError::Unsupported` 以便上层安全降级为持久化 `Queue`）；
//! - **零污染铁律**：绝不修改用户 `~/.codex/config.toml` 或 `~/.codex/hooks.json`。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use async_trait::async_trait;
use seevon_core::AppPaths;
use seevon_domain::{
    InteractionMode, PermissionMode, ProposedPlan, ProviderType, UserQuestion, UserQuestionOption,
};
use seevon_execution::{ProcessGroupSupervisor, SandboxPolicy};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin};
use tokio::sync::{Mutex, mpsc, oneshot};

use crate::adapter::{
    AgentAdapter, AgentCapabilities, AgentSession, EventStream, GatewayError, GatewayResult,
    PermissionDecision, ProviderModelCatalog, ProviderModelOption, ProviderStatus,
    ReasoningEffortOption, SessionEvent, SessionOpenRequest, SessionResumeRequest, SteerInput,
    TurnId, TurnRequest, UserInputResponse, format_prompt_with_annotations,
};
use crate::discovery::capabilities_for;
use crate::redact::SecretRedactor;

const RPC_CALL_TIMEOUT: Duration = Duration::from_secs(30);

pub struct CodexAppServerAdapter {
    binary_path: PathBuf,
    custom_args: Vec<String>,
}

impl CodexAppServerAdapter {
    pub fn new(binary_path: PathBuf, custom_args: Vec<String>) -> Self {
        Self {
            binary_path,
            custom_args,
        }
    }
}

#[async_trait]
impl AgentAdapter for CodexAppServerAdapter {
    async fn probe(&self) -> GatewayResult<ProviderStatus> {
        Ok(ProviderStatus {
            provider_type: ProviderType::CodexCli,
            installed: self.binary_path.is_file(),
            executable_path: Some(self.binary_path.to_string_lossy().to_string()),
            version: None,
            detail: "codex app-server stdio".into(),
            healthy: self.binary_path.is_file(),
        })
    }

    async fn capabilities(&self) -> GatewayResult<AgentCapabilities> {
        Ok(capabilities_for(ProviderType::CodexCli, true))
    }

    async fn open_session(
        &self,
        request: SessionOpenRequest,
    ) -> GatewayResult<Box<dyn AgentSession>> {
        let session =
            CodexAppServerSession::spawn(&self.binary_path, &self.custom_args, request, None)
                .await?;
        Ok(Box::new(session))
    }

    async fn resume_session(
        &self,
        request: SessionResumeRequest,
    ) -> GatewayResult<Box<dyn AgentSession>> {
        let session = CodexAppServerSession::spawn(
            &self.binary_path,
            &self.custom_args,
            request.open,
            Some(request.external_session_id),
        )
        .await?;
        Ok(Box::new(session))
    }
}

enum PendingServerCallback {
    CommandApproval(Value),
    FileApproval(Value),
    UserInput(Value),
}

type PendingRpc = Arc<StdMutex<HashMap<String, oneshot::Sender<Result<Value, String>>>>>;

struct CodexAppServerSession {
    gate: crate::permissions::ToolGate,
    thread_id: String,
    stdin: Arc<Mutex<ChildStdin>>,
    next_id: AtomicU64,
    pending_rpc: PendingRpc,
    pending_callbacks: Arc<StdMutex<HashMap<String, PendingServerCallback>>>,
    model: Option<String>,
    reasoning_effort: Option<String>,
    active_turn: Arc<StdMutex<Option<String>>>,
    events_rx: Option<EventStream>,
    _child: Mutex<Child>,
    supervisor: Arc<ProcessGroupSupervisor>,
}

impl CodexAppServerSession {
    async fn spawn(
        binary: &Path,
        custom_args: &[String],
        req: SessionOpenRequest,
        resume_thread_id: Option<String>,
    ) -> GatewayResult<Self> {
        let supervisor = Arc::new(
            ProcessGroupSupervisor::new(
                &req.app_paths.cache_dir,
                &format!("codex-{}", req.task_id),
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
            let codex_dir = home.join(".codex");
            if codex_dir.exists() {
                policy.extra_write_paths.push(codex_dir);
            }
        }
        if let Some(ref key) = req.api_key
            && !key.trim().is_empty()
        {
            policy
                .env_overrides
                .insert("OPENAI_API_KEY".into(), key.trim().to_string());
        }

        let mut args = vec![
            "app-server".to_string(),
            "--listen".to_string(),
            "stdio://".to_string(),
        ];
        args.extend(custom_args.iter().cloned());
        args.extend(req.extra_args.iter().cloned());

        let mut child = supervisor
            .spawn_sandboxed(binary, &args, &policy, true)
            .map_err(|e| GatewayError::ProcessExited(e.to_string()))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| GatewayError::ProcessExited("无法获取 codex app-server stdin".into()))?;
        let stdout = child.stdout.take().ok_or_else(|| {
            GatewayError::ProcessExited("无法获取 codex app-server stdout".into())
        })?;

        let stdin_arc = Arc::new(Mutex::new(stdin));
        let pending_rpc: PendingRpc = Arc::new(StdMutex::new(HashMap::new()));
        let pending_callbacks: Arc<StdMutex<HashMap<String, PendingServerCallback>>> =
            Arc::new(StdMutex::new(HashMap::new()));
        let active_turn: Arc<StdMutex<Option<String>>> = Arc::new(StdMutex::new(None));
        let redactor = Arc::new(SecretRedactor::with_secret(req.api_key.as_deref()));
        let (ev_tx, ev_rx) = mpsc::channel::<SessionEvent>(512);

        let reader_stdin = stdin_arc.clone();
        let reader_rpc = pending_rpc.clone();
        let reader_cbs = pending_callbacks.clone();
        let reader_turn = active_turn.clone();
        let reader_redactor = redactor.clone();
        let gate = crate::permissions::ToolGate::new(&req);
        let reader_gate = gate.clone();

        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            let mut accumulated_msg = String::new();
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(frame) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };

                let has_method = frame.get("method").and_then(Value::as_str).is_some();
                let has_id = frame.get("id").is_some() && !frame["id"].is_null();

                // 1. JSON-RPC Response
                if has_id && !has_method {
                    let id_key = rpc_id_to_string(&frame["id"]);
                    let waiter = reader_rpc.lock().unwrap().remove(&id_key);
                    if let Some(tx) = waiter {
                        if let Some(err) = frame.get("error").filter(|v| !v.is_null()) {
                            let msg = err
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("JSON-RPC error")
                                .to_string();
                            let _ = tx.send(Err(reader_redactor.redact(&msg)));
                        } else {
                            let _ =
                                tx.send(Ok(frame.get("result").cloned().unwrap_or(Value::Null)));
                        }
                    }
                    continue;
                }

                // 2. Server-initiated Request (Approvals / AskUserInput)
                if has_id && let Some(method) = frame.get("method").and_then(Value::as_str) {
                    let raw_id = frame["id"].clone();
                    let req_key = rpc_id_to_string(&raw_id);
                    let params = frame.get("params").cloned().unwrap_or(Value::Null);
                    match method {
                        "item/commandExecution/requestApproval" | "execCommandApproval" => {
                            if params.get("rawInput").is_none()
                                && reader_gate.allows("command_execution", &params)
                            {
                                let _ = write_json_line(
                                    &reader_stdin,
                                    &json!({ "id": raw_id, "result": { "decision": "accept" } }),
                                )
                                .await;
                            } else {
                                reader_cbs.lock().unwrap().insert(
                                    req_key.clone(),
                                    PendingServerCallback::CommandApproval(raw_id),
                                );
                                let cmd_desc = params
                                    .get("command")
                                    .map(|c| c.to_string())
                                    .unwrap_or_else(|| "执行终端命令".into());
                                let _ = ev_tx
                                    .send(SessionEvent::PermissionRequested {
                                        request_id: req_key,
                                        tool_name: "command_execution".into(),
                                        summary: reader_redactor.redact(&cmd_desc),
                                        raw_params: params,
                                    })
                                    .await;
                            }
                        }
                        "item/fileChange/requestApproval" | "applyPatchApproval" => {
                            if params.get("rawInput").is_none()
                                && reader_gate.allows("edit", &params)
                            {
                                let _ = write_json_line(
                                    &reader_stdin,
                                    &json!({ "id": raw_id, "result": { "decision": "accept" } }),
                                )
                                .await;
                            } else {
                                reader_cbs.lock().unwrap().insert(
                                    req_key.clone(),
                                    PendingServerCallback::FileApproval(raw_id),
                                );
                                let _ = ev_tx
                                    .send(SessionEvent::PermissionRequested {
                                        request_id: req_key,
                                        tool_name: "file_change".into(),
                                        summary: "请求修改工作区文件".into(),
                                        raw_params: params,
                                    })
                                    .await;
                            }
                        }
                        "item/tool/requestUserInput" => {
                            reader_cbs
                                .lock()
                                .unwrap()
                                .insert(req_key.clone(), PendingServerCallback::UserInput(raw_id));
                            let questions = parse_codex_questions(&params);
                            let _ = ev_tx
                                .send(SessionEvent::InputRequested {
                                    request_id: req_key,
                                    questions,
                                })
                                .await;
                        }
                        _ => {
                            let _ = write_json_line(
                                &reader_stdin,
                                &json!({
                                    "id": raw_id,
                                    "error": { "code": -32601, "message": "Unsupported client callback" }
                                }),
                            )
                            .await;
                        }
                    }
                    continue;
                }

                // 3. Server Notification
                if let Some(method) = frame.get("method").and_then(Value::as_str) {
                    let params = frame.get("params").cloned().unwrap_or(Value::Null);
                    match method {
                        "turn/started" => {
                            if let Some(tid) = params
                                .get("turn")
                                .and_then(|t| t.get("id"))
                                .or_else(|| params.get("turnId"))
                                .and_then(Value::as_str)
                            {
                                *reader_turn.lock().unwrap() = Some(tid.to_string());
                                let _ = ev_tx
                                    .send(SessionEvent::TurnStarted {
                                        turn_id: tid.to_string(),
                                    })
                                    .await;
                            }
                        }
                        "item/agentMessage/delta" => {
                            let delta = params
                                .get("delta")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            if !delta.is_empty() {
                                let clean = reader_redactor.redact(delta);
                                accumulated_msg.push_str(&clean);
                                let _ = ev_tx
                                    .send(SessionEvent::MessageDelta {
                                        turn_id: params
                                            .get("turnId")
                                            .and_then(Value::as_str)
                                            .map(str::to_string),
                                        item_id: params
                                            .get("itemId")
                                            .and_then(Value::as_str)
                                            .unwrap_or("msg")
                                            .to_string(),
                                        stream_kind: "assistant".into(),
                                        delta: clean,
                                    })
                                    .await;
                            }
                        }
                        "item/reasoning/summaryTextDelta" | "item/plan/delta" => {
                            let delta = params
                                .get("delta")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            if !delta.is_empty() {
                                let kind = if method == "item/plan/delta" {
                                    "plan"
                                } else {
                                    "reasoning"
                                };
                                let _ = ev_tx
                                    .send(SessionEvent::MessageDelta {
                                        turn_id: params
                                            .get("turnId")
                                            .and_then(Value::as_str)
                                            .map(str::to_string),
                                        item_id: params
                                            .get("itemId")
                                            .and_then(Value::as_str)
                                            .unwrap_or(kind)
                                            .to_string(),
                                        stream_kind: kind.into(),
                                        delta: reader_redactor.redact(delta),
                                    })
                                    .await;
                            }
                        }
                        "turn/plan/updated" => {
                            let steps: Vec<String> = params
                                .get("plan")
                                .and_then(Value::as_array)
                                .map(|arr| {
                                    arr.iter()
                                        .filter_map(|it| {
                                            it.get("step")
                                                .or_else(|| it.get("title"))
                                                .and_then(Value::as_str)
                                                .map(str::to_string)
                                        })
                                        .collect()
                                })
                                .unwrap_or_default();
                            if !steps.is_empty() {
                                let _ = ev_tx
                                    .send(SessionEvent::PlanProposed {
                                        proposed: ProposedPlan {
                                            version: 1,
                                            summary: params
                                                .get("explanation")
                                                .and_then(Value::as_str)
                                                .unwrap_or("Agent 生成了结构化执行步骤")
                                                .to_string(),
                                            steps,
                                            affected_paths: Vec::new(),
                                            acceptance_criteria: Vec::new(),
                                        },
                                    })
                                    .await;
                            }
                        }
                        "item/completed" => {
                            if let Some(item) = params.get("item") {
                                let item_type =
                                    item.get("type").and_then(Value::as_str).unwrap_or("tool");
                                if item_type != "agentMessage" && item_type != "userMessage" {
                                    let _ = ev_tx
                                        .send(SessionEvent::ToolCompleted {
                                            turn_id: params
                                                .get("turnId")
                                                .and_then(Value::as_str)
                                                .map(str::to_string),
                                            tool_name: item_type.to_string(),
                                            summary: reader_redactor.redact(
                                                item.get("command")
                                                    .and_then(Value::as_str)
                                                    .unwrap_or(item_type),
                                            ),
                                            ok: item
                                                .get("exitCode")
                                                .and_then(Value::as_i64)
                                                .is_none_or(|c| c == 0),
                                        })
                                        .await;
                                }
                            }
                        }
                        "thread/tokenUsage/updated" => {
                            let input_tokens = params
                                .pointer("/tokenUsage/total/inputTokens")
                                .and_then(Value::as_u64);
                            let output_tokens = params
                                .pointer("/tokenUsage/total/outputTokens")
                                .and_then(Value::as_u64);
                            let _ = ev_tx
                                .send(SessionEvent::UsageUpdated {
                                    input_tokens,
                                    output_tokens,
                                    cost_usd_micros: None,
                                    cost_unknown: true,
                                })
                                .await;
                        }
                        "turn/completed" => {
                            let tid = params
                                .pointer("/turn/id")
                                .or_else(|| params.get("turnId"))
                                .and_then(Value::as_str)
                                .unwrap_or("turn")
                                .to_string();
                            let status = params
                                .pointer("/turn/status")
                                .and_then(Value::as_str)
                                .unwrap_or("completed");
                            *reader_turn.lock().unwrap() = None;
                            let summary = std::mem::take(&mut accumulated_msg);
                            if status == "interrupted" {
                                let _ = ev_tx
                                    .send(SessionEvent::TurnInterrupted { turn_id: tid })
                                    .await;
                            } else if status == "failed" {
                                let err_msg = params
                                    .pointer("/turn/error/message")
                                    .and_then(Value::as_str)
                                    .unwrap_or("Codex turn failed");
                                let _ = ev_tx
                                    .send(SessionEvent::SessionFailed {
                                        error: reader_redactor.redact(err_msg),
                                    })
                                    .await;
                            } else {
                                let _ = ev_tx
                                    .send(SessionEvent::TurnCompleted {
                                        turn_id: tid,
                                        summary: summary.trim().to_string(),
                                    })
                                    .await;
                            }
                        }
                        "error" => {
                            let msg = params
                                .pointer("/error/message")
                                .or_else(|| params.get("message"))
                                .and_then(Value::as_str)
                                .unwrap_or("Codex app-server error");
                            let _ = ev_tx
                                .send(SessionEvent::SessionFailed {
                                    error: reader_redactor.redact(msg),
                                })
                                .await;
                        }
                        _ => {}
                    }
                }
            }
        });

        let mut session = Self {
            gate,
            thread_id: String::new(),
            stdin: stdin_arc,
            next_id: AtomicU64::new(1),
            pending_rpc,
            pending_callbacks,
            model: req.model.clone(),
            reasoning_effort: sanitize_effort(req.reasoning_effort.as_deref()),
            active_turn,
            events_rx: None,
            _child: Mutex::new(child),
            supervisor,
        };

        // 1. initialize + initialized 握手
        session
            .rpc_call(
                "initialize",
                json!({
                    "clientInfo": {
                        "name": "seevon",
                        "title": "Seevon",
                        "version": env!("CARGO_PKG_VERSION"),
                    },
                    "capabilities": null
                }),
            )
            .await?;
        write_json_line(&session.stdin, &json!({ "method": "initialized" })).await?;

        // 2. 启动新线程或恢复既有线程
        let approval_policy = codex_approval_policy(req.permission_mode);
        // macOS 下 Seevon 外层已使用 Seatbelt（`sandbox-exec`）强制约束工作区读写与 L3 敏感路径；
        // 若再要求 Codex 内层启用 `workspace-write`/`read-only` 嵌套 `sandbox-exec`，内核会以
        // `sandbox_apply: Operation not permitted` 拒绝全部子命令，因此改由外层 Seatbelt 统一兜底。
        let outer_macos_seatbelt = cfg!(target_os = "macos")
            && matches!(
                SandboxPolicy::available_os_sandbox_backend(),
                Some("macos-seatbelt")
            );
        let sandbox_mode = if outer_macos_seatbelt {
            "danger-full-access"
        } else if req.read_only_workspace || req.interaction_mode == InteractionMode::Plan {
            "read-only"
        } else {
            "workspace-write"
        };

        let thread_resp = match resume_thread_id {
            Some(existing_tid) => {
                session
                    .rpc_call(
                        "thread/resume",
                        json!({
                            "threadId": existing_tid,
                            "cwd": req.workspace_root.to_string_lossy(),
                            "approvalPolicy": approval_policy,
                            "sandbox": sandbox_mode,
                            "model": req.model,
                            "excludeTurns": true,
                        }),
                    )
                    .await?
            }
            None => {
                session
                    .rpc_call(
                        "thread/start",
                        json!({
                            "cwd": req.workspace_root.to_string_lossy(),
                            "approvalPolicy": approval_policy,
                            "sandbox": sandbox_mode,
                            "model": req.model,
                            "developerInstructions": req.system_instructions,
                        }),
                    )
                    .await?
            }
        };

        let thread_id = thread_resp
            .pointer("/thread/id")
            .or_else(|| thread_resp.get("threadId"))
            .and_then(Value::as_str)
            .ok_or_else(|| GatewayError::Protocol("codex app-server 未返回 thread.id".into()))?
            .to_string();

        session.thread_id = thread_id;
        session.events_rx = Some(ev_rx);
        Ok(session)
    }

    async fn rpc_call(&self, method: &str, params: Value) -> GatewayResult<Value> {
        let id_num = self.next_id.fetch_add(1, Ordering::Relaxed);
        let id_key = id_num.to_string();
        let (tx, rx) = oneshot::channel();
        self.pending_rpc.lock().unwrap().insert(id_key.clone(), tx);

        if let Err(e) = write_json_line(
            &self.stdin,
            &json!({
                "id": id_num,
                "method": method,
                "params": params,
            }),
        )
        .await
        {
            self.pending_rpc.lock().unwrap().remove(&id_key);
            return Err(e);
        }

        match tokio::time::timeout(RPC_CALL_TIMEOUT, rx).await {
            Ok(Ok(Ok(val))) => Ok(val),
            Ok(Ok(Err(err_msg))) => Err(GatewayError::Protocol(err_msg)),
            Ok(Err(_)) => Err(GatewayError::ProcessExited(format!(
                "等待 codex `{method}` 响应时通道关闭"
            ))),
            Err(_) => {
                self.pending_rpc.lock().unwrap().remove(&id_key);
                Err(GatewayError::Protocol(format!(
                    "调用 codex `{method}` 超时"
                )))
            }
        }
    }
}

#[async_trait]
impl AgentSession for CodexAppServerSession {
    fn external_session_id(&self) -> Option<String> {
        Some(self.thread_id.clone())
    }

    async fn start_turn(&self, turn: TurnRequest) -> GatewayResult<TurnId> {
        let (interaction, permission) = self.gate.modes();
        let mut text = format_prompt_with_annotations(&turn.prompt, &turn.line_annotations);
        if interaction == InteractionMode::Plan {
            text = format!(
                "[PLAN MODE - 只读分析，请勿修改任何文件，输出结构化实施方案与验证步骤]\n\n{text}"
            );
        }
        let mut turn_params = json!({
            "threadId": self.thread_id,
            "input": [{ "type": "text", "text": text, "text_elements": [] }],
            "approvalPolicy": codex_approval_policy(permission),
            "model": self.model,
        });
        if let Some(ref effort) = self.reasoning_effort {
            turn_params["effort"] = json!(effort);
        }
        let resp = self.rpc_call("turn/start", turn_params).await?;

        let turn_id = resp
            .pointer("/turn/id")
            .or_else(|| resp.get("turnId"))
            .and_then(Value::as_str)
            .unwrap_or("turn-1")
            .to_string();
        *self.active_turn.lock().unwrap() = Some(turn_id.clone());
        Ok(turn_id)
    }

    async fn steer_turn(&self, turn: TurnId, input: SteerInput) -> GatewayResult<()> {
        let expected = self.active_turn.lock().unwrap().clone().unwrap_or(turn);
        let text = format_prompt_with_annotations(&input.message, &input.line_annotations);
        self.rpc_call(
            "turn/steer",
            json!({
                "threadId": self.thread_id,
                "expectedTurnId": expected,
                "input": [{ "type": "text", "text": text, "text_elements": [] }],
            }),
        )
        .await?;
        Ok(())
    }

    async fn interrupt_turn(&self, turn: TurnId) -> GatewayResult<()> {
        let target = self.active_turn.lock().unwrap().clone().unwrap_or(turn);
        self.rpc_call(
            "turn/interrupt",
            json!({
                "threadId": self.thread_id,
                "turnId": target,
            }),
        )
        .await?;
        Ok(())
    }

    async fn set_modes(
        &self,
        interaction: InteractionMode,
        permission: PermissionMode,
    ) -> GatewayResult<()> {
        self.gate.set_modes(interaction, permission);
        Ok(())
    }

    async fn respond_permission(&self, decision: PermissionDecision) -> GatewayResult<()> {
        let cb = self
            .pending_callbacks
            .lock()
            .unwrap()
            .remove(&decision.request_id);
        let Some(cb) = cb else {
            return Err(GatewayError::Protocol(format!(
                "未找到待响应的权限请求：{}",
                decision.request_id
            )));
        };
        let raw_id = match cb {
            PendingServerCallback::CommandApproval(id)
            | PendingServerCallback::FileApproval(id) => id,
            PendingServerCallback::UserInput(_) => {
                return Err(GatewayError::Protocol(
                    "回调类型不匹配（期望权限审批）".into(),
                ));
            }
        };
        let choice = if decision.approved {
            if decision.allow_for_session {
                "acceptForSession"
            } else {
                "accept"
            }
        } else {
            "decline"
        };
        write_json_line(
            &self.stdin,
            &json!({ "id": raw_id, "result": { "decision": choice } }),
        )
        .await
    }

    async fn respond_input(&self, response: UserInputResponse) -> GatewayResult<()> {
        let cb = self
            .pending_callbacks
            .lock()
            .unwrap()
            .remove(&response.request_id);
        let Some(PendingServerCallback::UserInput(raw_id)) = cb else {
            return Err(GatewayError::Protocol(format!(
                "未找到待回答的提问请求：{}",
                response.request_id
            )));
        };
        let mut answers_obj = serde_json::Map::new();
        for (qid, vals) in response.answers {
            answers_obj.insert(qid, json!({ "answers": vals }));
        }
        write_json_line(
            &self.stdin,
            &json!({ "id": raw_id, "result": { "answers": Value::Object(answers_obj) } }),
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

// ==================== Codex Exec JSONL 批处理回退适配器 ====================

pub struct CodexExecAdapter {
    binary_path: PathBuf,
    custom_args: Vec<String>,
}

impl CodexExecAdapter {
    pub fn new(binary_path: PathBuf, custom_args: Vec<String>) -> Self {
        Self {
            binary_path,
            custom_args,
        }
    }
}

#[async_trait]
impl AgentAdapter for CodexExecAdapter {
    async fn probe(&self) -> GatewayResult<ProviderStatus> {
        Ok(ProviderStatus {
            provider_type: ProviderType::CodexCli,
            installed: self.binary_path.is_file(),
            executable_path: Some(self.binary_path.to_string_lossy().to_string()),
            version: None,
            detail: "codex exec --json batch fallback".into(),
            healthy: self.binary_path.is_file(),
        })
    }

    async fn capabilities(&self) -> GatewayResult<AgentCapabilities> {
        Ok(capabilities_for(ProviderType::CodexCli, false))
    }

    async fn open_session(
        &self,
        request: SessionOpenRequest,
    ) -> GatewayResult<Box<dyn AgentSession>> {
        Ok(Box::new(CodexExecSession::new(
            self.binary_path.clone(),
            self.custom_args.clone(),
            request,
            None,
        )?))
    }

    async fn resume_session(
        &self,
        request: SessionResumeRequest,
    ) -> GatewayResult<Box<dyn AgentSession>> {
        Ok(Box::new(CodexExecSession::new(
            self.binary_path.clone(),
            self.custom_args.clone(),
            request.open,
            Some(request.external_session_id),
        )?))
    }
}

struct CodexExecSession {
    binary_path: PathBuf,
    custom_args: Vec<String>,
    req: SessionOpenRequest,
    thread_id: Arc<StdMutex<Option<String>>>,
    turn_counter: AtomicU64,
    ev_tx: mpsc::Sender<SessionEvent>,
    ev_rx: Option<EventStream>,
    supervisor: Arc<ProcessGroupSupervisor>,
}

impl CodexExecSession {
    fn new(
        binary_path: PathBuf,
        custom_args: Vec<String>,
        req: SessionOpenRequest,
        existing_thread: Option<String>,
    ) -> GatewayResult<Self> {
        let supervisor = Arc::new(
            ProcessGroupSupervisor::new(
                &req.app_paths.cache_dir,
                &format!("codex-exec-{}", req.task_id),
            )
            .map_err(|e| GatewayError::Other(e.to_string()))?,
        );
        let (ev_tx, ev_rx) = mpsc::channel(256);
        Ok(Self {
            binary_path,
            custom_args,
            req,
            thread_id: Arc::new(StdMutex::new(existing_thread)),
            turn_counter: AtomicU64::new(1),
            ev_tx,
            ev_rx: Some(ev_rx),
            supervisor,
        })
    }
}

#[async_trait]
impl AgentSession for CodexExecSession {
    fn external_session_id(&self) -> Option<String> {
        self.thread_id.lock().unwrap().clone()
    }

    async fn start_turn(&self, turn: TurnRequest) -> GatewayResult<TurnId> {
        let seq = self.turn_counter.fetch_add(1, Ordering::Relaxed);
        let turn_id = format!("exec-turn-{seq}");
        let prompt = format_prompt_with_annotations(&turn.prompt, &turn.line_annotations);

        let mut policy = SandboxPolicy::for_workspace(
            self.req.app_paths.clone(),
            self.req.workspace_root.clone(),
        );
        policy.git_common_dir = self.req.git_common_dir.clone();
        policy.allow_network = self.req.allow_network;
        policy.read_only_workspace =
            self.req.read_only_workspace || self.req.interaction_mode == InteractionMode::Plan;
        if let Some(ref key) = self.req.api_key
            && !key.trim().is_empty()
        {
            policy
                .env_overrides
                .insert("OPENAI_API_KEY".into(), key.trim().to_string());
        }

        let mut args = vec!["exec".to_string(), "--json".to_string()];
        if let Some(ref m) = self.req.model {
            args.push("-m".into());
            args.push(m.clone());
        }
        if let Some(effort) = sanitize_effort(self.req.reasoning_effort.as_deref()) {
            args.push("-c".into());
            args.push(format!("model_reasoning_effort=\"{effort}\""));
        }
        args.extend(self.custom_args.iter().cloned());
        if let Some(existing_id) = self.thread_id.lock().unwrap().clone() {
            args.push("resume".into());
            args.push(existing_id);
        }
        args.push(prompt);

        let mut child = self
            .supervisor
            .spawn_sandboxed(&self.binary_path, &args, &policy, false)
            .map_err(|e| GatewayError::ProcessExited(e.to_string()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| GatewayError::ProcessExited("无法读取 codex exec stdout".into()))?;

        let tx = self.ev_tx.clone();
        let tid_clone = turn_id.clone();
        let thread_slot = self.thread_id.clone();
        let redactor = SecretRedactor::with_secret(self.req.api_key.as_deref());

        tokio::spawn(async move {
            let _ = tx
                .send(SessionEvent::TurnStarted {
                    turn_id: tid_clone.clone(),
                })
                .await;
            let mut lines = BufReader::new(stdout).lines();
            let mut summary = String::new();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(ev) = serde_json::from_str::<Value>(line.trim()) else {
                    continue;
                };
                match ev.get("type").and_then(Value::as_str).unwrap_or("") {
                    "thread.started" => {
                        if let Some(th) = ev.get("thread_id").and_then(Value::as_str) {
                            *thread_slot.lock().unwrap() = Some(th.to_string());
                            let _ = tx
                                .send(SessionEvent::SessionOpened {
                                    external_session_id: th.to_string(),
                                    protocol: "codex-exec-jsonl".into(),
                                })
                                .await;
                        }
                    }
                    "item.completed" => {
                        if let Some(text) = ev.pointer("/item/text").and_then(Value::as_str) {
                            let clean = redactor.redact(text);
                            summary.push_str(&clean);
                            let _ = tx
                                .send(SessionEvent::MessageDelta {
                                    turn_id: Some(tid_clone.clone()),
                                    item_id: "item".into(),
                                    stream_kind: "assistant".into(),
                                    delta: clean,
                                })
                                .await;
                        }
                    }
                    _ => {}
                }
            }
            let status = child.wait().await;
            match status {
                Ok(st) if st.success() => {
                    let _ = tx
                        .send(SessionEvent::TurnCompleted {
                            turn_id: tid_clone,
                            summary,
                        })
                        .await;
                }
                Ok(st) => {
                    let _ = tx
                        .send(SessionEvent::SessionFailed {
                            error: format!("codex exec 退出码异常：{:?}", st.code()),
                        })
                        .await;
                }
                Err(e) => {
                    let _ = tx
                        .send(SessionEvent::SessionFailed {
                            error: redactor.redact(&e.to_string()),
                        })
                        .await;
                }
            }
        });

        Ok(turn_id)
    }

    async fn steer_turn(&self, _turn: TurnId, _input: SteerInput) -> GatewayResult<()> {
        // AG-03：无头批处理回退显式声明不支持实时转向，由编排器自动降级为持久化 Queue
        Err(GatewayError::Unsupported("steer_turn".into()))
    }

    async fn interrupt_turn(&self, turn: TurnId) -> GatewayResult<()> {
        self.supervisor.kill_all_and_cleanup();
        let _ = self
            .ev_tx
            .send(SessionEvent::TurnInterrupted { turn_id: turn })
            .await;
        Ok(())
    }

    async fn set_modes(
        &self,
        _interaction: InteractionMode,
        _permission: PermissionMode,
    ) -> GatewayResult<()> {
        Err(GatewayError::Unsupported("set_modes".into()))
    }

    async fn respond_permission(&self, _decision: PermissionDecision) -> GatewayResult<()> {
        Err(GatewayError::Unsupported("respond_permission".into()))
    }

    async fn respond_input(&self, _response: UserInputResponse) -> GatewayResult<()> {
        Err(GatewayError::Unsupported("respond_input".into()))
    }

    fn take_events(&mut self) -> Option<EventStream> {
        self.ev_rx.take()
    }

    async fn close(&self) -> GatewayResult<()> {
        self.supervisor.kill_all_and_cleanup();
        Ok(())
    }
}

fn codex_approval_policy(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Supervised => "untrusted",
        PermissionMode::AutoEdit | PermissionMode::Auto => "on-request",
    }
}

fn rpc_id_to_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}

async fn write_json_line(stdin: &Mutex<ChildStdin>, val: &Value) -> GatewayResult<()> {
    let mut line = serde_json::to_vec(val).map_err(|e| GatewayError::Protocol(e.to_string()))?;
    line.push(b'\n');
    let mut guard = stdin.lock().await;
    guard
        .write_all(&line)
        .await
        .map_err(|e| GatewayError::ProcessExited(format!("写入 stdio 失败：{e}")))?;
    guard
        .flush()
        .await
        .map_err(|e| GatewayError::ProcessExited(format!("刷新 stdio 失败：{e}")))?;
    Ok(())
}

fn parse_codex_questions(params: &Value) -> Vec<UserQuestion> {
    params
        .get("questions")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .enumerate()
                .map(|(idx, q)| UserQuestion {
                    id: q
                        .get("id")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("q_{idx}")),
                    header: q.get("header").and_then(Value::as_str).map(str::to_string),
                    question: q
                        .get("question")
                        .and_then(Value::as_str)
                        .unwrap_or("请补充任务所需信息")
                        .to_string(),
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
                })
                .collect()
        })
        .unwrap_or_default()
}

fn sanitize_effort(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 48
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        })
        .map(str::to_string)
}

fn effort_display_label(value: &str) -> String {
    match value {
        "none" | "off" => "关闭".into(),
        "minimal" => "极低".into(),
        "low" => "低".into(),
        "medium" => "中".into(),
        "high" => "高".into(),
        "xhigh" => "极高".into(),
        "max" => "最大".into(),
        "ultra" => "超高".into(),
        "persistent" => "持久深度".into(),
        other => other.to_string(),
    }
}

struct ProbeTempDir(PathBuf);

impl Drop for ProbeTempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 通过 `codex app-server` 的 `model/list` RPC 无副作用探测可用模型与思考深度档位。
pub async fn probe_codex_models(
    binary: &Path,
    app_paths: AppPaths,
    custom_args: &[String],
    api_key: Option<&str>,
    profile_id: Option<String>,
) -> GatewayResult<ProviderModelCatalog> {
    let probe_id = format!("probe-{}", uuid::Uuid::new_v4().simple());
    let probe_dir = app_paths.cache_dir.join("model-probes").join(&probe_id);
    std::fs::create_dir_all(&probe_dir).map_err(|e| GatewayError::Other(e.to_string()))?;
    let _cleanup = ProbeTempDir(probe_dir.clone());

    let supervisor = Arc::new(
        ProcessGroupSupervisor::new(&app_paths.cache_dir, &format!("codex-{probe_id}"))
            .map_err(|e| GatewayError::Other(e.to_string()))?,
    );
    let mut policy = SandboxPolicy::for_workspace(app_paths, probe_dir);
    policy.allow_network = true;
    policy.read_only_workspace = true;
    if let Some(home) = dirs::home_dir() {
        let codex_dir = home.join(".codex");
        if codex_dir.exists() {
            policy.extra_write_paths.push(codex_dir);
        }
    }
    if let Some(key) = api_key.map(str::trim).filter(|k| !k.is_empty()) {
        policy
            .env_overrides
            .insert("OPENAI_API_KEY".into(), key.to_string());
    }

    let mut args = vec![
        "app-server".to_string(),
        "--listen".to_string(),
        "stdio://".to_string(),
    ];
    args.extend(custom_args.iter().cloned());

    let mut child = supervisor
        .spawn_sandboxed(binary, &args, &policy, true)
        .map_err(|e| GatewayError::ProcessExited(e.to_string()))?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| GatewayError::ProcessExited("无法获取 codex app-server stdin".into()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| GatewayError::ProcessExited("无法获取 codex app-server stdout".into()))?;

    let stdin_arc = Arc::new(Mutex::new(stdin));
    let redactor = SecretRedactor::with_secret(api_key);
    let mut lines = BufReader::new(stdout).lines();

    async fn rpc_wait(
        stdin: &Arc<Mutex<ChildStdin>>,
        lines: &mut tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
        redactor: &SecretRedactor,
        id: u64,
        method: &str,
        params: Value,
    ) -> GatewayResult<Value> {
        write_json_line(
            stdin,
            &json!({ "id": id, "method": method, "params": params }),
        )
        .await?;
        let id_str = id.to_string();
        let fut = async {
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(frame) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                if frame.get("method").and_then(Value::as_str).is_some() {
                    continue;
                }
                if frame.get("id").map(rpc_id_to_string).as_deref() == Some(id_str.as_str()) {
                    if let Some(err) = frame.get("error").filter(|v| !v.is_null()) {
                        let msg = err
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("Codex model/list 失败");
                        return Err(GatewayError::Protocol(redactor.redact(msg)));
                    }
                    return Ok(frame.get("result").cloned().unwrap_or(Value::Null));
                }
            }
            Err(GatewayError::ProcessExited(format!(
                "等待 codex `{method}` 响应时进程退出"
            )))
        };
        tokio::time::timeout(Duration::from_secs(12), fut)
            .await
            .map_err(|_| GatewayError::Protocol(format!("调用 codex `{method}` 超时")))?
    }

    let res: GatewayResult<ProviderModelCatalog> = async {
        rpc_wait(
            &stdin_arc,
            &mut lines,
            &redactor,
            1,
            "initialize",
            json!({
                "clientInfo": {
                    "name": "seevon-probe",
                    "title": "Seevon",
                    "version": env!("CARGO_PKG_VERSION"),
                },
                "capabilities": null
            }),
        )
        .await?;
        write_json_line(&stdin_arc, &json!({ "method": "initialized" })).await?;

        let mut models = Vec::new();
        let mut cursor: Option<String> = None;
        let mut next_id = 2u64;
        for _ in 0..5 {
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let page = rpc_wait(
                &stdin_arc,
                &mut lines,
                &redactor,
                next_id,
                "model/list",
                params,
            )
            .await?;
            next_id += 1;
            if let Some(arr) = page.get("data").and_then(Value::as_array) {
                for item in arr {
                    if item.get("hidden").and_then(Value::as_bool) == Some(true) {
                        continue;
                    }
                    let id = item
                        .get("model")
                        .or_else(|| item.get("id"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    let Some(id) = id else { continue };
                    let label = item
                        .get("displayName")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&id)
                        .to_string();
                    let description = item
                        .get("description")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|s| redactor.redact(s));
                    let is_default = item
                        .get("isDefault")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let default_reasoning_effort = item
                        .get("defaultReasoningEffort")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    let supported_reasoning_efforts = item
                        .get("supportedReasoningEfforts")
                        .and_then(Value::as_array)
                        .map(|efforts| {
                            efforts
                                .iter()
                                .filter_map(|e| {
                                    let val = e
                                        .get("reasoningEffort")
                                        .and_then(Value::as_str)
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())?;
                                    Some(ReasoningEffortOption {
                                        value: val.to_string(),
                                        label: effort_display_label(val),
                                        description: e
                                            .get("description")
                                            .and_then(Value::as_str)
                                            .map(str::trim)
                                            .filter(|s| !s.is_empty())
                                            .map(|s| redactor.redact(s)),
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    if !models.iter().any(|m: &ProviderModelOption| m.id == id) {
                        models.push(ProviderModelOption {
                            id,
                            label,
                            description,
                            group: None,
                            is_default,
                            default_reasoning_effort,
                            supported_reasoning_efforts,
                        });
                    }
                }
            }
            cursor = page
                .get("nextCursor")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            if cursor.is_none() {
                break;
            }
        }

        let current_model = models
            .iter()
            .find(|m| m.is_default)
            .map(|m| m.id.clone());
        let current_reasoning_effort = models
            .iter()
            .find(|m| m.is_default)
            .and_then(|m| m.default_reasoning_effort.clone());

        Ok(ProviderModelCatalog {
            provider_type: ProviderType::CodexCli,
            profile_id,
            source: if models.is_empty() {
                "unavailable".into()
            } else {
                "dynamic".into()
            },
            models,
            reasoning_efforts: Vec::new(),
            current_model,
            current_reasoning_effort,
            fetched_at: chrono::Utc::now().timestamp_millis(),
            message: None,
        })
    }
    .await;

    let _ = child.kill().await;
    drop(supervisor);
    res
}
