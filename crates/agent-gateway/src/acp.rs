//! 标准全双工 Agent Client Protocol（ACP JSON-RPC 2.0 over stdio）适配器（PRD D-09 / §7.2 / AG-05）：
//! - 统一接入 Antigravity（`agy acp --stdio`）、Gemini CLI、OpenCode 与任意 ACP 兼容 Agent；
//! - 并发处理 `session/prompt` 长请求、`session/update` 流式增量通知、`session/request_permission` 反向权限审批及受工作区沙箱严格限制的 `fs/read_text_file` / `fs/write_text_file`；
//! - 支持 `session/load` 会话恢复、`session/cancel` 单轮中断与 `session/set_mode` 模式切换。

mod dsh;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use async_trait::async_trait;
use seevon_core::AppPaths;
use seevon_domain::{InteractionMode, PermissionMode, ProposedPlan, ProviderType};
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

const ACP_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);

pub struct AcpAdapter {
    provider_type: ProviderType,
    binary_path: PathBuf,
    custom_args: Vec<String>,
}

impl AcpAdapter {
    pub fn new(
        provider_type: ProviderType,
        binary_path: PathBuf,
        custom_args: Vec<String>,
    ) -> Self {
        Self {
            provider_type,
            binary_path,
            custom_args,
        }
    }

    fn default_acp_subcommand_args(&self) -> Vec<String> {
        if !self.custom_args.is_empty() {
            return self.custom_args.clone();
        }
        match self.provider_type {
            ProviderType::Antigravity => vec!["acp".into(), "--stdio".into()],
            ProviderType::GeminiCli => vec!["--experimental-acp".into()],
            ProviderType::OpenCode => vec!["acp".into()],
            ProviderType::DeepseekHarness => vec!["--profile".into(), "acp".into()],
            _ => Vec::new(),
        }
    }
}

#[async_trait]
impl AgentAdapter for AcpAdapter {
    async fn probe(&self) -> GatewayResult<ProviderStatus> {
        Ok(ProviderStatus {
            provider_type: self.provider_type,
            installed: self.binary_path.is_file(),
            executable_path: Some(self.binary_path.to_string_lossy().to_string()),
            version: None,
            detail: "ACP JSON-RPC 2.0 over stdio".into(),
            healthy: self.binary_path.is_file(),
        })
    }

    async fn capabilities(&self) -> GatewayResult<AgentCapabilities> {
        Ok(capabilities_for(self.provider_type, false))
    }

    async fn open_session(
        &self,
        request: SessionOpenRequest,
    ) -> GatewayResult<Box<dyn AgentSession>> {
        let args = self.default_acp_subcommand_args();
        let (sess, _settings) =
            AcpSession::spawn(self.provider_type, &self.binary_path, &args, request, None).await?;
        Ok(Box::new(sess))
    }

    async fn resume_session(
        &self,
        request: SessionResumeRequest,
    ) -> GatewayResult<Box<dyn AgentSession>> {
        let args = self.default_acp_subcommand_args();
        let (sess, _settings) = AcpSession::spawn(
            self.provider_type,
            &self.binary_path,
            &args,
            request.open,
            Some(request.external_session_id),
        )
        .await?;
        Ok(Box::new(sess))
    }
}

struct PendingAcpPermission {
    raw_id: Value,
    allow_once_option: String,
    allow_always_option: String,
    reject_option: String,
    tool_kind: String,
}

#[derive(Default)]
struct CachedAcpToolCall {
    kind: Option<String>,
    title: Option<String>,
    raw_input: Option<Value>,
    locations: Option<Value>,
}

type PendingRpc = Arc<StdMutex<HashMap<String, oneshot::Sender<Result<Value, String>>>>>;

struct RpcGuard(PendingRpc, String);
impl Drop for RpcGuard {
    fn drop(&mut self) {
        self.0.lock().unwrap().remove(&self.1);
    }
}

struct AcpSession {
    gate: crate::permissions::ToolGate,
    session_id: String,
    stdin: Arc<Mutex<ChildStdin>>,
    next_id: AtomicU64,
    turn_counter: AtomicU64,
    pending_rpc: PendingRpc,
    pending_perms: Arc<StdMutex<HashMap<String, PendingAcpPermission>>>,
    session_allowed_tools: Arc<StdMutex<std::collections::HashSet<String>>>,
    active_turn: Arc<StdMutex<Option<String>>>,
    turn_accumulated: Arc<StdMutex<String>>,
    ev_tx: mpsc::Sender<SessionEvent>,
    events_rx: Option<EventStream>,
    redactor: Arc<SecretRedactor>,
    _child: Mutex<Child>,
    supervisor: Arc<ProcessGroupSupervisor>,
}

