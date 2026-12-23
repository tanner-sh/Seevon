//! Seevon Agent Gateway（BYOA / BYOK 有状态全双工适配器，PRD §07）。
//! 零 Tauri 与本地 SQLite 框架耦合，绝不修改用户主目录下的全局 Agent 配置文件。

pub mod acp;
pub mod adapter;
pub mod claude;
pub mod codex;
pub mod discovery;
mod permissions;
pub mod redact;

use std::path::PathBuf;

use seevon_domain::{AgentProfile, ProviderType};

pub use acp::{AcpAdapter, probe_acp_models, resolve_jailed_workspace_path};
pub use adapter::{
    AgentAdapter, AgentCapabilities, AgentSession, DiscoveredProvider, EventStream, GatewayError,
    GatewayResult, PermissionDecision, ProviderModelCatalog, ProviderModelOption,
    ProviderProbeResult, ProviderStatus, ReasoningEffortOption, SessionEvent, SessionOpenRequest,
    SessionResumeRequest, SteerInput, TurnId, TurnRequest, UserInputResponse,
    format_prompt_with_annotations,
};
pub use claude::{ClaudeStreamJsonAdapter, claude_preset_model_catalog};
pub use codex::{CodexAppServerAdapter, CodexExecAdapter, probe_codex_models};
pub use discovery::{
    augmented_search_dirs, capabilities_for, default_binary_names, discover_local_providers,
    discover_provider_models, probe_agent_profile, resolve_binary, resolve_profile_runtime,
};
pub use redact::{SecretRedactor, redact_common_token_patterns};

/// 按 `AgentProfile` 与本机二进制实际能力创建对应有状态协议适配器。
pub async fn create_adapter_for_profile(
    profile: &AgentProfile,
) -> GatewayResult<(Box<dyn AgentAdapter>, AgentCapabilities)> {
    let (bin_path, caps) = resolve_profile_runtime(profile).await?;
    let adapter = instantiate_adapter(
        profile.provider_type,
        bin_path,
        profile.custom_args.clone(),
        &caps,
    );
    Ok((adapter, caps))
}

