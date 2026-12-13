use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use seevon_core::secrets::{Secret, Store};
use seevon_core::{AppPaths, Service};
use seevon_domain::{
    CheckoutMode, DeliverableKind, ExecutionTrack, InteractionMode, LineAnnotation, PermissionMode,
    TaskApprovalPolicy, TaskExecutionConfig, TaskSource, TaskSourceKind, TaskSpec, TaskStatus,
};
use seevon_workspace::TodoInput;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;

use crate::context::{AppContext, NoopEventSink};
use crate::ipc::{start_daemon_ipc_server, subscribe_endpoint_events};
use crate::policy::CallerInfo;
use crate::rpc::dispatch;

fn make_executable_python(dir: &Path, name: &str, body: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, format!("#!/usr/bin/env python3\n{body}\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    p
}

async fn run_git(cwd: &Path, args: &[&str]) {
    let out = tokio::process::Command::new("git")
        .current_dir(cwd)
        .args(args)
        .output()
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
}

async fn init_repo_with_bare_origin(base: &Path) -> (PathBuf, PathBuf) {
    let bare = base.join("origin.git");
    std::fs::create_dir_all(&bare).unwrap();
    run_git(&bare, &["init", "--bare", "-b", "main"]).await;

    let repo = base.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    run_git(&repo, &["init", "-b", "main"]).await;
    run_git(&repo, &["config", "user.name", "Test User"]).await;
    run_git(&repo, &["config", "user.email", "test@example.com"]).await;
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(
        repo.join("src/lib.rs"),
        "pub fn greet() -> &'static str {\n    \"hello\"\n}\n",
    )
    .unwrap();
    // 非 Agent D-10 独立验收脚本：校验 src/lib.rs 包含预期实现
    std::fs::write(
        repo.join("verify_repo.py"),
        "import pathlib, sys\ns = pathlib.Path('src/lib.rs').read_text()\nsys.exit(0 if 'seevon_verified' in s else 1)\n",
    )
    .unwrap();
    run_git(&repo, &["add", "-A"]).await;
    run_git(&repo, &["commit", "-m", "init"]).await;
    run_git(&repo, &["remote", "add", "origin", bare.to_str().unwrap()]).await;
    run_git(&repo, &["push", "-u", "origin", "main"]).await;
    (repo, bare)
}

async fn wait_for_status(
    ctx: &Arc<AppContext>,
    task_id: &str,
    expected: &[TaskStatus],
) -> TaskStatus {
    for _ in 0..160 {
        let tid = task_id.to_string();
        if let Some(t) = ctx.run_ws(move |w| w.get_task(&tid)).await.unwrap() {
            if expected.contains(&t.status) {
                return t.status;
            }
            if t.status == TaskStatus::Failed && !expected.contains(&TaskStatus::Failed) {
                let wb = ctx.intelligence().workbench_view(task_id).await.unwrap();
                panic!(
                    "task unexpectedly FAILED: run={:?}, val={:?}, nodes={:?}",
                    wb.latest_run, wb.latest_validation, wb.node_attempts
                );
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let tid = task_id.to_string();
    let cur = ctx.run_ws(move |w| w.get_task(&tid)).await.unwrap();
    panic!(
        "timed out waiting for {:?}, current = {:?}",
        expected,
        cur.map(|t| t.status)
    );
}

#[tokio::test]
async fn fast_thread_e2e_streaming_ipc_diff_annotation_revert_val01_and_idempotent_delivery() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = AppPaths::from_home(tmp.path().join("seevon-home"));
    let ctx = AppContext::open(
        paths.clone(),
        Store::File(paths.dev_credentials_file()),
        Arc::new(NoopEventSink),
        false,
    )
    .unwrap();
    ctx.mark_as_daemon_host();

    // 1. 启动守护进程流式 IPC 服务端并建立实时 NDJSON 游标订阅客户端
    let daemon_srv = start_daemon_ipc_server(ctx.clone()).await.unwrap();
    let streamed_types: Arc<StdMutex<Vec<(u64, String)>>> = Arc::new(StdMutex::new(Vec::new()));
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    {
        let endpoint = paths.daemon_meta_file();
        let out_vec = streamed_types.clone();
        tokio::spawn(async move {
            let _ = subscribe_endpoint_events(
                &endpoint,
                &CallerInfo::desktop(),
                None,
                0,
                stop_rx,
                move |env| {
                    out_vec.lock().unwrap().push((env.seq, env.event_type));
                    true
                },
            )
            .await;
        });
    }

    let (repo, _bare) = init_repo_with_bare_origin(tmp.path()).await;

    // 2. 构造支持多轮有状态对话与版本/登录状态探测的 Mock Claude Code CLI
    let mock_claude = make_executable_python(
        tmp.path(),
        "mock-claude-e2e",
        r#"
import sys, json, pathlib

if "--version" in sys.argv:
    print("claude 2.1.0")
    sys.exit(0)
if "auth" in sys.argv and "status" in sys.argv:
    print(json.dumps({"loggedIn": True, "authMethod": "api_key"}))
    sys.exit(0)

sys.stdout.write(json.dumps({"type": "system", "subtype": "init", "session_id": "sess-ft-1"}) + "\n")
sys.stdout.flush()

turn_no = 0
while True:
    raw = sys.stdin.readline()
    if not raw:
        break
    frame = json.loads(raw.strip())
    if frame.get("type") == "user":
        turn_no += 1
        prompt = frame["message"]["content"][0]["text"]
        lib_file = pathlib.Path("src/lib.rs")
        if "行级代码审查修改批注" in prompt or "refine_v2" in prompt:
            lib_file.write_text("pub fn greet() -> &'static str {\n    \"seevon_verified_v2\"\n}\n")
            msg = "已按代码行级批注完成第二轮定点修正"
        else:
            lib_file.write_text("pub fn greet() -> &'static str {\n    \"seevon_verified_v1\"\n}\n")
            msg = "已完成首轮代码改造"
        sys.stdout.write(json.dumps({
            "type": "assistant",
            "session_id": "sess-ft-1",
            "message": {"content": [{"type": "text", "text": msg}]}
        }) + "\n")
        sys.stdout.write(json.dumps({
            "type": "result",
            "subtype": "success",
            "is_error": False,
            "session_id": "sess-ft-1",
            "total_cost_usd": 0.015,
            "usage": {"input_tokens": 500, "output_tokens": 120}
        }) + "\n")
        sys.stdout.flush()
"#,
    );

    let desktop = CallerInfo::desktop();

    // 3. 保存带独立 BYOK Key 的 AgentProfile，验证与企业连接器凭据文件物理隔离
    let profile_val = dispatch(
        &ctx,
        &desktop,
        "agent_profile_save",
        json!({
            "input": {
                "name": "Claude Stateful Dev",
                "providerType": "claude_code",
                "roleDefault": "developer",
                "executablePath": mock_claude.to_string_lossy(),
                "apiKey": "sk-ant-isolated-byok-key-9999",
                "enabled": true
            }
        }),
    )
    .await
    .unwrap();
    let profile_id = profile_val["id"].as_str().unwrap().to_string();
    assert_eq!(profile_val["hasApiKey"], true);
    assert!(
        !paths.dev_credentials_file().exists(),
        "Agent BYOK 密钥严禁写入企业连接器 dev-credentials.json"
    );

    // 4. 创建关联 Jira 问题 `SV-101` 的本地待办并一键委托给 FastThread
    let todo = ctx
        .workspace
        .save_todo(TodoInput {
            title: "为 greet 模块补充验证特性".into(),
            ref_system: Some("jira".into()),
            ref_key: Some("SV-101".into()),
            ..Default::default()
        })
        .unwrap();

    let created_val = dispatch(
        &ctx,
        &desktop,
        "task_create",
        json!({
            "input": {
                "title": "改造 greet 模块并验证",
                "submit": true,
                "spec": TaskSpec {
                    source: TaskSource {
                        kind: TaskSourceKind::TodoDelegation,
                        ref_id: Some(todo.id.clone()),
                        ref_title: Some(todo.title.clone()),
                    },
                    objective: "更新 src/lib.rs 使其输出 seevon_verified 并通过校验脚本".into(),
                    track: ExecutionTrack::FastThread,
                    interaction_mode: InteractionMode::Build,
                    permission_mode: PermissionMode::AutoEdit,
                    checkout_mode: CheckoutMode::IsolatedWorktree,
                    default_profile_id: Some(profile_id),
                    approval: TaskApprovalPolicy {
                        plan_required: false,
                        delivery_required: true,
                    },
                    execution: TaskExecutionConfig {
                        workspace_path: Some(repo.to_string_lossy().to_string()),
                        repository_ref: Some("team/core".into()),
                        target_branch: Some("main".into()),
                        allowed_paths: vec!["src/**".into()],
                        validation_commands: vec![vec!["/usr/bin/python3".into(), "verify_repo.py".into()]],
                        ..Default::default()
                    },
                    deliverables: vec![
                        DeliverableKind::Patch,
                        DeliverableKind::TestReport,
                        DeliverableKind::Document,
                        DeliverableKind::MergeRequest,
                    ],
                    ..Default::default()
                }
            }
        }),
    )
    .await
    .unwrap();
    let task_id = created_val["id"].as_str().unwrap().to_string();

    // 等待首轮执行 + D-10 独立验收完成并停留在 AWAITING_APPROVAL 等待确认交付
    let st1 = wait_for_status(&ctx, &task_id, &[TaskStatus::AwaitingApproval]).await;
    assert_eq!(st1, TaskStatus::AwaitingApproval);

    // 5. 读取三态 Diff 并发送行级修改批注（`task_steer` 自动唤醒第二轮增量修改并重新运行独立验收）
    let branch_diff = dispatch(
        &ctx,
        &desktop,
        "task_diff",
        json!({ "id": task_id, "scope": "branch" }),
    )
    .await
    .unwrap();
    assert_eq!(branch_diff["files"].as_array().unwrap().len(), 1);
    assert_eq!(branch_diff["files"][0]["path"], "src/lib.rs");

    let steer_out = dispatch(
        &ctx,
        &desktop,
        "task_steer",
        json!({
            "id": task_id,
            "message": "请升级返回值到 refine_v2",
            "lineAnnotations": [LineAnnotation {
                file: "src/lib.rs".into(),
                old_line: None,
                new_line: Some(2),
                comment: "返回值升级为 seevon_verified_v2".into(),
            }]
        }),
    )
    .await
    .unwrap();
    assert_eq!(steer_out["mode"], "queued");

    // 等待第 2 轮完成并再次通过 D-10 验收回到 AWAITING_APPROVAL
    for _ in 0..160 {
        let wb = ctx.intelligence().workbench_view(&task_id).await.unwrap();
        if wb.checkpoints.len() >= 2 && wb.task.status == TaskStatus::AwaitingApproval {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let wb_turn2 = ctx.intelligence().workbench_view(&task_id).await.unwrap();
    assert_eq!(wb_turn2.checkpoints.len(), 2);
    assert!(wb_turn2.aggregate.is_candidate_verified());
    let turn2_diff = dispatch(
        &ctx,
        &desktop,
        "task_diff",
        json!({ "id": task_id, "scope": "turn", "turnSeq": 2 }),
    )
    .await
    .unwrap();
    assert!(
        turn2_diff["rawPatch"]
            .as_str()
            .unwrap()
            .contains("seevon_verified_v2")
    );

    // 6. 测试任意轮次检查点回退（回退至 Turn #1 后旧验收证据立即失效，VAL-01 门禁阻断未重验交付！）
    dispatch(
        &ctx,
        &desktop,
        "task_revert_checkpoint",
        json!({ "id": task_id, "turnSeq": 1 }),
    )
    .await
    .unwrap();

    let unverified_deliver = dispatch(
        &ctx,
        &desktop,
        "task_land_deliverables",
        json!({ "id": task_id }),
    )
    .await;
    assert!(
        unverified_deliver.is_err(),
        "检查点回退后未重新执行独立验收时，VAL-01 必须拒绝交付"
    );

    // 重新执行 D-10 非 Agent 独立验收 -> 通过！
    let reval = dispatch(
        &ctx,
        &desktop,
        "task_run_validation",
        json!({ "id": task_id }),
    )
    .await
    .unwrap();
    assert!(
        reval["checks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["passed"] == true)
    );

    // 7. 启动本地 Mock Jira + GitLab 服务端，连续两次调用 `task_land_deliverables` 验证全链路幂等性
    let mr_post_count = Arc::new(AtomicUsize::new(0));
    let jira_comment_count = Arc::new(AtomicUsize::new(0));
    let jira_comments_store: Arc<StdMutex<Vec<String>>> = Arc::new(StdMutex::new(Vec::new()));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = listener.local_addr().unwrap();
    {
        let mr_cnt = mr_post_count.clone();
        let jira_cnt = jira_comment_count.clone();
        let comments_mem = jira_comments_store.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let (req, body) = crate::read_full_http_request(&mut stream).await;
                let first = req.lines().next().unwrap_or("");
                let req_body = body.as_str();

                let resp_body = if first
                    .starts_with("GET /api/v4/projects/team%2Fcore/merge_requests")
                {
                    if mr_cnt.load(Ordering::SeqCst) > 0 {
                        serde_json::to_string(&json!([{
                            "id": 501, "iid": 88, "project_id": 12,
                            "title": "改造 greet 模块并验证", "description": "ok", "state": "opened",
                            "author": {"id": 1, "username": "dev", "name": "Dev"},
                            "source_branch": "seevon/task", "target_branch": "main",
                            "created_at": "2026-12-05T10:00:00Z", "updated_at": "2026-12-05T10:00:00Z",
                            "web_url": "http://mock/team/core/-/merge_requests/88",
                            "references": {"full": "team/core!88"}
                        }]))
                        .unwrap()
                    } else {
                        "[]".to_string()
                    }
                } else if first.starts_with("POST /api/v4/projects/team%2Fcore/merge_requests") {
                    mr_cnt.fetch_add(1, Ordering::SeqCst);
                    serde_json::to_string(&json!({
                        "id": 501, "iid": 88, "project_id": 12,
                        "title": "改造 greet 模块并验证", "description": "ok", "state": "opened",
                        "author": {"id": 1, "username": "dev", "name": "Dev"},
                        "source_branch": "seevon/task", "target_branch": "main",
                        "created_at": "2026-12-05T10:00:00Z", "updated_at": "2026-12-05T10:00:00Z",
                        "web_url": "http://mock/team/core/-/merge_requests/88",
                        "references": {"full": "team/core!88"}
                    }))
                    .unwrap()
                } else if first.starts_with("GET /rest/api/2/issue/SV-101") {
                    let stored: Vec<Value> = comments_mem
                        .lock()
                        .unwrap()
                        .iter()
                        .enumerate()
                        .map(|(i, b)| {
                            json!({
                                "id": format!("c-{i}"),
                                "author": {"name": "dev", "displayName": "Dev"},
                                "body": b,
                                "created": "2026-12-05T10:00:00.000+0800",
                                "updated": "2026-12-05T10:00:00.000+0800"
                            })
                        })
                        .collect();
                    serde_json::to_string(&json!({
                        "id": "10100",
                        "key": "SV-101",
                        "fields": {
                            "summary": "greet 验证任务",
                            "status": {"name": "In Progress", "statusCategory": {"key": "indeterminate"}},
                            "issuetype": {"name": "Task"},
                            "project": {"key": "SV", "name": "Seevon"},
                            "created": "2026-12-05T09:00:00.000+0800",
                            "updated": "2026-12-05T10:00:00.000+0800",
                            "comment": {"comments": stored}
                        }
                    }))
                    .unwrap()
                } else if first.starts_with("POST /rest/api/2/issue/SV-101/comment") {
                    jira_cnt.fetch_add(1, Ordering::SeqCst);
                    if let Ok(v) = serde_json::from_str::<Value>(req_body)
                        && let Some(b) = v.get("body").and_then(Value::as_str)
                    {
                        comments_mem.lock().unwrap().push(b.to_string());
                    }
                    serde_json::to_string(&json!({
                        "id": "c-new",
                        "author": {"name": "dev", "displayName": "Dev"},
                        "body": "ok",
                        "created": "2026-12-05T10:01:00.000+0800",
                        "updated": "2026-12-05T10:01:00.000+0800"
                    }))
                    .unwrap()
                } else {
                    "{}".to_string()
                };

                let http_resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp_body.len(),
                    resp_body
                );
                let _ = stream.write_all(http_resp.as_bytes()).await;
            }
        });
    }

    let mut cfg = ctx.config();
    cfg.gitlab.base_url = format!("http://{mock_addr}");
    cfg.jira.base_url = format!("http://{mock_addr}");
    ctx.update_config(cfg).unwrap();
    ctx.set_secret(Service::Gitlab, Secret::Token, "glpat-mock")
        .unwrap();
    ctx.set_secret(Service::Jira, Secret::Token, "jira-pat-mock")
        .unwrap();

    // 第一次交付：应用本地补丁 + 生成测试报告 + 保存知识库页面 + 创建 MR + 回写 Jira 评论 + 自动完成来源待办
    let deliv1 = dispatch(
        &ctx,
        &desktop,
        "task_land_deliverables",
        json!({
            "id": task_id,
            "input": {
                "applyPatchToRepo": true,
                "syncJiraComment": true,
                "completeTask": true
            }
        }),
    )
    .await
    .unwrap();
    assert_eq!(deliv1["task"]["status"], "DELIVERED");
    assert_eq!(deliv1["artifacts"].as_array().unwrap().len(), 4);
    assert_eq!(mr_post_count.load(Ordering::SeqCst), 1);
    assert_eq!(jira_comment_count.load(Ordering::SeqCst), 1);

    // 验证本地原仓库已成功打上 Turn #1 的已验证补丁（`seevon_verified_v1`）
    let repo_lib = std::fs::read_to_string(repo.join("src/lib.rs")).unwrap();
    assert!(repo_lib.contains("seevon_verified_v1"));

    // 验证来源待办已自动勾选完成
    let refreshed_todo = ctx.workspace.todo(&todo.id).unwrap().unwrap();
    assert!(refreshed_todo.done);

    // 第二次重复点击交付（相同 `candidate_hash`）：验证 100% 幂等，绝不二次 POST MR 或二次发表 Jira 评论！
    let deliv2 = dispatch(
        &ctx,
        &desktop,
        "task_land_deliverables",
        json!({
            "id": task_id,
            "input": {
                "applyPatchToRepo": true,
                "syncJiraComment": true,
                "completeTask": true
            }
        }),
    )
    .await
    .unwrap();
    assert_eq!(deliv2["task"]["status"], "DELIVERED");
    assert_eq!(
        mr_post_count.load(Ordering::SeqCst),
        1,
        "重试交付严禁重复创建 MR"
    );
    assert_eq!(
        jira_comment_count.load(Ordering::SeqCst),
        1,
        "重试交付严禁重复发表 Jira 评论"
    );

    // 8. 验证工作记录（日报素材）自动归集已交付任务并带 `[Agent 协同]` 标注
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let worklog = crate::worklog::daily_worklog(&ctx, &today).await.unwrap();
    assert!(
        worklog
            .events
            .iter()
            .any(|e| e.system == "task" && e.title.contains("[Agent 协同]"))
    );

    // 9. 校验流式 IPC 接收到的事件序列严格单调递增且覆盖核心生命周期事件
    tokio::time::sleep(Duration::from_millis(80)).await;
    let _ = stop_tx.send(true);
    daemon_srv.shutdown();

    let events = streamed_types.lock().unwrap().clone();
    assert!(!events.is_empty(), "流式 IPC 订阅必须实时收到任务事件");
    for pair in events.windows(2) {
        assert!(pair[1].0 > pair[0].0, "流式事件 seq 必须严格单调递增");
    }
    let event_names: Vec<&str> = events.iter().map(|(_, t)| t.as_str()).collect();
    for expected_ev in [
        "task.created",
        "context.captured",
        "turn.started",
        "checkpoint.captured",
        "validation.completed",
        "delivery.confirmed",
    ] {
        assert!(
            event_names.contains(&expected_ev),
            "流式事件缺失 `{expected_ev}`，实际：{event_names:?}"
        );
    }
}

#[tokio::test]
async fn governed_workflow_parallel_dag_integrates_sub_worktrees_and_passes_independent_validator()
{
    let tmp = tempfile::tempdir().unwrap();
    let paths = AppPaths::from_home(tmp.path().join("seevon-dag"));
    let ctx = AppContext::open(
        paths.clone(),
        Store::File(paths.dev_credentials_file()),
        Arc::new(NoopEventSink),
        false,
    )
    .unwrap();
    ctx.mark_as_daemon_host();

    let repo = tmp.path().join("fullstack-repo");
    std::fs::create_dir_all(repo.join("crates")).unwrap();
    std::fs::create_dir_all(repo.join("apps")).unwrap();
    run_git(&repo, &["init", "-b", "main"]).await;
    run_git(&repo, &["config", "user.name", "Test User"]).await;
    run_git(&repo, &["config", "user.email", "test@example.com"]).await;
    std::fs::write(repo.join("crates/api.rs"), "// base api\n").unwrap();
    std::fs::write(repo.join("apps/ui.ts"), "// base ui\n").unwrap();
    std::fs::write(
        repo.join("check_fullstack.py"),
        "import pathlib, sys\napi = pathlib.Path('crates/api.rs').read_text()\nui = pathlib.Path('apps/ui.ts').read_text()\nif not ('backend_ready' in api and 'frontend_ready' in ui):\n    print('DEBUG_CHECK:', repr(api), repr(ui))\n    sys.exit(1)\nsys.exit(0)\n",
    )
    .unwrap();
    run_git(&repo, &["add", "-A"]).await;
    run_git(&repo, &["commit", "-m", "init fullstack"]).await;

    // Mock Agent 根据当前工作流节点职责写入各自无重叠的模块目录
    let mock_agent = make_executable_python(
        tmp.path(),
        "mock-dag-agent",
        r#"
import sys, json, pathlib

if "--version" in sys.argv:
    print("claude 2.1.0")
    sys.exit(0)
if "auth" in sys.argv and "status" in sys.argv:
    print(json.dumps({"loggedIn": True, "authMethod": "api_key"}))
    sys.exit(0)

sys.stdout.write(json.dumps({"type": "system", "subtype": "init", "session_id": "sess-dag"}) + "\n")
sys.stdout.flush()

while True:
    raw = sys.stdin.readline()
    if not raw:
        break
    frame = json.loads(raw.strip())
    if frame.get("type") == "user":
        prompt = frame["message"]["content"][0]["text"]
        if "当前节点职责：`核心/后端模块开发" in prompt:
            pathlib.Path("crates/api.rs").write_text("pub const API: &str = \"backend_ready\";\n")
            summary = "后端模块实现完成"
        elif "当前节点职责：`界面/调用侧开发" in prompt:
            pathlib.Path("apps/ui.ts").write_text("export const UI = 'frontend_ready';\n")
            summary = "前端模块实现完成"
        else:
            summary = "规划或汇总检查完成"
        sys.stdout.write(json.dumps({
            "type": "assistant",
            "session_id": "sess-dag",
            "message": {"content": [{"type": "text", "text": summary}]}
        }) + "\n")
        sys.stdout.write(json.dumps({
            "type": "result",
            "subtype": "success",
            "is_error": False,
            "session_id": "sess-dag"
        }) + "\n")
        sys.stdout.flush()
"#,
    );

    let desktop = CallerInfo::desktop();
    let prof = dispatch(
        &ctx,
        &desktop,
        "agent_profile_save",
        json!({
            "input": {
                "name": "DAG Builder",
                "providerType": "claude_code",
                "executablePath": mock_agent.to_string_lossy(),
                "apiKey": "sk-ant-dag-key-1234",
                "enabled": true
            }
        }),
    )
    .await
    .unwrap();
    let pid = prof["id"].as_str().unwrap().to_string();

    let created = dispatch(
        &ctx,
        &desktop,
        "task_create",
        json!({
            "input": {
                "title": "并行全栈交付测试",
                "submit": true,
                "spec": TaskSpec {
                    objective: "并行实现前后端并通过全栈独立验收".into(),
                    track: ExecutionTrack::GovernedWorkflow,
                    workflow_id: "parallel-fullstack-v1".into(),
                    default_profile_id: Some(pid),
                    approval: TaskApprovalPolicy {
                        plan_required: false,
                        delivery_required: false,
                    },
                    execution: TaskExecutionConfig {
                        workspace_path: Some(repo.to_string_lossy().to_string()),
                        max_parallel_nodes: 2,
                        validation_commands: vec![vec!["/usr/bin/python3".into(), "check_fullstack.py".into()]],
                        ..Default::default()
                    },
                    deliverables: vec![DeliverableKind::Patch, DeliverableKind::TestReport],
                    ..Default::default()
                }
            }
        }),
    )
    .await
    .unwrap();
    let task_id = created["id"].as_str().unwrap().to_string();

    let final_st = wait_for_status(&ctx, &task_id, &[TaskStatus::Delivered]).await;
    assert_eq!(final_st, TaskStatus::Delivered);

    let wb = ctx.intelligence().workbench_view(&task_id).await.unwrap();
    assert!(
        wb.node_attempts
            .iter()
            .any(|n| n.node_id == "backend" && n.status == "succeeded"),
        "应记录并行子节点 backend 成功轨迹：{:?}",
        wb.node_attempts
    );
    assert!(
        wb.node_attempts
            .iter()
            .any(|n| n.node_id == "frontend" && n.status == "succeeded"),
        "应记录并行子节点 frontend 成功轨迹：{:?}",
        wb.node_attempts
    );
    assert!(wb.latest_validation.as_ref().unwrap().is_passed());
    assert_eq!(wb.artifacts.len(), 2);
}