impl AcpSession {
    async fn spawn(
        provider: ProviderType,
        binary: &Path,
        base_args: &[String],
        req: SessionOpenRequest,
        load_session_id: Option<String>,
    ) -> GatewayResult<(Self, Value)> {
        let supervisor = Arc::new(
            ProcessGroupSupervisor::new(&req.app_paths.cache_dir, &format!("acp-{}", req.task_id))
                .map_err(|e| GatewayError::Other(e.to_string()))?,
        );
        let mut policy =
            SandboxPolicy::for_workspace(req.app_paths.clone(), req.workspace_root.clone());
        policy.git_common_dir = req.git_common_dir.clone();
        policy.allow_network = req.allow_network;
        let read_only = req.read_only_workspace || req.interaction_mode == InteractionMode::Plan;
        policy.read_only_workspace = read_only;

        if let Some(home) = dirs::home_dir() {
            for rel in [
                ".gemini",
                ".config/opencode",
                ".local/share/opencode",
                ".dsh",
            ] {
                let d = home.join(rel);
                if d.exists() {
                    policy.extra_write_paths.push(d);
                }
            }
        }
        if let Some(ref key) = req.api_key
            && !key.trim().is_empty()
        {
            let env_name = match provider {
                ProviderType::GeminiCli | ProviderType::Antigravity => "GEMINI_API_KEY",
                ProviderType::DeepseekHarness => "DEEPSEEK_API_KEY",
                _ => "OPENAI_API_KEY",
            };
            policy
                .env_overrides
                .insert(env_name.into(), key.trim().to_string());
        }

        let mut args = base_args.to_vec();
        args.extend(req.extra_args.iter().cloned());

        if provider == ProviderType::DeepseekHarness
            && let Some(home) = dirs::home_dir()
        {
            dsh::append_desktop_patch(
                &home.join(".dsh/profiles"),
                supervisor.external_tmpdir(),
                &mut args,
                policy.env_overrides.contains_key("DEEPSEEK_API_KEY"),
            )?;
        }

        let mut child = supervisor
            .spawn_sandboxed(binary, &args, &policy, true)
            .map_err(|e| GatewayError::ProcessExited(e.to_string()))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| GatewayError::ProcessExited("无法获取 ACP Agent stdin".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| GatewayError::ProcessExited("无法获取 ACP Agent stdout".into()))?;

        let stdin_arc = Arc::new(Mutex::new(stdin));
        let pending_rpc: PendingRpc = Arc::new(StdMutex::new(HashMap::new()));
        let pending_perms: Arc<StdMutex<HashMap<String, PendingAcpPermission>>> =
            Arc::new(StdMutex::new(HashMap::new()));
        let session_allowed_tools: Arc<StdMutex<std::collections::HashSet<String>>> =
            Arc::new(StdMutex::new(std::collections::HashSet::new()));
        let active_turn: Arc<StdMutex<Option<String>>> = Arc::new(StdMutex::new(None));
        let turn_accumulated = Arc::new(StdMutex::new(String::new()));
        let redactor = Arc::new(SecretRedactor::with_secret(req.api_key.as_deref()));
        let (ev_tx, ev_rx) = mpsc::channel::<SessionEvent>(512);

        let reader_stdin = stdin_arc.clone();
        let reader_rpc = pending_rpc.clone();
        let reader_perms = pending_perms.clone();
        let reader_session_grants = session_allowed_tools.clone();
        let reader_turn = active_turn.clone();
        let reader_acc = turn_accumulated.clone();
        let reader_ev = ev_tx.clone();
        let reader_redactor = redactor.clone();
        let ws_root = req.workspace_root.clone();
        let gate = crate::permissions::ToolGate::new(&req);
        let reader_gate = gate.clone();

        tokio::spawn(async move {
            let mut tools = HashMap::<String, CachedAcpToolCall>::new();
            let mut file_encodings = HashMap::<PathBuf, seevon_execution::TextEncoding>::new();
            let mut lines = BufReader::new(stdout).lines();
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

                // 1. Response to client request
                if has_id && !has_method {
                    let key = id_str(&frame["id"]);
                    if let Some(waiter) = reader_rpc.lock().unwrap().remove(&key) {
                        if let Some(err) = frame.get("error").filter(|v| !v.is_null()) {
                            let msg = err
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("ACP JSON-RPC error");
                            let _ = waiter.send(Err(reader_redactor.redact(msg)));
                        } else {
                            let _ = waiter
                                .send(Ok(frame.get("result").cloned().unwrap_or(Value::Null)));
                        }
                    }
                    continue;
                }

                // 2. Agent-to-Client Reverse Request (`session/request_permission`, `fs/*`)
                if has_id && let Some(method) = frame.get("method").and_then(Value::as_str) {
                    let raw_id = frame["id"].clone();
                    let req_key = id_str(&raw_id);
                    let params = frame.get("params").cloned().unwrap_or(Value::Null);
                    match method {
                        "session/request_permission" => {
                            let (allow_once, allow_always, reject_opt) =
                                extract_acp_permission_options(&params);
                            let mut merged_tool_call = params
                                .get("toolCall")
                                .filter(|v| v.is_object())
                                .cloned()
                                .unwrap_or_else(|| json!({}));
                            if let Some(tc_id) = merged_tool_call
                                .get("toolCallId")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                                && let Some(cached) = tools.get(tc_id)
                                && let Some(obj) = merged_tool_call.as_object_mut()
                            {
                                if obj.get("kind").and_then(Value::as_str).is_none()
                                    && let Some(ref k) = cached.kind
                                {
                                    obj.insert("kind".into(), json!(k));
                                }
                                if obj.get("title").and_then(Value::as_str).is_none()
                                    && let Some(ref t) = cached.title
                                {
                                    obj.insert("title".into(), json!(t));
                                }
                                if !obj.get("rawInput").is_some_and(Value::is_object)
                                    && let Some(ref ri) = cached.raw_input
                                {
                                    obj.insert("rawInput".into(), ri.clone());
                                }
                                if !obj.get("locations").is_some_and(Value::is_array)
                                    && let Some(ref locs) = cached.locations
                                {
                                    obj.insert("locations".into(), locs.clone());
                                }
                            }
                            let title = merged_tool_call
                                .get("title")
                                .or_else(|| params.get("title"))
                                .and_then(Value::as_str)
                                .filter(|s| !s.trim().is_empty())
                                .unwrap_or("ACP 工具权限确认");
                            let raw_kind = merged_tool_call
                                .get("kind")
                                .and_then(Value::as_str)
                                .unwrap_or("tool");
                            let kind = infer_acp_tool_kind(raw_kind, &merged_tool_call);
                            let mut enriched_params = params.clone();
                            if let Some(obj) = enriched_params.as_object_mut() {
                                obj.insert("toolCall".into(), merged_tool_call.clone());
                            }

                            let once_offered =
                                params["options"].as_array().is_some_and(|options| {
                                    options.iter().any(|o| {
                                        o["kind"] == "allow_once"
                                            && o["optionId"] == allow_once
                                            && !allow_once.is_empty()
                                    })
                                });
                            let sandboxed_auto =
                                reader_gate.allows_session_grant(kind, &merged_tool_call);
                            let session_granted = reader_session_grants
                                .lock()
                                .unwrap()
                                .contains(kind)
                                && sandboxed_auto;
                            if once_offered
                                && merged_tool_call["rawInput"].is_object()
                                && (reader_gate.allows(kind, &merged_tool_call)
                                    || sandboxed_auto
                                    || session_granted)
                            {
                                let _ = write_acp_line(
                                    &reader_stdin,
                                    &json!({
                                        "jsonrpc": "2.0",
                                        "id": raw_id,
                                        "result": {
                                            "outcome": {
                                                "outcome": "selected",
                                                "optionId": allow_once,
                                            }
                                        }
                                    }),
                                )
                                .await;
                            } else {
                                reader_perms.lock().unwrap().insert(
                                    req_key.clone(),
                                    PendingAcpPermission {
                                        raw_id,
                                        allow_once_option: allow_once,
                                        allow_always_option: allow_always,
                                        reject_option: reject_opt,
                                        tool_kind: kind.to_string(),
                                    },
                                );
                                let _ = reader_ev
                                    .send(SessionEvent::PermissionRequested {
                                        request_id: req_key,
                                        tool_name: kind.to_string(),
                                        summary: reader_redactor.redact(title),
                                        raw_params: enriched_params,
                                    })
                                    .await;
                            }
                        }
                        "fs/read_text_file" => {
                            let path_str = params
                                .get("path")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            match resolve_jailed_workspace_path(&ws_root, path_str, false) {
                                Ok(full_path) => match tokio::fs::read(&full_path).await {
                                    Ok(bytes) => {
                                        if let Some((content, enc)) =
                                            seevon_execution::decode_source_text(&bytes)
                                        {
                                            if file_encodings.len() < 1024 {
                                                file_encodings.insert(full_path, enc);
                                            }
                                            let _ = write_acp_line(
                                                &reader_stdin,
                                                &json!({
                                                    "jsonrpc": "2.0",
                                                    "id": raw_id,
                                                    "result": { "content": content }
                                                }),
                                            )
                                            .await;
                                        } else {
                                            let _ = write_acp_error(
                                                &reader_stdin,
                                                raw_id,
                                                -32001,
                                                "文件为二进制或不支持的文本编码",
                                            )
                                            .await;
                                        }
                                    }
                                    Err(e) => {
                                        let _ = write_acp_error(
                                            &reader_stdin,
                                            raw_id,
                                            -32001,
                                            &e.to_string(),
                                        )
                                        .await;
                                    }
                                },
                                Err(msg) => {
                                    let _ =
                                        write_acp_error(&reader_stdin, raw_id, -32002, &msg).await;
                                }
                            }
                        }
                        "fs/write_text_file" => {
                            if read_only || reader_gate.modes().0 == InteractionMode::Plan {
                                let _ = write_acp_error(
                                    &reader_stdin,
                                    raw_id,
                                    -32003,
                                    "当前处于只读模式，禁止写入工作区文件",
                                )
                                .await;
                                continue;
                            }
                            let path_str = params
                                .get("path")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            let content = params
                                .get("content")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            match resolve_jailed_workspace_path(&ws_root, path_str, true) {
                                Ok(full_path) => {
                                    if let Some(parent) = full_path.parent() {
                                        let _ = tokio::fs::create_dir_all(parent).await;
                                    }
                                    let enc = if let Some(&known) = file_encodings.get(&full_path) {
                                        known
                                    } else if let Ok(existing) = tokio::fs::read(&full_path).await
                                        && let Some((_, detected)) =
                                            seevon_execution::decode_source_text(&existing)
                                    {
                                        if file_encodings.len() < 1024 {
                                            file_encodings.insert(full_path.clone(), detected);
                                        }
                                        detected
                                    } else {
                                        seevon_execution::TextEncoding::Utf8
                                    };
                                    let encoded =
                                        seevon_execution::encode_source_text(content, enc);
                                    match tokio::fs::write(&full_path, encoded).await {
                                        Ok(()) => {
                                            let _ = write_acp_line(
                                                &reader_stdin,
                                                &json!({
                                                    "jsonrpc": "2.0",
                                                    "id": raw_id,
                                                    "result": null
                                                }),
                                            )
                                            .await;
                                        }
                                        Err(e) => {
                                            let _ = write_acp_error(
                                                &reader_stdin,
                                                raw_id,
                                                -32001,
                                                &e.to_string(),
                                            )
                                            .await;
                                        }
                                    }
                                }
                                Err(msg) => {
                                    let _ =
                                        write_acp_error(&reader_stdin, raw_id, -32002, &msg).await;
                                }
                            }
                        }
                        _ => {
                            let _ = write_acp_error(
                                &reader_stdin,
                                raw_id,
                                -32601,
                                "Method not supported by Seevon ACP host",
                            )
                            .await;
                        }
                    }
                    continue;
                }

                // 3. Streaming Notification (`session/update`)
                if frame.get("method").and_then(Value::as_str) == Some("session/update") {
                    let update = frame
                        .pointer("/params/update")
                        .cloned()
                        .unwrap_or(Value::Null);
                    let cur_tid = reader_turn.lock().unwrap().clone();
                    match update
                        .get("sessionUpdate")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                    {
                        "agent_message_chunk" => {
                            if let Some(txt) =
                                update.pointer("/content/text").and_then(Value::as_str)
                                && !txt.is_empty()
                            {
                                let clean = reader_redactor.redact(txt);
                                reader_acc.lock().unwrap().push_str(&clean);
                                let _ = reader_ev
                                    .send(SessionEvent::MessageDelta {
                                        turn_id: cur_tid,
                                        item_id: "acp-msg".into(),
                                        stream_kind: "assistant".into(),
                                        delta: clean,
                                    })
                                    .await;
                            }
                        }
                        "usage_update" => {
                            let _ = reader_ev
                                .send(SessionEvent::ContextUsage {
                                    model: None,
                                    used: update["used"].as_u64(),
                                    size: update["size"].as_u64(),
                                })
                                .await;
                        }
                        "config_option_update" => {
                            if let Some(model) = acp_model(&update) {
                                let _ = reader_ev
                                    .send(SessionEvent::ContextUsage {
                                        model: Some(reader_redactor.redact(&model)),
                                        used: None,
                                        size: None,
                                    })
                                    .await;
                            }
                        }
                        "tool_call" | "tool_call_update" => {
                            let id = update["toolCallId"].as_str().unwrap_or_default();
                            let kind = update["kind"].as_str().filter(|s| {
                                matches!(
                                    *s,
                                    "read"
                                        | "edit"
                                        | "delete"
                                        | "move"
                                        | "search"
                                        | "execute"
                                        | "think"
                                        | "fetch"
                                        | "switch_mode"
                                        | "other"
                                )
                            });
                            let title_opt = update
                                .get("title")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty());
                            let raw_input_opt = update
                                .get("rawInput")
                                .filter(|v| v.is_object())
                                .cloned();
                            let locations_opt = update
                                .get("locations")
                                .filter(|v| v.is_array())
                                .cloned();
                            if matches!(update["status"].as_str(), Some("completed" | "failed")) {
                                let prior = tools.remove(id);
                                let tool = kind
                                    .or_else(|| prior.as_ref().and_then(|p| p.kind.as_deref()))
                                    .unwrap_or("other");
                                let verb = match tool {
                                    "read" => "读取文件",
                                    "edit" => "编辑文件",
                                    "delete" => "删除文件",
                                    "move" => "移动文件",
                                    "search" => "搜索代码",
                                    "execute" => "运行命令",
                                    "fetch" => "获取资料",
                                    "switch_mode" => "切换模式",
                                    "think" => "分析",
                                    "other" => "工具调用",
                                    _ => "工具调用",
                                };
                                let detail = title_opt
                                    .or_else(|| prior.as_ref().and_then(|p| p.title.as_deref()));
                                let summary = match detail {
                                    Some(d) => {
                                        let redacted = reader_redactor.redact(d);
                                        let trimmed = match redacted.char_indices().nth(120) {
                                            Some((idx, _)) => format!("{}…", &redacted[..idx]),
                                            None => redacted,
                                        };
                                        format!("{verb}：{trimmed}")
                                    }
                                    None => verb.into(),
                                };
                                let _ = reader_ev
                                    .send(SessionEvent::ToolCompleted {
                                        turn_id: cur_tid,
                                        tool_name: tool.into(),
                                        summary,
                                        ok: update["status"] == "completed",
                                    })
                                    .await;
                            } else if !id.is_empty()
                                && id.len() < 256
                                && (tools.contains_key(id) || tools.len() < 512)
                            {
                                let entry = tools.entry(id.into()).or_default();
                                if let Some(k) = kind {
                                    entry.kind = Some(k.into());
                                }
                                if let Some(t) = title_opt {
                                    entry.title = Some(t.into());
                                }
                                if let Some(ri) = raw_input_opt {
                                    entry.raw_input = Some(ri);
                                }
                                if let Some(locs) = locations_opt {
                                    entry.locations = Some(locs);
                                }
                            }
                        }
                        "plan" => {
                            let steps: Vec<String> = update
                                .get("entries")
                                .and_then(Value::as_array)
                                .map(|arr| {
                                    arr.iter()
                                        .filter_map(|e| {
                                            e.get("content")
                                                .and_then(Value::as_str)
                                                .map(str::to_string)
                                        })
                                        .collect()
                                })
                                .unwrap_or_default();
                            if !steps.is_empty() {
                                let _ = reader_ev
                                    .send(SessionEvent::PlanProposed {
                                        proposed: ProposedPlan {
                                            version: 1,
                                            summary: steps[0].clone(),
                                            steps,
                                            affected_paths: Vec::new(),
                                            acceptance_criteria: Vec::new(),
                                        },
                                    })
                                    .await;
                            }
                        }
                        _ => {}
                    }
                }
            }
            reader_rpc.lock().unwrap().clear();
        });

        let mut sess = Self {
            gate,
            session_id: String::new(),
            stdin: stdin_arc,
            next_id: AtomicU64::new(1),
            turn_counter: AtomicU64::new(1),
            pending_rpc,
            pending_perms,
            session_allowed_tools,
            active_turn,
            turn_accumulated,
            ev_tx,
            events_rx: None,
            redactor,
            _child: Mutex::new(child),
            supervisor,
        };

        // 1. ACP initialize 协议版本与能力协商
        let init_resp = sess
            .rpc_call_bounded(
                "initialize",
                json!({
                    "protocolVersion": 1,
                    "clientCapabilities": {
                        "fs": {
                            "readTextFile": true,
                            "writeTextFile": !read_only,
                        },
                        "terminal": false,
                    },
                    "clientInfo": {
                        "name": "seevon",
                        "title": "Seevon",
                        "version": env!("CARGO_PKG_VERSION"),
                    }
                }),
                ACP_HANDSHAKE_TIMEOUT,
            )
            .await?;

        // 若提供了隔离 BYOK API Key 且 Agent 声明了对应认证方法，先显式完成 ACP `authenticate`。
        let has_byok_key = req
            .api_key
            .as_deref()
            .is_some_and(|k| !k.trim().is_empty());
        if has_byok_key
            && matches!(
                provider,
                ProviderType::Antigravity | ProviderType::GeminiCli
            )
            && init_resp
                .get("authMethods")
                .and_then(Value::as_array)
                .is_some_and(|methods| {
                    methods
                        .iter()
                        .any(|m| m.get("id").and_then(Value::as_str) == Some("gemini-api-key"))
                })
        {
            sess.rpc_call_bounded(
                "authenticate",
                json!({ "methodId": "gemini-api-key" }),
                ACP_HANDSHAKE_TIMEOUT,
            )
            .await?;
        }

        // 2. 创建或恢复 ACP 会话（`session/new` / `session/load`）
        let cwd_str = req.workspace_root.to_string_lossy().to_string();
        let map_auth_err = |err: GatewayError| -> GatewayError {
            if provider == ProviderType::Antigravity
                && !has_byok_key
                && matches!(
                    SandboxPolicy::available_os_sandbox_backend(),
                    Some("macos-seatbelt")
                )
                && matches!(&err, GatewayError::Protocol(msg) if msg.contains("Authentication required"))
            {
                return GatewayError::Protocol(
                    "Antigravity 鉴权失败：macOS 安全沙箱禁止读取系统钥匙串（~/Library/Keychains），无法复用本机 OAuth 登录态；请在 Agent Profile 中配置独立的 Gemini API Key（BYOK），或切换至其他已就绪的 Agent。".into(),
                );
            }
            err
        };
        let (session_id, mut settings) = match load_session_id {
            Some(existing_sid) => {
                let settings = sess
                    .rpc_call_bounded(
                        "session/load",
                        json!({
                            "sessionId": existing_sid,
                            "cwd": cwd_str,
                            "mcpServers": [],
                        }),
                        ACP_HANDSHAKE_TIMEOUT,
                    )
                    .await
                    .map_err(map_auth_err)?;
                (existing_sid, settings)
            }
            None => {
                let res = sess
                    .rpc_call_bounded(
                        "session/new",
                        json!({
                            "cwd": cwd_str,
                            "mcpServers": [],
                        }),
                        ACP_HANDSHAKE_TIMEOUT,
                    )
                    .await
                    .map_err(map_auth_err)?;
                let sid = res
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        GatewayError::Protocol("ACP session/new 未返回 sessionId".into())
                    })?
                    .to_string();
                (sid, res)
            }
        };

        settings = apply_acp_session_preferences(
            &sess,
            &session_id,
            settings,
            req.model.as_deref(),
            req.reasoning_effort.as_deref(),
        )
        .await;

        if let Some(model) = acp_model(&settings) {
            let _ = sess
                .ev_tx
                .send(SessionEvent::ContextUsage {
                    model: Some(sess.redactor.redact(&model)),
                    used: None,
                    size: None,
                })
                .await;
        }

        let _ = sess
            .ev_tx
            .send(SessionEvent::SessionOpened {
                external_session_id: session_id.clone(),
                protocol: "acp-stdio-v1".into(),
            })
            .await;

        sess.session_id = session_id;
        sess.events_rx = Some(ev_rx);
        Ok((sess, settings))
    }

    async fn rpc_call_bounded(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> GatewayResult<Value> {
        let (rx, _guard) = self.send_rpc_request(method, params).await?;
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(Ok(v))) => Ok(v),
            Ok(Ok(Err(msg))) => Err(GatewayError::Protocol(msg)),
            Ok(Err(_)) => Err(GatewayError::ProcessExited(format!(
                "等待 ACP `{method}` 响应时进程退出"
            ))),
            Err(_) => Err(GatewayError::Protocol(format!("调用 ACP `{method}` 超时"))),
        }
    }

    async fn send_rpc_request(
        &self,
        method: &str,
        params: Value,
    ) -> GatewayResult<(oneshot::Receiver<Result<Value, String>>, RpcGuard)> {
        let id_num = self.next_id.fetch_add(1, Ordering::Relaxed);
        let id_key = id_num.to_string();
        let (tx, rx) = oneshot::channel();
        self.pending_rpc.lock().unwrap().insert(id_key.clone(), tx);

        let guard = RpcGuard(self.pending_rpc.clone(), id_key.clone());
        if let Err(e) = write_acp_line(
            &self.stdin,
            &json!({
                "jsonrpc": "2.0",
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
        Ok((rx, guard))
    }
}

#[async_trait]
impl AgentSession for AcpSession {
    fn external_session_id(&self) -> Option<String> {
        Some(self.session_id.clone())
    }

    async fn start_turn(&self, turn: TurnRequest) -> GatewayResult<TurnId> {
        let seq = self.turn_counter.fetch_add(1, Ordering::Relaxed);
        let tid = format!("acp-turn-{seq}");
        *self.active_turn.lock().unwrap() = Some(tid.clone());
        self.turn_accumulated.lock().unwrap().clear();

        let text = format_prompt_with_annotations(&turn.prompt, &turn.line_annotations);
        let (rx, guard) = self
            .send_rpc_request(
                "session/prompt",
                json!({
                    "sessionId": self.session_id,
                    "prompt": [{ "type": "text", "text": text }],
                }),
            )
            .await?;

        let tx = self.ev_tx.clone();
        let active_slot = self.active_turn.clone();
        let acc_slot = self.turn_accumulated.clone();
        let redactor = self.redactor.clone();
        let tid_clone = tid.clone();

        tokio::spawn(async move {
            let _ = tx
                .send(SessionEvent::TurnStarted {
                    turn_id: tid_clone.clone(),
                })
                .await;
            let _guard = guard;
            match rx.await {
                Ok(Ok(res)) => {
                    *active_slot.lock().unwrap() = None;
                    let stop_reason = res
                        .get("stopReason")
                        .and_then(Value::as_str)
                        .unwrap_or("end_turn");
                    let summary = std::mem::take(&mut *acc_slot.lock().unwrap());
                    if stop_reason == "cancelled" {
                        let _ = tx
                            .send(SessionEvent::TurnInterrupted { turn_id: tid_clone })
                            .await;
                    } else {
                        let _ = tx
                            .send(SessionEvent::TurnCompleted {
                                turn_id: tid_clone,
                                summary: summary.trim().to_string(),
                            })
                            .await;
                    }
                }
                Ok(Err(err)) => {
                    *active_slot.lock().unwrap() = None;
                    let _ = tx
                        .send(SessionEvent::SessionFailed {
                            error: redactor.redact(&err),
                        })
                        .await;
                }
                Err(_) => {
                    *active_slot.lock().unwrap() = None;
                    let _ = tx
                        .send(SessionEvent::SessionFailed {
                            error: "ACP 会话在轮次完成前意外断开".into(),
                        })
                        .await;
                }
            }
        });

        Ok(tid)
    }

    async fn steer_turn(&self, _turn: TurnId, _input: SteerInput) -> GatewayResult<()> {
        // 标准 ACP 1.0 在活跃 session/prompt 期间通过队列或 cancel+prompt 交互，明确返回 Unsupported 触发自动排队
        Err(GatewayError::Unsupported("steer_turn".into()))
    }

    async fn interrupt_turn(&self, _turn: TurnId) -> GatewayResult<()> {
        write_acp_line(
            &self.stdin,
            &json!({
                "jsonrpc": "2.0",
                "method": "session/cancel",
                "params": { "sessionId": self.session_id }
            }),
        )
        .await
    }

    async fn set_modes(
        &self,
        interaction: InteractionMode,
        permission: PermissionMode,
    ) -> GatewayResult<()> {
        let previous = self.gate.modes().0;
        self.gate.set_modes(interaction, permission);
        if previous == interaction {
            return Ok(());
        }
        let mode_id = match interaction {
            InteractionMode::Plan => "plan",
            InteractionMode::Build => "code",
        };
        let _ = self
            .rpc_call_bounded(
                "session/set_mode",
                json!({
                    "sessionId": self.session_id,
                    "modeId": mode_id,
                }),
                Duration::from_secs(10),
            )
            .await;
        Ok(())
    }

    async fn respond_permission(&self, decision: PermissionDecision) -> GatewayResult<()> {
        let pending = self
            .pending_perms
            .lock()
            .unwrap()
            .remove(&decision.request_id)
            .ok_or_else(|| {
                GatewayError::Protocol(format!(
                    "未找到待响应的 ACP 权限请求：{}",
                    decision.request_id
                ))
            })?;
        let chosen = if decision.approved {
            if decision.allow_for_session {
                self.session_allowed_tools
                    .lock()
                    .unwrap()
                    .insert(pending.tool_kind);
                if !pending.allow_always_option.is_empty() {
                    pending.allow_always_option
                } else {
                    pending.allow_once_option
                }
            } else {
                pending.allow_once_option
            }
        } else {
            pending.reject_option
        };
        write_acp_line(
            &self.stdin,
            &json!({
                "jsonrpc": "2.0",
                "id": pending.raw_id,
                "result": {
                    "outcome": {
                        "outcome": "selected",
                        "optionId": chosen,
                    }
                }
            }),
        )
        .await
    }

    async fn respond_input(&self, _response: UserInputResponse) -> GatewayResult<()> {
        Err(GatewayError::Unsupported("respond_input".into()))
    }

    fn take_events(&mut self) -> Option<EventStream> {
        self.events_rx.take()
    }

    async fn close(&self) -> GatewayResult<()> {
        self.supervisor.kill_all_and_cleanup();
        Ok(())
    }
}

fn infer_acp_tool_kind<'a>(kind: &'a str, tool_call: &Value) -> &'a str {
    if !matches!(kind, "other" | "tool" | "") {
        return kind;
    }
    let Some(raw) = tool_call.get("rawInput").and_then(Value::as_object) else {
        return kind;
    };
    if raw.contains_key("command") {
        return "execute";
    }
    if raw.contains_key("content")
        || raw.contains_key("old_string")
        || raw.contains_key("new_string")
    {
        return "edit";
    }
    if raw.contains_key("pattern") || raw.contains_key("query") {
        return "search";
    }
    if raw.contains_key("file_path")
        || raw.contains_key("filePath")
        || raw.contains_key("path")
        || raw.contains_key("target_file")
        || raw.contains_key("targetFile")
    {
        return "read";
    }
    kind
}