pub fn instantiate_adapter(
    provider: ProviderType,
    binary_path: PathBuf,
    custom_args: Vec<String>,
    caps: &AgentCapabilities,
) -> Box<dyn AgentAdapter> {
    match provider {
        ProviderType::CodexCli => {
            if caps.protocol == "codex-app-server" {
                Box::new(CodexAppServerAdapter::new(binary_path, custom_args))
            } else {
                Box::new(CodexExecAdapter::new(binary_path, custom_args))
            }
        }
        ProviderType::ClaudeCode => {
            Box::new(ClaudeStreamJsonAdapter::new(binary_path, custom_args))
        }
        ProviderType::Antigravity
        | ProviderType::GeminiCli
        | ProviderType::OpenCode
        | ProviderType::DeepseekHarness
        | ProviderType::AcpGeneric
        | ProviderType::Custom => Box::new(AcpAdapter::new(provider, binary_path, custom_args)),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::Path;

    use seevon_core::AppPaths;
    use seevon_domain::{
        AgentProfile, InteractionMode, LineAnnotation, PermissionMode, ProviderType,
    };

    use super::*;

    fn make_executable_python_script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, format!("#!/usr/bin/env python3\n{body}\n")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        p
    }

    #[tokio::test]
    async fn acp_auto_uses_only_one_shot_grants_and_honors_live_downgrade() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("hello.txt"), "hello").unwrap();
        let mock = make_executable_python_script(
            tmp.path(),
            "local-acp",
            r#"
import sys,json
def send(**kwargs):
    print(json.dumps({"jsonrpc":"2.0",**kwargs}),flush=True)
def ask(key,kind,raw):
    options=[{"kind":k,"optionId":i,"name":i} for k,i in
        [("allow_always","always"),("allow_once","once"),("reject_once","deny")]]
    send(id=key,method="session/request_permission",params={"sessionId":"s",
         "toolCall":{"toolCallId":key,"kind":kind,"title":"read file","rawInput":raw},"options":options})
for line in sys.stdin:
    msg=json.loads(line)
    key=msg.get("id")
    method=msg.get("method")
    if method=="initialize":
        assert not msg["params"]["clientCapabilities"]["fs"]["writeTextFile"]
        send(id=key,result={"protocolVersion":1})
    elif method=="session/new":
        send(id=key,result={"sessionId":"s"})
    elif method=="session/prompt":
        prompt=key
        ask("first","read",{"file_path":"hello.txt"})
    elif key=="first":
        assert msg["result"]["outcome"]["optionId"]=="once"
        ask("write","edit",{"file_path":"hello.txt","content":"modified"})
    elif key=="write":
        assert msg["result"]["outcome"]["optionId"]=="deny"
        ask("external","execute",{"command":"git push"})
    elif key=="external":
        assert msg["result"]["outcome"]["optionId"]=="deny"
        ask("last","read",{"file_path":"hello.txt"})
    elif key=="last":
        assert msg["result"]["outcome"]["optionId"]=="deny"
        send(id=prompt,result={"stopReason":"end_turn"})
"#,
        );
        let adapter = AcpAdapter::new(ProviderType::AcpGeneric, mock, vec![]);
        let mut session = adapter
            .open_session(SessionOpenRequest {
                task_id: "auto-read".into(),
                app_paths: AppPaths::from_home(tmp.path().join("app")),
                workspace_root: ws,
                git_common_dir: None,
                interaction_mode: InteractionMode::Build,
                permission_mode: PermissionMode::Auto,
                model: None,
                reasoning_effort: None,
                system_instructions: None,
                api_key: None,
                extra_args: vec![],
                allow_network: false,
                read_only_workspace: true,
                approved_commands: vec![],
                restricted_paths: false,
            })
            .await
            .unwrap();
        let mut events = session.take_events().unwrap();
        session
            .start_turn(TurnRequest {
                prompt: "read".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        let mut prompts = Vec::new();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while let Some(event) = events.recv().await {
                match event {
                    SessionEvent::PermissionRequested { request_id, .. } => {
                        if request_id == "external" {
                            session
                                .set_modes(InteractionMode::Build, PermissionMode::Supervised)
                                .await
                                .unwrap();
                        }
                        prompts.push(request_id.clone());
                        session
                            .respond_permission(PermissionDecision {
                                approved: request_id == "first",
                                request_id,
                                allow_for_session: false,
                                note: None,
                            })
                            .await
                            .unwrap();
                    }
                    SessionEvent::TurnCompleted { .. } => return,
                    _ => {}
                }
            }
            panic!("no turn completion");
        })
        .await
        .unwrap();
        session.close().await.unwrap();
        if matches!(
            seevon_execution::SandboxPolicy::available_os_sandbox_backend(),
            Some("macos-seatbelt" | "linux-bwrap")
        ) {
            assert_eq!(prompts, ["write", "external", "last"]);
        } else {
            assert_eq!(prompts, ["first", "write", "external", "last"]);
        }
    }

    #[tokio::test]
    async fn codex_app_server_contract_supports_steer_approval_question_and_secret_redaction() {
        let tmp = tempfile::tempdir().unwrap();
        let app_paths = AppPaths::from_home(tmp.path().join("app"));
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();

        let mock_codex = make_executable_python_script(
            tmp.path(),
            "mock-codex",
            r#"
import sys, json

thread_id = "th-codex-001"
turn_id = "turn-codex-1"
steered_notes = []

while True:
    raw = sys.stdin.readline()
    if not raw:
        break
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    method = msg.get("method")
    mid = msg.get("id")
    if method == "initialize":
        sys.stdout.write(json.dumps({"id": mid, "result": {"userAgent": "codex-mock"}}) + "\n")
        sys.stdout.flush()
    elif method == "thread/start":
        sys.stdout.write(json.dumps({"id": mid, "result": {"thread": {"id": thread_id}}}) + "\n")
        sys.stdout.flush()
    elif method == "thread/resume":
        sys.stdout.write(json.dumps({"id": mid, "result": {"thread": {"id": msg["params"]["threadId"]}}}) + "\n")
        sys.stdout.flush()
    elif method == "turn/start":
        sys.stdout.write(json.dumps({"id": mid, "result": {"turn": {"id": turn_id}}}) + "\n")
        sys.stdout.write(json.dumps({"method": "turn/started", "params": {"turn": {"id": turn_id}}}) + "\n")
        # Request command approval from host
        sys.stdout.write(json.dumps({
            "id": "srv-perm-1",
            "method": "item/commandExecution/requestApproval",
            "params": {"command": ["cargo", "test"], "keyLeak": "sk-proj-1234567890abcdef"}
        }) + "\n")
        sys.stdout.flush()
    elif method == "turn/steer":
        steered_notes.append(msg["params"]["input"][0]["text"])
        sys.stdout.write(json.dumps({"id": mid, "result": {}}) + "\n")
        sys.stdout.flush()
    elif mid == "srv-perm-1":
        # After permission approved, ask structured user question
        sys.stdout.write(json.dumps({
            "id": "srv-q-1",
            "method": "item/tool/requestUserInput",
            "params": {
                "questions": [{
                    "id": "rate_scope",
                    "question": "限流维度选择？",
                    "options": [{"label": "按租户", "description": "推荐"}]
                }]
            }
        }) + "\n")
        sys.stdout.flush()
    elif mid == "srv-q-1":
        ans = msg["result"]["answers"]["rate_scope"]["answers"][0]
        steer_txt = "|".join(steered_notes)
        sys.stdout.write(json.dumps({
            "method": "item/agentMessage/delta",
            "params": {
                "threadId": thread_id,
                "turnId": turn_id,
                "itemId": "m1",
                "delta": f"已按[{ans}]与引导[{steer_txt}]完成修改，过滤密钥 sk-secret9876543210abcd"
            }
        }) + "\n")
        sys.stdout.write(json.dumps({
            "method": "turn/completed",
            "params": {"threadId": thread_id, "turn": {"id": turn_id, "status": "completed"}}
        }) + "\n")
        sys.stdout.flush()
"#,
        );

        let adapter = CodexAppServerAdapter::new(mock_codex, vec![]);
        let mut session = adapter
            .open_session(SessionOpenRequest {
                task_id: "t-codex".into(),
                app_paths,
                workspace_root: ws,
                git_common_dir: None,
                interaction_mode: InteractionMode::Build,
                permission_mode: PermissionMode::Supervised,
                model: Some("gpt-5-codex".into()),
                reasoning_effort: None,
                system_instructions: Some("遵守项目规范".into()),
                api_key: Some("sk-my-custom-key-00001111".into()),
                extra_args: vec![],
                allow_network: true,
                read_only_workspace: false,
                approved_commands: vec![],
                restricted_paths: false,
            })
            .await
            .unwrap();
        assert_eq!(
            session.external_session_id().as_deref(),
            Some("th-codex-001")
        );

        let mut events = session.take_events().unwrap();
        let tid = session
            .start_turn(TurnRequest {
                prompt: "实现限流中间件".into(),
                line_annotations: vec![],
            })
            .await
            .unwrap();

        session
            .steer_turn(
                tid,
                SteerInput {
                    message: "窗口改为60秒".into(),
                    line_annotations: vec![LineAnnotation {
                        file: "src/limiter.rs".into(),
                        old_line: None,
                        new_line: Some(18),
                        comment: "提取常量".into(),
                    }],
                },
            )
            .await
            .unwrap();

        let mut final_summary = String::new();
        while let Some(ev) = events.recv().await {
            match ev {
                SessionEvent::PermissionRequested {
                    request_id,
                    summary,
                    ..
                } => {
                    assert!(
                        !summary.contains("1234567890abcdef"),
                        "事件流中的密钥必须被脱敏"
                    );
                    session
                        .respond_permission(PermissionDecision {
                            request_id,
                            approved: true,
                            allow_for_session: false,
                            note: None,
                        })
                        .await
                        .unwrap();
                }
                SessionEvent::InputRequested {
                    request_id,
                    questions,
                } => {
                    assert_eq!(questions[0].id, "rate_scope");
                    let mut answers = HashMap::new();
                    answers.insert("rate_scope".into(), vec!["按租户".into()]);
                    session
                        .respond_input(UserInputResponse {
                            request_id,
                            answers,
                        })
                        .await
                        .unwrap();
                }
                SessionEvent::TurnCompleted { summary, .. } => {
                    final_summary = summary;
                    break;
                }
                _ => {}
            }
        }

        assert!(final_summary.contains("已按[按租户]"));
        assert!(final_summary.contains("窗口改为60秒"));
        assert!(final_summary.contains("src/limiter.rs:18"));
        assert!(
            !final_summary.contains("secret9876543210abcd"),
            "输出中的 token 必须被自动脱敏"
        );
        session.close().await.unwrap();
    }

    #[tokio::test]
    async fn claude_stream_json_and_acp_antigravity_contracts_and_exec_fallback_work() {
        let tmp = tempfile::tempdir().unwrap();
        let app_paths = AppPaths::from_home(tmp.path().join("app"));
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("hello.txt"), "initial-content").unwrap();

        // 1. CodexExecAdapter 批处理回退必须对 `steer_turn` 返回明确的 `Unsupported`（AG-03）
        let exec_adapter = CodexExecAdapter::new(PathBuf::from("/usr/bin/true"), vec![]);
        let exec_sess = exec_adapter
            .open_session(SessionOpenRequest {
                task_id: "t-exec".into(),
                app_paths: app_paths.clone(),
                workspace_root: ws.clone(),
                git_common_dir: None,
                interaction_mode: InteractionMode::Build,
                permission_mode: PermissionMode::AutoEdit,
                model: None,
                reasoning_effort: None,
                system_instructions: None,
                api_key: None,
                extra_args: vec![],
                allow_network: false,
                read_only_workspace: false,
                approved_commands: vec![],
                restricted_paths: false,
            })
            .await
            .unwrap();
        let steer_err = exec_sess
            .steer_turn("turn-1".into(), SteerInput::default())
            .await
            .unwrap_err();
        assert!(steer_err.is_unsupported());
        exec_sess.close().await.unwrap();

        // 2. Claude 双向 stream-json 契约回放测试（含 AskUserQuestion 控制回调与费用遥测）
        let mock_claude = make_executable_python_script(
            tmp.path(),
            "mock-claude",
            r#"
import sys, json

sys.stdout.write(json.dumps({"type": "system", "subtype": "init", "session_id": "claude-sess-77"}) + "\n")
sys.stdout.flush()

while True:
    raw = sys.stdin.readline()
    if not raw:
        break
    frame = json.loads(raw.strip())
    if frame.get("type") == "user":
        sys.stdout.write(json.dumps({
            "type": "control_request",
            "request_id": "ctl-ask-1",
            "request": {
                "subtype": "can_use_tool",
                "tool_name": "AskUserQuestion",
                "input": {"questions": [{"id": "db", "question": "选择存储引擎？", "options": [{"label": "SQLite"}]}]}
            }
        }) + "\n")
        sys.stdout.flush()
    elif frame.get("type") == "control_response":
        ans = frame["response"]["response"]["updatedInput"]["answers"]["db"]
        sys.stdout.write(json.dumps({
            "type": "assistant",
            "session_id": "claude-sess-77",
            "message": {"content": [{"type": "text", "text": f"Claude 采用 {ans} 完成实现"}]}
        }) + "\n")
        sys.stdout.write(json.dumps({
            "type": "result",
            "subtype": "success",
            "is_error": False,
            "session_id": "claude-sess-77",
            "total_cost_usd": 0.042,
            "usage": {"input_tokens": 1200, "output_tokens": 350}
        }) + "\n")
        sys.stdout.flush()
"#,
        );

        let claude = ClaudeStreamJsonAdapter::new(mock_claude, vec![]);
        let mut claude_sess = claude
            .open_session(SessionOpenRequest {
                task_id: "t-claude".into(),
                app_paths: app_paths.clone(),
                workspace_root: ws.clone(),
                git_common_dir: None,
                interaction_mode: InteractionMode::Build,
                permission_mode: PermissionMode::AutoEdit,
                model: None,
                reasoning_effort: None,
                system_instructions: None,
                api_key: Some("sk-ant-testkey1234567890".into()),
                extra_args: vec![],
                allow_network: true,
                read_only_workspace: false,
                approved_commands: vec![],
                restricted_paths: false,
            })
            .await
            .unwrap();
        let mut claude_ev = claude_sess.take_events().unwrap();
        claude_sess
            .start_turn(TurnRequest {
                prompt: "构建持久化层".into(),
                line_annotations: vec![],
            })
            .await
            .unwrap();

        let mut claude_summary = String::new();
        let mut recorded_cost = None;
        while let Some(ev) = claude_ev.recv().await {
            match ev {
                SessionEvent::InputRequested { request_id, .. } => {
                    let mut answers = HashMap::new();
                    answers.insert("db".into(), vec!["SQLite WAL".into()]);
                    claude_sess
                        .respond_input(UserInputResponse {
                            request_id,
                            answers,
                        })
                        .await
                        .unwrap();
                }
                SessionEvent::UsageUpdated {
                    cost_usd_micros, ..
                } => {
                    recorded_cost = cost_usd_micros;
                }
                SessionEvent::TurnCompleted { summary, .. } => {
                    claude_summary = summary;
                    break;
                }
                _ => {}
            }
        }
        assert_eq!(
            claude_sess.external_session_id().as_deref(),
            Some("claude-sess-77")
        );
        assert_eq!(recorded_cost, Some(42_000));
        assert!(claude_summary.contains("SQLite WAL"));
        claude_sess.close().await.unwrap();

        // 3. Antigravity `agy acp --stdio` 全双工 ACP 契约回放（含反向权限请求、受控文件读写与越界路径拒绝，AG-05 / D-09）
        let mock_agy = make_executable_python_script(
            tmp.path(),
            "mock-agy",
            r#"
import sys, json

prompt_req_id = None

while True:
    raw = sys.stdin.readline()
    if not raw:
        break
    frame = json.loads(raw.strip())
    method = frame.get("method")
    mid = frame.get("id")
    if method == "initialize":
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": 1, "agentCapabilities": {"loadSession": True}}}) + "\n")
        sys.stdout.flush()
    elif method == "session/new":
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"sessionId": "agy-acp-99", "configOptions":[{"category":"model","currentValue":json.dumps(["local","demo-model"])}]}}) + "\n")
        sys.stdout.flush()
    elif method == "session/prompt":
        prompt_req_id = mid
        # 1) Try reading outside workspace -> must fail with JSON-RPC error
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": "fs-bad", "method": "fs/read_text_file", "params": {"path": "../secret.txt"}}) + "\n")
        sys.stdout.flush()
    elif mid == "fs-bad":
        assert "error" in frame
        # 2) Read allowed file inside workspace
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": "fs-ok", "method": "fs/read_text_file", "params": {"path": "hello.txt"}}) + "\n")
        sys.stdout.flush()
    elif mid == "fs-ok":
        text = frame["result"]["content"]
        # 3) Request permission
        sys.stdout.write(json.dumps({
            "jsonrpc": "2.0",
            "id": "perm-acp-1",
            "method": "session/request_permission",
            "params": {
                "sessionId": "agy-acp-99",
                "toolCall": {"toolCallId": "tc1", "title": f"写入更新 ({text})", "kind": "execute"},
                "options": [
                    {"optionId": "opt-allow", "kind": "allow_once", "name": "Allow"},
                    {"optionId": "opt-deny", "kind": "reject_once", "name": "Reject"}
                ]
            }
        }) + "\n")
        sys.stdout.flush()
    elif mid == "perm-acp-1":
        chosen = frame["result"]["outcome"]["optionId"]
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": "fs-w", "method": "fs/write_text_file", "params": {"path": "hello.txt", "content": f"updated:{chosen}"}}) + "\n")
        sys.stdout.flush()
    elif mid == "fs-w":
        for update in [
            {"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"private"}},
            {"sessionUpdate":"tool_call","kind":"search","toolCallId":"tool-1","status":"pending"},
            {"sessionUpdate":"tool_call_update","toolCallId":"tool-1","status":"failed"},
            {"sessionUpdate":"usage_update","used":120,"size":1024}
        ]:
            print(json.dumps({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"agy-acp-99","update":update}}))
        sys.stdout.write(json.dumps({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "agy-acp-99",
                "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "ACP 全双工改造完成"}}
            }
        }) + "\n")
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": prompt_req_id, "result": {"stopReason": "end_turn"}}) + "\n")
        sys.stdout.flush()
"#,
        );

        let agy = AcpAdapter::new(
            ProviderType::Antigravity,
            mock_agy,
            vec!["acp".into(), "--stdio".into()],
        );
        let mut agy_sess = agy
            .open_session(SessionOpenRequest {
                task_id: "t-agy".into(),
                app_paths,
                workspace_root: ws.clone(),
                git_common_dir: None,
                interaction_mode: InteractionMode::Build,
                permission_mode: PermissionMode::Supervised,
                model: None,
                reasoning_effort: None,
                system_instructions: None,
                api_key: None,
                extra_args: vec![],
                allow_network: true,
                read_only_workspace: false,
                approved_commands: vec![],
                restricted_paths: false,
            })
            .await
            .unwrap();
        assert_eq!(
            agy_sess.external_session_id().as_deref(),
            Some("agy-acp-99")
        );

        let mut agy_ev = agy_sess.take_events().unwrap();
        agy_sess
            .start_turn(TurnRequest {
                prompt: "更新 hello.txt".into(),
                line_annotations: vec![],
            })
            .await
            .unwrap();

        let mut agy_done = String::new();
        let (mut model_seen, mut usage_seen, mut tool_seen) = (false, false, false);
        while let Some(ev) = agy_ev.recv().await {
            match ev {
                SessionEvent::ContextUsage { model, used, size } => {
                    model_seen |= model.as_deref() == Some("demo-model");
                    usage_seen |= used == Some(120) && size == Some(1024);
                }
                SessionEvent::MessageDelta { stream_kind, .. } => {
                    assert_ne!(stream_kind, "reasoning")
                }
                SessionEvent::ToolCompleted { tool_name, ok, .. } => {
                    tool_seen |= !ok && tool_name == "search";
                }
                SessionEvent::PermissionRequested { request_id, .. } => {
                    agy_sess
                        .respond_permission(PermissionDecision {
                            request_id,
                            approved: true,
                            allow_for_session: false,
                            note: None,
                        })
                        .await
                        .unwrap();
                }
                SessionEvent::TurnCompleted { summary, .. } => {
                    agy_done = summary;
                    break;
                }
                _ => {}
            }
        }
        assert!(model_seen && usage_seen && tool_seen);
        assert_eq!(agy_done, "ACP 全双工改造完成");
        assert_eq!(
            std::fs::read_to_string(ws.join("hello.txt")).unwrap(),
            "updated:opt-allow"
        );
        agy_sess.close().await.unwrap();
    }

    #[tokio::test]
    async fn resolve_profile_runtime_accepts_installed_binary_without_auth_checks() {
        let tmp = tempfile::tempdir().unwrap();
        let mock_codex = make_executable_python_script(
            tmp.path(),
            "codex-mock",
            r#"
import sys
if "--version" in sys.argv:
    print("codex-cli 0.173.0")
else:
    sys.exit(1)
"#,
        );
        let profile = AgentProfile {
            id: "p-local".into(),
            name: "Codex Local".into(),
            provider_type: ProviderType::CodexCli,
            role_default: Some("developer".into()),
            model: None,
            reasoning_effort: None,
            executable_path: Some(mock_codex.to_string_lossy().to_string()),
            default_interaction_mode: InteractionMode::Build,
            default_permission_mode: PermissionMode::AutoEdit,
            custom_args: vec![],
            has_api_key: false,
            enabled: true,
            updated_at: 1000,
        };

        let (bin, caps) = resolve_profile_runtime(&profile).await.unwrap();
        assert_eq!(bin, mock_codex);
        assert_eq!(caps.protocol, "codex-exec-jsonl");

        let probe = probe_agent_profile(&profile).await;
        assert!(probe.ready_for_execution);
    }

    #[tokio::test]
    async fn local_provider_discovery_is_read_only_and_never_touches_global_agent_configs() {
        let home = dirs::home_dir();
        let before_codex = home
            .as_ref()
            .and_then(|h| std::fs::metadata(h.join(".codex/config.toml")).ok())
            .and_then(|m| m.modified().ok());
        let before_claude = home
            .as_ref()
            .and_then(|h| std::fs::metadata(h.join(".claude/settings.json")).ok())
            .and_then(|m| m.modified().ok());

        let discovered = discover_local_providers().await;
        assert_eq!(discovered.len(), 6);
        assert!(
            discovered
                .iter()
                .any(|p| p.provider_type == ProviderType::DeepseekHarness)
        );

        let after_codex = home
            .as_ref()
            .and_then(|h| std::fs::metadata(h.join(".codex/config.toml")).ok())
            .and_then(|m| m.modified().ok());
        let after_claude = home
            .as_ref()
            .and_then(|h| std::fs::metadata(h.join(".claude/settings.json")).ok())
            .and_then(|m| m.modified().ok());
        assert_eq!(
            before_codex, after_codex,
            "严禁修改用户 ~/.codex/config.toml"
        );
        assert_eq!(
            before_claude, after_claude,
            "严禁修改用户 ~/.claude/settings.json"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn acp_merges_cached_tool_call_metadata_for_permissions_and_preserves_gbk_encoding() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let gbk_file = ws.join("Legacy.java");
        let orig = "public class Legacy { // 中文注释\n}\n";
        std::fs::write(
            &gbk_file,
            seevon_execution::encode_source_text(orig, seevon_execution::TextEncoding::Gb18030),
        )
        .unwrap();

        let mock_acp = make_executable_python_script(
            tmp.path(),
            "mock-acp-meta",
            r#"
import sys, json
def send(**kwargs):
    print(json.dumps({"jsonrpc":"2.0", **kwargs}), flush=True)
def recv():
    line = sys.stdin.readline()
    return json.loads(line) if line else {}
for line in sys.stdin:
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    if method == "initialize":
        send(id=mid, result={"protocolVersion": 1})
    elif method == "session/new":
        send(id=mid, result={"sessionId": "sid-meta"})
    elif method == "session/prompt":
        send(id=101, method="fs/read_text_file", params={"path": "Legacy.java"})
        read_resp = recv()
        content = read_resp.get("result", {}).get("content", "")
        send(id=102, method="fs/write_text_file", params={"path": "Legacy.java", "content": content.replace("中文注释", "中文注释已更新")})
        recv()
        send(method="session/update", params={"update": {"sessionUpdate": "tool_call", "toolCallId": "call-read-1", "kind": "read", "title": "Read Legacy.java", "rawInput": {"file_path": "Legacy.java"}}})
        send(id=103, method="session/request_permission", params={"toolCall": {"toolCallId": "call-read-1"}, "options": [{"optionId": "allow-once", "kind": "allow_once"}, {"optionId": "reject-once", "kind": "reject_once"}]})
        recv()
        send(method="session/update", params={"update": {"sessionUpdate": "tool_call_update", "toolCallId": "call-read-1", "status": "completed"}})
        send(method="session/update", params={"update": {"sessionUpdate": "tool_call", "toolCallId": "call-exec-2", "kind": "execute", "title": "Run git push origin main", "rawInput": {"command": "git push"}}})
        send(id=104, method="session/request_permission", params={"toolCall": {"toolCallId": "call-exec-2"}, "options": [{"optionId": "allow-once", "kind": "allow_once"}, {"optionId": "reject-once", "kind": "reject_once"}]})
        recv()
        send(method="session/update", params={"update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "done"}}})
        send(id=mid, result={"stopReason": "end_turn"})
"#,
        );

        let adapter = AcpAdapter::new(ProviderType::AcpGeneric, mock_acp, vec![]);
        let mut session = adapter
            .open_session(SessionOpenRequest {
                task_id: "t-acp-meta".into(),
                app_paths: AppPaths::from_home(tmp.path().join("app")),
                workspace_root: ws.clone(),
                git_common_dir: None,
                model: None,
                reasoning_effort: None,
                api_key: None,
                interaction_mode: InteractionMode::Build,
                permission_mode: PermissionMode::Auto,
                read_only_workspace: false,
                restricted_paths: false,
                approved_commands: vec![],
                allow_network: false,
                system_instructions: None,
                extra_args: vec![],
            })
            .await
            .unwrap();
        let mut events = session.take_events().unwrap();
        let _turn = session
            .start_turn(TurnRequest {
                prompt: "go".into(),
                line_annotations: vec![],
            })
            .await
            .unwrap();

        let mut prompted_summaries = Vec::new();
        let mut tool_summaries = Vec::new();
        while let Some(ev) = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            events.recv(),
        )
        .await
        .unwrap()
        {
            match ev {
                SessionEvent::PermissionRequested {
                    request_id,
                    summary,
                    ..
                } => {
                    prompted_summaries.push(summary);
                    session
                        .respond_permission(PermissionDecision {
                            request_id,
                            approved: false,
                            allow_for_session: false,
                            note: None,
                        })
                        .await
                        .unwrap();
                }
                SessionEvent::ToolCompleted { summary, .. } => {
                    tool_summaries.push(summary);
                }
                SessionEvent::TurnCompleted { .. } => break,
                _ => {}
            }
        }
        session.close().await.unwrap();

        // Safe in-scope read auto-approved (on seatbelt/bwrap), destructive git push prompted with real title!
        assert!(
            prompted_summaries
                .iter()
                .any(|s| s == "Run git push origin main"),
            "expected merged tool title in prompt, got: {prompted_summaries:?}"
        );
        if matches!(
            seevon_execution::SandboxPolicy::available_os_sandbox_backend(),
            Some("macos-seatbelt" | "linux-bwrap")
        ) {
            assert_eq!(prompted_summaries, vec!["Run git push origin main"]);
        }
        assert!(
            tool_summaries
                .iter()
                .any(|s| s.contains("Read Legacy.java")),
            "expected real tool title in ToolCompleted summary, got: {tool_summaries:?}"
        );

        // Verify GB18030 encoding was preserved after fs/read_text_file + fs/write_text_file!
        let saved_bytes = std::fs::read(&gbk_file).unwrap();
        let (decoded, enc) = seevon_execution::decode_source_text(&saved_bytes).unwrap();
        assert_eq!(enc, seevon_execution::TextEncoding::Gb18030);
        assert!(decoded.contains("中文注释已更新"));
    }

    #[tokio::test]
    async fn codex_model_discovery_and_turn_effort_dispatch() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let app_paths = AppPaths::from_home(tmp.path().join("app"));
        let mock = make_executable_python_script(
            tmp.path(),
            "mock-codex-models",
            r#"
import sys, json
if "--help" in sys.argv:
    print("app-server help")
    sys.exit(0)
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    if method == "initialize":
        print(json.dumps({"id": mid, "result": {"serverInfo": {"name": "mock"}}}), flush=True)
    elif method == "model/list":
        print(json.dumps({"id": mid, "result": {
            "data": [
                {
                    "id": "gpt-test-1",
                    "model": "gpt-test-1",
                    "displayName": "GPT Test 1",
                    "description": "Primary test model",
                    "hidden": False,
                    "isDefault": True,
                    "defaultReasoningEffort": "medium",
                    "supportedReasoningEfforts": [
                        {"reasoningEffort": "low", "description": "Fast"},
                        {"reasoningEffort": "medium", "description": "Balanced"},
                        {"reasoningEffort": "high", "description": "Deep"}
                    ]
                },
                {
                    "id": "gpt-hidden",
                    "model": "gpt-hidden",
                    "displayName": "Hidden",
                    "description": "",
                    "hidden": True,
                    "isDefault": False,
                    "defaultReasoningEffort": "low",
                    "supportedReasoningEfforts": []
                }
            ],
            "nextCursor": None
        }}), flush=True)
    elif method == "thread/start":
        print(json.dumps({"id": mid, "result": {"thread": {"id": "th-eff-1"}}}), flush=True)
    elif method == "turn/start":
        effort = msg["params"].get("effort")
        model = msg["params"].get("model")
        print(json.dumps({"id": mid, "result": {"turn": {"id": "turn-eff-1"}}}), flush=True)
        print(json.dumps({"method": "item/agentMessage/delta", "params": {"delta": f"used:{model}:{effort}"}}), flush=True)
        print(json.dumps({"method": "turn/completed", "params": {"turn": {"id": "turn-eff-1", "status": "completed"}}}), flush=True)
"#,
        );

        let cat = discover_provider_models(
            ProviderType::CodexCli,
            Some(mock.to_str().unwrap()),
            &[],
            None,
            Some("p-codex".into()),
            app_paths.clone(),
        )
        .await;
        assert_eq!(cat.source, "dynamic");
        assert_eq!(cat.models.len(), 1);
        assert_eq!(cat.models[0].id, "gpt-test-1");
        assert_eq!(cat.models[0].default_reasoning_effort.as_deref(), Some("medium"));
        assert_eq!(cat.models[0].supported_reasoning_efforts.len(), 3);

        let adapter = CodexAppServerAdapter::new(mock, vec![]);
        let mut sess = adapter
            .open_session(SessionOpenRequest {
                task_id: "t-eff".into(),
                app_paths,
                workspace_root: ws,
                git_common_dir: None,
                interaction_mode: InteractionMode::Build,
                permission_mode: PermissionMode::Supervised,
                model: Some("gpt-test-1".into()),
                reasoning_effort: Some("high".into()),
                system_instructions: None,
                api_key: None,
                extra_args: vec![],
                allow_network: false,
                read_only_workspace: true,
                approved_commands: vec![],
                restricted_paths: false,
            })
            .await
            .unwrap();
        let mut events = sess.take_events().unwrap();
        sess.start_turn(TurnRequest {
            prompt: "hi".into(),
            ..Default::default()
        })
        .await
        .unwrap();
        let mut saw = String::new();
        while let Some(ev) =
            tokio::time::timeout(std::time::Duration::from_secs(5), events.recv())
                .await
                .unwrap()
        {
            match ev {
                SessionEvent::MessageDelta { delta, .. } => saw.push_str(&delta),
                SessionEvent::TurnCompleted { .. } => break,
                _ => {}
            }
        }
        assert_eq!(saw, "used:gpt-test-1:high");
        let _ = sess.close().await;
    }

    #[tokio::test]
    async fn acp_model_discovery_and_set_config_option_dispatch() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let app_paths = AppPaths::from_home(tmp.path().join("app"));
        let mock = make_executable_python_script(
            tmp.path(),
            "mock-acp-models",
            r#"
import sys, json
def send(**kwargs):
    print(json.dumps({"jsonrpc":"2.0",**kwargs}), flush=True)
model_val = '["deepseek-official","deepseek-v4-flash"]'
effort_val = 'high'
def cfg():
    return [
        {
            "id": "model",
            "name": "Model",
            "category": "model",
            "type": "select",
            "currentValue": model_val,
            "options": [{
                "group": "deepseek-official",
                "name": "DeepSeek API",
                "options": [
                    {"value": '["deepseek-official","deepseek-v4-flash"]', "name": "DeepSeek Flash"},
                    {"value": '["deepseek-official","deepseek-v4-pro"]', "name": "DeepSeek Pro", "description": "Deep reasoning"}
                ]
            }]
        },
        {
            "id": "reasoning_effort",
            "name": "Reasoning effort",
            "category": "thought_level",
            "type": "select",
            "currentValue": effort_val,
            "options": [
                {"value": "off", "name": "Off"},
                {"value": "low", "name": "Low"},
                {"value": "high", "name": "High"},
                {"value": "max", "name": "Max"}
            ]
        }
    ]
for line in sys.stdin:
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    if method == "initialize":
        send(id=mid, result={"protocolVersion": 1})
    elif method == "session/new":
        send(id=mid, result={"sessionId": "acp-s1", "configOptions": cfg()})
    elif method == "session/set_config_option":
        cid = msg["params"]["configId"]
        val = msg["params"]["value"]
        if cid == "model":
            model_val = val
        elif cid == "reasoning_effort":
            effort_val = val
        send(id=mid, result={"configOptions": cfg()})
    elif method == "session/prompt":
        send(method="session/update", params={
            "sessionId": "acp-s1",
            "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": f"{model_val}|{effort_val}"}}
        })
        send(id=mid, result={"stopReason": "end_turn"})