fn extract_acp_permission_options(params: &Value) -> (String, String, String) {
    let mut allow_once = "allow_once".to_string();
    let mut allow_always = "allow_always".to_string();
    let mut reject = "reject_once".to_string();

    if let Some(opts) = params.get("options").and_then(Value::as_array) {
        for opt in opts {
            let Some(oid) = opt.get("optionId").and_then(Value::as_str) else {
                continue;
            };
            match opt.get("kind").and_then(Value::as_str).unwrap_or("") {
                "allow_once" => allow_once = oid.to_string(),
                "allow_always" => allow_always = oid.to_string(),
                "reject_once" | "reject_always" => reject = oid.to_string(),
                _ => {}
            }
        }
    }
    (allow_once, allow_always, reject)
}

/// 将 ACP 反向文件读写路径严格限制在 `workspace_root` 内，拦截绝对越界、`..` 穿越、`.git/hooks` 与符号链接逃逸。
pub fn resolve_jailed_workspace_path(
    workspace_root: &Path,
    requested: &str,
    for_write: bool,
) -> Result<PathBuf, String> {
    let canon_root =
        std::fs::canonicalize(workspace_root).map_err(|e| format!("工作区根目录不可用：{e}"))?;
    let raw = Path::new(requested);
    let candidate = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        canon_root.join(raw)
    };

    // 校验词法段不得包含 `..` 或指向 `.git/hooks` / `.git/config`
    let mut normalized = PathBuf::new();
    for comp in candidate.components() {
        match comp {
            std::path::Component::ParentDir => {
                return Err("拒绝包含 `..` 的越界路径访问".into());
            }
            other => normalized.push(other),
        }
    }
    if !normalized.starts_with(&canon_root) {
        return Err(format!("路径超出当前任务授权工作区范围：{requested}"));
    }

    let rel = normalized.strip_prefix(&canon_root).unwrap_or(&normalized);
    let rel_s = rel.to_string_lossy().replace('\\', "/");
    if for_write
        && (rel_s == ".git/config"
            || rel_s.starts_with(".git/hooks")
            || rel_s.starts_with(".seevon/context"))
    {
        return Err(format!("禁止写入受保护元数据路径：{rel_s}"));
    }

    if normalized.exists() {
        let canon_target =
            std::fs::canonicalize(&normalized).map_err(|e| format!("无法解析目标路径：{e}"))?;
        if !canon_target.starts_with(&canon_root) {
            return Err("拦截通过符号链接逃逸出工作区的访问".into());
        }
        return Ok(canon_target);
    } else if let Some(parent) = normalized.parent()
        && parent.exists()
    {
        let canon_parent =
            std::fs::canonicalize(parent).map_err(|e| format!("无法解析父目录：{e}"))?;
        if !canon_parent.starts_with(&canon_root) {
            return Err("拦截通过父目录符号链接逃逸出工作区的写入".into());
        }
    }

    Ok(normalized)
}