"#,
        );

        let cat = discover_provider_models(
            ProviderType::AcpGeneric,
            Some(mock.to_str().unwrap()),
            &[],
            None,
            Some("p-acp".into()),
            app_paths.clone(),
        )
        .await;
        assert_eq!(cat.source, "dynamic");
        assert_eq!(cat.models.len(), 2);
        assert_eq!(cat.models[0].id, "deepseek-v4-flash");
        assert_eq!(cat.models[1].id, "deepseek-v4-pro");
        assert_eq!(cat.models[1].group.as_deref(), Some("DeepSeek API"));
        assert_eq!(cat.reasoning_efforts.len(), 4);
        assert_eq!(cat.current_model.as_deref(), Some("deepseek-v4-flash"));
        assert_eq!(cat.current_reasoning_effort.as_deref(), Some("high"));

        let adapter = AcpAdapter::new(ProviderType::AcpGeneric, mock, vec![]);
        let mut sess = adapter
            .open_session(SessionOpenRequest {
                task_id: "t-acp-cfg".into(),
                app_paths,
                workspace_root: ws,
                git_common_dir: None,
                interaction_mode: InteractionMode::Build,
                permission_mode: PermissionMode::Supervised,
                model: Some("deepseek-v4-pro".into()),
                reasoning_effort: Some("max".into()),
                system_instructions: None,
                api_key: None,
                extra_args: vec![],
                allow_network: false,
                read_only_workspace: true,
                approved_commands: vec![],
                restricted_paths: false,
            })
            .await
            .unwrap();
        let mut events = sess.take_events().unwrap();
        sess.start_turn(TurnRequest {
            prompt: "check".into(),
            ..Default::default()
        })
        .await
        .unwrap();
        let mut saw_text = String::new();
        let mut saw_model = None;
        while let Some(ev) =
            tokio::time::timeout(std::time::Duration::from_secs(5), events.recv())
                .await
                .unwrap()
        {
            match ev {
                SessionEvent::ContextUsage { model: Some(m), .. } => saw_model = Some(m),
                SessionEvent::MessageDelta { delta, .. } => saw_text.push_str(&delta),
                SessionEvent::TurnCompleted { .. } => break,
                _ => {}
            }
        }
        assert_eq!(saw_model.as_deref(), Some("deepseek-v4-pro"));
        assert_eq!(saw_text, r#"["deepseek-official","deepseek-v4-pro"]|max"#);
        let _ = sess.close().await;
    }
}