fn acp_model(settings: &Value) -> Option<String> {
    let current = settings["configOptions"]
        .as_array()
        .and_then(|opts| {
            opts.iter()
                .find(|o| o["category"] == "model" || o["id"] == "model")
        })
        .and_then(|o| o["currentValue"].as_str())
        .or_else(|| settings.pointer("/models/currentModelId")?.as_str())?;
    let name = serde_json::from_str::<(String, String)>(current)
        .map(|(_, m)| m)
        .unwrap_or_else(|_| current.into());
    (!name.is_empty()
        && name.len() <= 160
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || "-_./:".contains(c)))
    .then_some(name)
}

fn id_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}

async fn write_acp_error(
    stdin: &Mutex<ChildStdin>,
    id: Value,
    code: i64,
    message: &str,
) -> GatewayResult<()> {
    write_acp_line(
        stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": message }
        }),
    )
    .await
}

async fn write_acp_line(stdin: &Mutex<ChildStdin>, val: &Value) -> GatewayResult<()> {
    let mut line = serde_json::to_vec(val).map_err(|e| GatewayError::Protocol(e.to_string()))?;
    line.push(b'\n');
    let mut guard = stdin.lock().await;
    guard
        .write_all(&line)
        .await
        .map_err(|e| GatewayError::ProcessExited(format!("写入 ACP stdio 失败：{e}")))?;
    guard
        .flush()
        .await
        .map_err(|e| GatewayError::ProcessExited(format!("刷新 ACP stdio 失败：{e}")))?;
    Ok(())
}

#[test]
fn cancelled_request_removes_waiter() {
    let pending = PendingRpc::default();
    let (tx, _rx) = oneshot::channel();
    pending.lock().unwrap().insert("42".into(), tx);
    drop(RpcGuard(pending.clone(), "42".into()));
    assert!(pending.lock().unwrap().is_empty());
}

fn unwrap_acp_model_tuple(raw: &str) -> Option<String> {
    serde_json::from_str::<(String, String)>(raw)
        .ok()
        .map(|(_, m)| m)
        .filter(|s| !s.trim().is_empty())
}

struct RawAcpSelectOption {
    value: String,
    name: String,
    description: Option<String>,
    group: Option<String>,
}

fn flatten_acp_select_options(opt: &Value) -> Vec<RawAcpSelectOption> {
    let Some(arr) = opt.get("options").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        if let Some(nested) = item.get("options").and_then(Value::as_array) {
            let group = item
                .get("name")
                .or_else(|| item.get("group"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            for child in nested {
                if let Some(value) = child
                    .get("value")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let name = child
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(value)
                        .to_string();
                    let description = child
                        .get("description")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    out.push(RawAcpSelectOption {
                        value: value.to_string(),
                        name,
                        description,
                        group: group.clone(),
                    });
                }
            }
        } else if let Some(value) = item
            .get("value")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(value)
                .to_string();
            let description = item
                .get("description")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            out.push(RawAcpSelectOption {
                value: value.to_string(),
                name,
                description,
                group: None,
            });
        }
    }
    out
}

fn find_acp_model_option(settings: &Value) -> Option<&Value> {
    settings
        .get("configOptions")
        .and_then(Value::as_array)?
        .iter()
        .find(|o| o["category"] == "model" || o["id"] == "model")
}

fn find_acp_effort_option(settings: &Value) -> Option<&Value> {
    settings
        .get("configOptions")
        .and_then(Value::as_array)?
        .iter()
        .find(|o| {
            matches!(
                o.get("category").and_then(Value::as_str),
                Some("thought_level" | "reasoning_effort")
            ) || matches!(
                o.get("id").and_then(Value::as_str),
                Some("reasoning_effort" | "thought_level" | "thinking")
            )
        })
}

fn resolve_acp_option_value(opt: &Value, requested: &str, allow_tuple_unwrap: bool) -> String {
    let trimmed = requested.trim();
    let choices = flatten_acp_select_options(opt);
    if let Some(exact) = choices.iter().find(|c| c.value == trimmed) {
        return exact.value.clone();
    }
    if allow_tuple_unwrap
        && let Some(by_tuple) = choices.iter().find(|c| {
            unwrap_acp_model_tuple(&c.value)
                .as_deref()
                .is_some_and(|m| m.eq_ignore_ascii_case(trimmed))
        })
    {
        return by_tuple.value.clone();
    }
    if let Some(by_ci_value) = choices
        .iter()
        .find(|c| c.value.eq_ignore_ascii_case(trimmed))
    {
        return by_ci_value.value.clone();
    }
    if let Some(by_name) = choices
        .iter()
        .find(|c| c.name.eq_ignore_ascii_case(trimmed))
    {
        return by_name.value.clone();
    }
    trimmed.to_string()
}

fn merge_acp_settings(mut base: Value, update: Value) -> Value {
    if let Some(opts) = update.get("configOptions").filter(|v| v.is_array()) {
        base["configOptions"] = opts.clone();
    }
    if let Some(models) = update.get("models").filter(|v| v.is_object()) {
        base["models"] = models.clone();
    }
    base
}

async fn apply_acp_session_preferences(
    sess: &AcpSession,
    session_id: &str,
    mut settings: Value,
    requested_model: Option<&str>,
    requested_effort: Option<&str>,
) -> Value {
    if let Some(model_req) = requested_model.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(opt) = find_acp_model_option(&settings).cloned() {
            let config_id = opt
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("model")
                .to_string();
            let resolved = resolve_acp_option_value(&opt, model_req, true);
            let current = opt.get("currentValue").and_then(Value::as_str);
            if current != Some(resolved.as_str()) {
                match sess
                    .rpc_call_bounded(
                        "session/set_config_option",
                        json!({
                            "sessionId": session_id,
                            "configId": config_id,
                            "value": resolved,
                        }),
                        ACP_HANDSHAKE_TIMEOUT,
                    )
                    .await
                {
                    Ok(resp) => {
                        settings = merge_acp_settings(settings, resp);
                    }
                    Err(err) => {
                        let _ = sess
                            .ev_tx
                            .send(SessionEvent::ToolCompleted {
                                turn_id: None,
                                tool_name: "acp_config".into(),
                                summary: sess.redactor.redact(&format!(
                                    "未能切换 ACP 模型至 `{model_req}`，已沿用会话默认模型：{err}"
                                )),
                                ok: false,
                            })
                            .await;
                    }
                }
            }
        } else if settings.get("models").is_some() {
            let current = settings
                .pointer("/models/currentModelId")
                .and_then(Value::as_str)
                .map(str::to_string);
            if current.as_deref() != Some(model_req) {
                match sess
                    .rpc_call_bounded(
                        "session/set_model",
                        json!({
                            "sessionId": session_id,
                            "modelId": model_req,
                        }),
                        ACP_HANDSHAKE_TIMEOUT,
                    )
                    .await
                {
                    Ok(resp) => {
                        settings = merge_acp_settings(settings, resp);
                        if settings.pointer("/models/currentModelId").is_none()
                            || settings.pointer("/models/currentModelId").and_then(Value::as_str)
                                == current.as_deref()
                        {
                            settings["models"]["currentModelId"] = json!(model_req);
                        }
                    }
                    Err(err) => {
                        let _ = sess
                            .ev_tx
                            .send(SessionEvent::ToolCompleted {
                                turn_id: None,
                                tool_name: "acp_config".into(),
                                summary: sess.redactor.redact(&format!(
                                    "未能切换 ACP 模型至 `{model_req}`，已沿用会话默认模型：{err}"
                                )),
                                ok: false,
                            })
                            .await;
                    }
                }
            }
        }
    }

    if let Some(effort_req) = requested_effort.map(str::trim).filter(|s| !s.is_empty())
        && let Some(opt) = find_acp_effort_option(&settings).cloned()
    {
        let config_id = opt
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("reasoning_effort")
            .to_string();
        let resolved = resolve_acp_option_value(&opt, effort_req, false);
        let current = opt.get("currentValue").and_then(Value::as_str);
        if current != Some(resolved.as_str()) {
            match sess
                .rpc_call_bounded(
                    "session/set_config_option",
                    json!({
                        "sessionId": session_id,
                        "configId": config_id,
                        "value": resolved,
                    }),
                    ACP_HANDSHAKE_TIMEOUT,
                )
                .await
            {
                Ok(resp) => {
                    settings = merge_acp_settings(settings, resp);
                }
                Err(err) => {
                    let _ = sess
                        .ev_tx
                        .send(SessionEvent::ToolCompleted {
                            turn_id: None,
                            tool_name: "acp_config".into(),
                            summary: sess.redactor.redact(&format!(
                                "未能设置 ACP 思考深度为 `{effort_req}`，已沿用默认设置：{err}"
                            )),
                            ok: false,
                        })
                        .await;
                }
            }
        }
    }

    settings
}

/// 从 ACP `session/new` 返回的 `configOptions` / `models` 提取模型与思考深度目录。
pub(crate) fn parse_acp_catalog(
    provider: ProviderType,
    profile_id: Option<String>,
    settings: &Value,
    redactor: &SecretRedactor,
) -> ProviderModelCatalog {
    let mut models: Vec<ProviderModelOption> = Vec::new();
    let mut current_model: Option<String> = None;

    if let Some(opt) = find_acp_model_option(settings) {
        let raw_choices = flatten_acp_select_options(opt);
        let mut unwrapped_counts: HashMap<String, usize> = HashMap::new();
        for c in &raw_choices {
            if let Some(m) = unwrap_acp_model_tuple(&c.value) {
                *unwrapped_counts.entry(m).or_default() += 1;
            }
        }
        let current_raw = opt.get("currentValue").and_then(Value::as_str);
        let to_clean_id = |raw: &str| -> String {
            if let Some(m) = unwrap_acp_model_tuple(raw)
                && unwrapped_counts.get(&m).copied().unwrap_or(0) <= 1
            {
                return m;
            }
            raw.to_string()
        };
        current_model = current_raw.map(to_clean_id);
        for c in raw_choices {
            let id = to_clean_id(&c.value);
            let is_default = current_raw == Some(c.value.as_str());
            if !models.iter().any(|m| m.id == id) {
                models.push(ProviderModelOption {
                    id,
                    label: redactor.redact(&c.name),
                    description: c.description.as_deref().map(|d| redactor.redact(d)),
                    group: c.group.as_deref().map(|g| redactor.redact(g)),
                    is_default,
                    default_reasoning_effort: None,
                    supported_reasoning_efforts: Vec::new(),
                });
            }
        }
    } else if let Some(m_obj) = settings.get("models") {
        let cur = m_obj
            .get("currentModelId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        current_model = cur.clone();
        if let Some(arr) = m_obj.get("availableModels").and_then(Value::as_array) {
            for item in arr {
                let id = item
                    .get("modelId")
                    .or_else(|| item.get("id"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let Some(id) = id else { continue };
                let label = item
                    .get("name")
                    .or_else(|| item.get("displayName"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(id);
                let description = item
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|d| redactor.redact(d));
                if !models.iter().any(|m| m.id == id) {
                    models.push(ProviderModelOption {
                        id: id.to_string(),
                        label: redactor.redact(label),
                        description,
                        group: None,
                        is_default: cur.as_deref() == Some(id),
                        default_reasoning_effort: None,
                        supported_reasoning_efforts: Vec::new(),
                    });
                }
            }
        }
    }

    let mut reasoning_efforts = Vec::new();
    let mut current_reasoning_effort = None;
    if let Some(opt) = find_acp_effort_option(settings) {
        current_reasoning_effort = opt
            .get("currentValue")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        for c in flatten_acp_select_options(opt) {
            reasoning_efforts.push(ReasoningEffortOption {
                value: c.value,
                label: redactor.redact(&c.name),
                description: c.description.as_deref().map(|d| redactor.redact(d)),
            });
        }
    }

    ProviderModelCatalog {
        provider_type: provider,
        profile_id,
        source: if models.is_empty() && reasoning_efforts.is_empty() {
            "unavailable".into()
        } else {
            "dynamic".into()
        },
        models,
        reasoning_efforts,
        current_model,
        current_reasoning_effort,
        fetched_at: chrono::Utc::now().timestamp_millis(),
        message: None,
    }
}

struct AcpProbeTempDir(PathBuf);

impl Drop for AcpProbeTempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 在沙箱临时只读目录中拉起 ACP 会话完成握手后提取可用模型与思考深度目录，并立即安全退出。
pub async fn probe_acp_models(
    provider: ProviderType,
    binary: &Path,
    app_paths: AppPaths,
    custom_args: &[String],
    api_key: Option<&str>,
    profile_id: Option<String>,
) -> GatewayResult<ProviderModelCatalog> {
    let probe_id = format!("probe-{}", uuid::Uuid::new_v4().simple());
    let probe_dir = app_paths.cache_dir.join("model-probes").join(&probe_id);
    std::fs::create_dir_all(&probe_dir).map_err(|e| GatewayError::Other(e.to_string()))?;
    let _cleanup = AcpProbeTempDir(probe_dir.clone());

    let adapter = AcpAdapter::new(provider, binary.to_path_buf(), custom_args.to_vec());
    let base_args = adapter.default_acp_subcommand_args();
    let req = SessionOpenRequest {
        task_id: probe_id,
        app_paths,
        workspace_root: probe_dir,
        git_common_dir: None,
        interaction_mode: InteractionMode::Plan,
        permission_mode: PermissionMode::Supervised,
        model: None,
        reasoning_effort: None,
        system_instructions: None,
        api_key: api_key.map(str::to_string),
        extra_args: Vec::new(),
        allow_network: true,
        read_only_workspace: true,
        approved_commands: Vec::new(),
        restricted_paths: true,
    };

    let (sess, settings) = AcpSession::spawn(provider, binary, &base_args, req, None).await?;
    let catalog = parse_acp_catalog(provider, profile_id, &settings, &sess.redactor);
    let _ = sess.close().await;
    Ok(catalog)
}
