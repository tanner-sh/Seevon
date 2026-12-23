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
    { let mut _c = ctx.config(); _c.intelligence.enabled = true; ctx.update_config(_c).unwrap(); }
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

    // Revalidating the same tree must keep a single approval and the original id.
    let pending = |wb: &super::TaskWorkbenchView| {
        wb.approvals
            .iter()
            .filter(|a| {
                a.subject_type == "delivery" && a.status == seevon_domain::ApprovalStatus::Pending
            })
            .map(|a| a.id.clone())
            .collect::<Vec<_>>()
    };
    let before = pending(&ctx.intelligence().workbench_view(&task_id).await.unwrap());
    assert_eq!(before.len(), 1);
    dispatch(
        &ctx,
        &desktop,
        "task_run_validation",
        json!({"id": task_id}),
    )
    .await
    .unwrap();
    let wb = ctx.intelligence().workbench_view(&task_id).await.unwrap();
    assert_eq!(pending(&wb), before);
    let decision = json!({"id":task_id, "approvalId":before[0], "approved":true, "expectedRevision":wb.task.revision});
    let approved = dispatch(
        &ctx,
        &CallerInfo::cli(false),
        "task_decide_approval",
        decision.clone(),
    )
    .await
    .unwrap();
    assert_eq!(approved["status"], "DELIVERING");
    assert_eq!(
        dispatch(&ctx, &desktop, "task_decide_approval", decision)
            .await
            .unwrap(),
        approved
    );
    let held = super::deliverable::lock_delivery(&ctx, &task_id).unwrap();
    for method in ["task_recover_delivery", "task_land_deliverables"] {
        assert!(
            dispatch(&ctx, &desktop, method, json!({"id":task_id}))
                .await
                .is_err()
        );
    }
    let wb = ctx.intelligence().workbench_view(&task_id).await.unwrap();
    assert_eq!(wb.task.status, TaskStatus::Delivering);
    assert_eq!(
        wb.approvals
            .iter()
            .find(|a| a.id == before[0])
            .unwrap()
            .actor
            .as_deref(),
        Some("seevon-cli")
    );
    drop(held);
    let recovered = dispatch(
        &ctx,
        &desktop,
        "task_recover_delivery",
        json!({"id":task_id}),
    )
    .await
    .unwrap();
    assert_eq!(recovered["status"], "VERIFYING");
    let conflict = dispatch(
        &ctx,
        &desktop,
        "task_land_deliverables",
        json!({
            "id":task_id, "input":{"deliverables":["patch"],"applyPatchToRepo":true,
            "targetRepoPath":tmp.path().join("missing-target")}
        }),
    )
    .await;
    assert!(conflict.is_err());
    let wb = ctx.intelligence().workbench_view(&task_id).await.unwrap();
    assert_eq!(wb.task.status, TaskStatus::Verifying);
    assert!(wb.artifacts.is_empty());
    assert!(wb.task.revision > recovered["revision"].as_u64().unwrap() as u32);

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
    dag_case("ok").await;
}

#[tokio::test]
async fn dag_requires_explicit_review_completion() {
    dag_case("eof").await;
}
#[tokio::test]
async fn dag_blocks_rejected_review() {
    dag_case("changes").await;
}
#[tokio::test]
async fn dag_routes_input_to_own_session() {
    dag_case("ask").await;
}
#[tokio::test]
async fn dag_preserves_both_sides_of_conflict() {
    dag_case("conflict").await;
}

#[tokio::test]
async fn dag_replies_are_scoped_and_idempotent() {
    dag_case("dual").await;
}

#[tokio::test]
async fn dag_revise_approve_and_reuse() {
    dag_case("dynamic").await;
}

#[tokio::test]
async fn dag_retry_only_restarts_failed_review() {
    dag_case("retry").await;
}

#[tokio::test]
async fn dag_cancel_closes_pending_children() {
    dag_case("cancel").await;
}

#[tokio::test]
async fn dag_time_budget_keeps_unconfirmed_workspace() {
    dag_case("timeout").await;
}

#[tokio::test]
async fn dag_rework_blocks_until_explicit_resolution() {
    dag_case("rework").await;
}

#[tokio::test]
async fn dag_cleanup_protects_untracked_files_and_replays_receipts() {
    dag_case("resource").await;
}

async fn wait_for_idle_workbench(ctx: &Arc<AppContext>, id: &str) -> super::TaskWorkbenchView {
    tokio::time::timeout(Duration::from_secs(7), async {
        loop {
            let wb = ctx.intelligence().workbench_view(id).await.unwrap();
            if !wb.session_live {
                break wb;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn dag_rejects_late_report_and_stale_hash() {
    dag_case("late").await;
}

#[tokio::test]
async fn dag_reopen_reconciles_running_attempt_and_retains_outputs() {
    dag_case("reopen").await;
}

#[tokio::test]
#[ignore = "Local paired timing sample with mock agents, no real credentials"]
async fn controlled_orchestration_comparison() {
    for pair in 1..=10 {
        let mut cases = ["sample-fixed", "sample-dynamic"];
        if pair % 2 == 0 {
            cases.reverse();
        }
        for case in cases {
            let start = std::time::Instant::now();
            dag_case(case).await;
            println!("SEEVON_LOCAL {pair} {case} {}", start.elapsed().as_millis());
        }
    }
}

#[tokio::test]
#[ignore = "Local repeated fault-injection matrix (5x4=20) with mock agents, no real credentials"]
async fn controlled_fault_injection_matrix() {
    for round in 1..=4 {
        for case in ["retry", "reopen", "conflict", "late", "dual"] {
            let start = std::time::Instant::now();
            dag_case(case).await;
            println!(
                "SEEVON_FAULT {round} {case} ok {}",
                start.elapsed().as_millis()
            );
        }
    }
}

async fn dag_case(case: &str) {
    let tmp = tempfile::tempdir().unwrap();
    let paths = AppPaths::from_home(tmp.path().join("seevon-dag"));
    let ctx = AppContext::open(
        paths.clone(),
        Store::File(paths.dev_credentials_file()),
        Arc::new(NoopEventSink),
        false,
    )
    .unwrap();
    { let mut _c = ctx.config(); _c.intelligence.enabled = true; ctx.update_config(_c).unwrap(); }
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
        &r#"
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
        if "CASE_NAME" == "timeout" and "当前节点职责：`核心/后端" in prompt:
            import time
            time.sleep(12)
        if "CASE_NAME" in ("dual","cancel") and ("当前节点职责：`核心/后端" in prompt or "当前节点职责：`界面/" in prompt):
            import select
            print(json.dumps({"type":"control_request","request_id":"req-test","request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","input":{"questions":[{"question":"接口版本？","id":"q1"}]}}}),flush=True)
            want="v2" if "当前节点职责：`核心/后端" in prompt else "v3"
            if not select.select([sys.stdin],[],[],8)[0] or want not in sys.stdin.readline():
                sys.exit(18)
        if "CASE_NAME" in ("dynamic","sample-dynamic") and "当前节点职责：`只读规划" in prompt:
            nodes = [{"id":"backend","title":"核心/后端模块开发","role":"developer","objective":"api","writePaths":["crates"]},
                     {"id":"frontend","title":"界面/调用侧开发","role":"developer","objective":"ui","writePaths":["apps"]}]
            if "补测方法" in prompt:
                nodes.append({"id":"extra","title":"补测","role":"qa","objective":"check","dependsOn":["backend"],"writePaths":["tests"]})
            summary = json.dumps({"summary":"真实实施方案","nodes":nodes}, ensure_ascii=False)
        elif "当前节点职责：`核心/后端模块开发" in prompt:
            pathlib.Path("crates/api.rs").write_text("pub const API: &str = \"backend_ready\";\n")
            if "CASE_NAME" == "ask":
                import select
                print(json.dumps({"type":"control_request","request_id":"req-test","request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","input":{"questions":[{"question":"接口版本？","id":"q1"}]}}}),flush=True)
                if not select.select([sys.stdin],[],[],3)[0] or "v2" not in sys.stdin.readline():
                    print(json.dumps({"type":"result","is_error":True,"result":"missing callback"}),flush=True)
                    break
            summary = "后端模块实现完成"
        elif "当前节点职责：`界面/调用侧开发" in prompt:
            pathlib.Path("apps/ui.ts").write_text("export const UI = 'frontend_ready';\n")
            if "CASE_NAME" == "conflict":
                pathlib.Path("crates/api.rs").write_text("conflict\n")
            summary = "前端模块实现完成"
        elif "当前节点职责：`补测" in prompt:
            import select
            print(json.dumps({"type":"control_request","request_id":"req-peer","request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","input":{"questions":[{"header":"@node:backend","question":"请提供上游产物","id":"p1"}]}}}),flush=True)
            if not select.select([sys.stdin],[],[],4)[0] or "backend @" not in sys.stdin.readline():
                sys.exit(19)
            summary = "已核实直接依赖"
        elif "当前节点职责：`独立只读语义审查" in prompt:
            if "CASE_NAME" == "eof" or ("CASE_NAME" == "retry" and not pathlib.Path(".seevon/resumed").exists()):
                sys.exit(17)
            summary = json.dumps({"decision":"changes_requested","summary":"接口契约不兼容"}) if "CASE_NAME" == "changes" else json.dumps({"decision":"approved","summary":"接口符合约定"})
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
"#.replace("CASE_NAME", case),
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
                    workflow_id: if matches!(case,"dynamic"|"sample-dynamic") { "dynamic-v1" } else { "parallel-fullstack-v1" }.into(),
                    default_profile_id: Some(pid),
                    approval: TaskApprovalPolicy {
                        plan_required: case.starts_with("sample-"),
                        delivery_required: case.starts_with("sample-") || matches!(case,"rework"|"reopen"|"late"),
                    },
                    execution: TaskExecutionConfig {
                        workspace_path: Some(repo.to_string_lossy().to_string()),
                        max_parallel_nodes: 2,
                        max_duration_seconds: if case=="timeout"{3}else{3600},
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

    if case.starts_with("sample-") {
        wait_for_status(&ctx, &task_id, &[TaskStatus::AwaitingApproval]).await;
        let wb = ctx.intelligence().workbench_view(&task_id).await.unwrap();
        let approval = wb
            .approvals
            .iter()
            .find(|a| a.subject_type == "plan")
            .unwrap();
        ctx.intelligence()
            .decide_approval(
                &desktop,
                &task_id,
                approval.id.clone(),
                Some(1),
                true,
                None,
                None,
            )
            .await
            .unwrap();
        wait_for_status(&ctx, &task_id, &[TaskStatus::AwaitingApproval]).await;
        let wb = wait_for_idle_workbench(&ctx, &task_id).await;
        assert_eq!(
            wb.node_attempts
                .iter()
                .filter(|a| a.role == "developer")
                .count(),
            2
        );
        assert!(wb.delivery_ready && wb.aggregate.is_candidate_verified());
        assert!(wb.artifacts.is_empty());
        return;
    }
    if matches!(case, "late" | "reopen") {
        use seevon_domain::{TaskCommand, WorkflowChange};
        wait_for_status(&ctx, &task_id, &[TaskStatus::AwaitingApproval]).await;
        let wb = wait_for_idle_workbench(&ctx, &task_id).await;
        let mut reviewer = wb
            .node_attempts
            .iter()
            .find(|n| n.role == "reviewer")
            .unwrap()
            .clone();
        let prior = reviewer.clone();
        let mut run = wb.latest_run.unwrap();
        let original = wb.aggregate.candidate_hash.clone().unwrap();
        assert!(!wb.aggregate.review_passes("wrong-hash"));
        let cmd = |command| ctx.workspace.execute_task_command(&task_id, None, command);
        // Simulate a daemon stopping after the second review starts, before its result is committed.
        cmd(TaskCommand::Reschedule {
            expected_revision: wb.task.revision,
            change: WorkflowChange::Retry {
                node_id: reviewer.node_id.clone(),
                id: "retry".into(),
                fresh: true,
            },
        })
        .unwrap();
        run.id = "interrupted".into();
        run.attempt += 1;
        run.started_at += 100;
        run.updated_at += 100;
        run.status = "running".into();
        ctx.workspace.save_workflow_run(&run).unwrap();
        reviewer.id = "interrupted-reviewer".into();
        reviewer.run_id = run.id.clone();
        reviewer.attempt += 1;
        reviewer.status = "running".into();
        reviewer.finished_at = None;
        reviewer.output_hash = None;
        cmd(TaskCommand::Workflow {
            change: WorkflowChange::Attempt {
                record: Box::new(reviewer),
            },
        })
        .unwrap();
        if case == "late" {
            assert!(
                cmd(TaskCommand::Workflow {
                    change: WorkflowChange::Review {
                        candidate: original,
                        version: 1,
                        attempt_id: prior.id.clone(),
                        approved: true,
                        summary: "late".into()
                    }
                })
                .is_err()
            );
            assert!(
                cmd(TaskCommand::Workflow {
                    change: WorkflowChange::Attempt {
                        record: Box::new(prior)
                    }
                })
                .is_err()
            );
            let latest = ctx.intelligence().workbench_view(&task_id).await.unwrap();
            assert!(!latest.delivery_ready);
        } else {
            let other = AppContext::open(
                paths.clone(),
                Store::File(paths.dev_credentials_file()),
                Arc::new(NoopEventSink),
                false,
            )
            .unwrap();
    { let mut _c = other.config(); _c.intelligence.enabled = true; other.update_config(_c).unwrap(); }
            other.mark_as_daemon_host();
            other
                .intelligence()
                .recover_unfinished_runs()
                .await
                .unwrap();
            wait_for_status(&other, &task_id, &[TaskStatus::Failed]).await;
            let latest = wait_for_idle_workbench(&other, &task_id).await;
            assert!(
                latest
                    .node_attempts
                    .iter()
                    .any(|a| a.id == "interrupted-reviewer" && a.status == "unknown")
            );
            assert!(!latest.delivery_ready);
            for a in latest
                .node_attempts
                .iter()
                .filter(|a| a.role == "developer")
            {
                assert!(Path::new(a.worktree_path.as_deref().unwrap()).exists());
                assert_eq!(a.attempt, 1);
            }
        }
        return;
    }
    if case == "cancel" || case == "timeout" {
        if case == "cancel" {
            wait_for_status(&ctx, &task_id, &[TaskStatus::NeedsInput]).await;
            ctx.intelligence()
                .cancel_task(&task_id, None)
                .await
                .unwrap();
            wait_for_status(&ctx, &task_id, &[TaskStatus::Cancelled]).await;
        } else {
            wait_for_status(&ctx, &task_id, &[TaskStatus::Failed]).await;
        }
        let wb = wait_for_idle_workbench(&ctx, &task_id).await;
        assert!(wb.artifacts.is_empty());
        assert!(!wb.delivery_ready);
        assert!(wb.node_attempts.iter().all(|a| a.finished_at.is_some()));
        assert!(wb.aggregate.requests().all(|r| r.status == "expired"));
        if case == "timeout" {
            let a = wb
                .node_attempts
                .iter()
                .find(|a| a.node_id == "backend")
                .unwrap();
            assert_eq!(a.status, "unknown");
            assert!(Path::new(a.worktree_path.as_deref().unwrap()).exists());
        }
        return;
    }
    if case == "rework" {
        wait_for_status(&ctx, &task_id, &[TaskStatus::AwaitingApproval]).await;
        let wb = wait_for_idle_workbench(&ctx, &task_id).await;
        let hash = wb.aggregate.candidate_hash.unwrap();
        let op = json!({"id":task_id,"input":{"action":"rework","nodeId":"backend","revision":wb.task.revision,"candidate":hash,"message":"补充错误处理","annotations":[]}});
        dispatch(&ctx, &desktop, "task_coordinate", op.clone())
            .await
            .unwrap();
        assert!(
            dispatch(&ctx, &desktop, "task_coordinate", op)
                .await
                .is_err()
        );
        wait_for_status(&ctx, &task_id, &[TaskStatus::Verifying]).await;
        let wb = wait_for_idle_workbench(&ctx, &task_id).await;
        assert_eq!(
            wb.node_attempts
                .iter()
                .filter(|a| a.node_id == "backend")
                .count(),
            2
        );
        assert_eq!(
            wb.node_attempts
                .iter()
                .filter(|a| a.node_id == "frontend")
                .count(),
            1
        );
        assert!(!wb.delivery_ready);
        assert!(ctx.intelligence().run_validation(&task_id).await.is_err());
        let id = wb
            .aggregate
            .workflow
            .iter()
            .find_map(|e| {
                if let seevon_domain::WorkflowChange::Feedback { id, .. } = e {
                    Some(id)
                } else {
                    None
                }
            })
            .unwrap();
        let op = json!({"id":task_id,"input":{"action":"resolve","id":id,"candidate":wb.aggregate.candidate_hash}});
        assert!(
            dispatch(
                &ctx,
                &CallerInfo::mcp("worker", None),
                "task_coordinate",
                op.clone()
            )
            .await
            .is_err()
        );
        dispatch(&ctx, &desktop, "task_coordinate", op)
            .await
            .unwrap();
        ctx.intelligence().run_validation(&task_id).await.unwrap();
        let wb = ctx.intelligence().workbench_view(&task_id).await.unwrap();
        assert!(wb.delivery_ready);
        assert_eq!(wb.task.status, TaskStatus::AwaitingApproval);
        return;
    }
    if case == "dual" {
        let requests = tokio::time::timeout(Duration::from_secs(7), async {
            loop {
                let wb = ctx.intelligence().workbench_view(&task_id).await.unwrap();
                let pending: Vec<_> = wb
                    .aggregate
                    .requests()
                    .filter(|r| r.status == "pending")
                    .cloned()
                    .collect();
                if pending.len() == 2 {
                    break pending;
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(requests[0].provider_id, requests[1].provider_id);
        assert_ne!(requests[0].attempt_id, requests[1].attempt_id);
        let api = ctx.intelligence();
        assert!(
            api.provide_input(
                &task_id,
                std::collections::HashMap::from([("q1".into(), "v2".into())]),
                None
            )
            .await
            .is_err()
        );
        for r in requests.iter().rev() {
            let value = if r.node_id == "backend" { "v2" } else { "v3" };
            let answer = std::collections::HashMap::from([("q1".into(), value.to_string())]);
            for _ in 0..2 {
                api.reply_to_node(&task_id, &r.id, answer.clone(), None)
                    .await
                    .unwrap();
            }
            assert!(
                api.reply_to_node(
                    &task_id,
                    &r.id,
                    std::collections::HashMap::from([("q1".into(), "no".into())]),
                    None
                )
                .await
                .is_err()
            );
        }
    }
    if case == "dynamic" {
        let api = ctx.intelligence();
        for version in 1..=3 {
            wait_for_status(&ctx, &task_id, &[TaskStatus::AwaitingApproval]).await;
            let wb = api.workbench_view(&task_id).await.unwrap();
            let plan = wb.task.plan.as_ref().unwrap();
            assert_eq!(plan.version, version);
            assert_eq!(plan.summary, "真实实施方案");
            assert!(!plan.frozen);
            if version < 3 {
                assert!(wb.node_attempts.iter().all(|a| a.role != "developer"));
            }
            let approval = wb
                .approvals
                .iter()
                .find(|a| {
                    a.status == seevon_domain::ApprovalStatus::Pending && a.subject_type == "plan"
                })
                .unwrap();
            api.decide_approval(
                &desktop,
                &task_id,
                approval.id.clone(),
                Some(version),
                version != 1,
                Some("修改方案".into()),
                None,
            )
            .await
            .unwrap();
            if version == 1 {
                continue;
            }
            assert!(
                api.decide_approval(
                    &desktop,
                    &task_id,
                    approval.id.clone(),
                    Some(version),
                    false,
                    None,
                    None
                )
                .await
                .is_err()
            );
            wait_for_status(&ctx, &task_id, &[TaskStatus::AwaitingApproval]).await;
            let wb = wait_for_idle_workbench(&ctx, &task_id).await;
            assert!(wb.approvals.iter().any(|a| a.subject_type == "delivery"
                && a.status == seevon_domain::ApprovalStatus::Pending));
            assert!(wb.artifacts.is_empty());
            assert!(wb.aggregate.is_candidate_verified());
            assert_eq!(
                wb.node_attempts
                    .iter()
                    .filter(|a| a.role == "developer")
                    .count(),
                2
            );
            if version == 2 {
                let action = json!({"id":task_id,"input":{"action":"replan","instruction":"补测方法","dynamic":true,"revision":wb.task.revision}});
                dispatch(&ctx, &desktop, "task_coordinate", action.clone())
                    .await
                    .unwrap();
                assert!(
                    dispatch(&ctx, &desktop, "task_coordinate", action)
                        .await
                        .is_err()
                );
            } else {
                assert!(
                    wb.node_attempts
                        .iter()
                        .any(|a| a.node_id == "extra" && a.status == "succeeded")
                );
                assert_eq!(
                    wb.node_attempts
                        .iter()
                        .filter(|a| a.role == "reviewer")
                        .count(),
                    2
                );
            }
        }
        return;
    }
    if case == "retry" {
        wait_for_status(&ctx, &task_id, &[TaskStatus::Failed]).await;
        let wb = ctx.intelligence().workbench_view(&task_id).await.unwrap();
        let main = wb.latest_run.unwrap().worktree_path.unwrap();
        std::fs::write(Path::new(&main).join(".seevon/resumed"), "").unwrap();
        ctx.intelligence()
            .retry_task(&task_id, Some(wb.task.revision))
            .await
            .unwrap();
    }
    if case == "ask" {
        wait_for_status(&ctx, &task_id, &[TaskStatus::NeedsInput]).await;
        ctx.intelligence()
            .provide_input(
                &task_id,
                std::collections::HashMap::from([("q1".into(), "v2".into())]),
                None,
            )
            .await
            .unwrap();
    }
    if matches!(case, "changes" | "eof" | "conflict") {
        let st =
            wait_for_status(&ctx, &task_id, &[TaskStatus::Failed, TaskStatus::Delivered]).await;
        let wb = ctx.intelligence().workbench_view(&task_id).await.unwrap();
        assert_eq!(st, TaskStatus::Failed);
        assert!(wb.artifacts.is_empty());
        if case == "conflict" {
            for id in ["backend", "frontend"] {
                let a = wb.node_attempts.iter().find(|n| n.node_id == id).unwrap();
                assert!(Path::new(a.worktree_path.as_ref().unwrap()).exists());
                run_git(
                    &repo,
                    &["rev-parse", "--verify", a.branch_name.as_deref().unwrap()],
                )
                .await;
            }
            let main = wb.latest_run.unwrap().worktree_path.unwrap();
            assert_eq!(
                std::fs::read_to_string(Path::new(&main).join("crates/api.rs")).unwrap(),
                "// base api\n"
            );
        }
        return;
    }
    let final_st = wait_for_status(&ctx, &task_id, &[TaskStatus::Delivered]).await;
    assert_eq!(final_st, TaskStatus::Delivered);

    if case == "resource" {
        let wb = wait_for_idle_workbench(&ctx, &task_id).await;
        let a = wb
            .node_attempts
            .iter()
            .find(|a| a.node_id == "backend")
            .unwrap();
        let path = Path::new(a.worktree_path.as_deref().unwrap());
        let owned = path.join("notes.txt");
        let preview = json!({"id":task_id,"input":{"action":"resources"}});
        let patch = json!({"id":task_id,"input":{"action":"patch","attemptId":a.id}});
        assert!(
            dispatch(&ctx, &desktop, "task_coordinate", patch)
                .await
                .unwrap()["patch"]
                .as_str()
                .unwrap()
                .contains("backend_ready")
        );
        let release = json!({"id":task_id,"input":{"action":"release","attemptId":a.id}});
        assert!(
            dispatch(
                &ctx,
                &CallerInfo::mcp("worker", None),
                "task_coordinate",
                release.clone()
            )
            .await
            .is_err()
        );
        std::fs::write(&owned, "user content").unwrap();
        assert!(
            dispatch(&ctx, &desktop, "task_coordinate", release.clone())
                .await
                .is_err()
        );
        assert_eq!(std::fs::read_to_string(&owned).unwrap(), "user content");
        std::fs::remove_file(&owned).unwrap();
        let resources = dispatch(&ctx, &desktop, "task_coordinate", preview)
            .await
            .unwrap();
        assert_eq!(resources.as_array().unwrap().len(), 2);
        for _ in 0..2 {
            dispatch(&ctx, &desktop, "task_coordinate", release.clone())
                .await
                .unwrap();
        }
        assert!(!path.exists());
        assert!(repo.join("crates/api.rs").exists());
    }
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
    assert_eq!(
        wb.node_attempts
            .iter()
            .filter(|n| n.role == "developer")
            .count(),
        2
    );
    assert_eq!(
        wb.node_attempts
            .iter()
            .filter(|n| n.role == "reviewer")
            .count(),
        if case == "retry" { 2 } else { 1 }
    );
}

#[tokio::test]
async fn dag_auto_hibernate_preserves_worktree_and_wakes_with_resume_event() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = AppPaths::from_home(tmp.path().join("seevon-hib"));
    let ctx = AppContext::open(
        paths.clone(),
        Store::File(paths.dev_credentials_file()),
        Arc::new(NoopEventSink),
        false,
    )
    .unwrap();
    { let mut _c = ctx.config(); _c.intelligence.enabled = true; ctx.update_config(_c).unwrap(); }
    ctx.mark_as_daemon_host();

    let repo = tmp.path().join("hib-repo");
    std::fs::create_dir_all(repo.join("crates")).unwrap();
    std::fs::create_dir_all(repo.join("apps")).unwrap();
    run_git(&repo, &["init", "-b", "main"]).await;
    run_git(&repo, &["config", "user.name", "Test User"]).await;
    run_git(&repo, &["config", "user.email", "test@example.com"]).await;
    std::fs::write(repo.join("crates/api.rs"), "// base\n").unwrap();
    std::fs::write(repo.join("apps/ui.ts"), "// base\n").unwrap();
    std::fs::write(
        repo.join("check.py"),
        "import pathlib, sys\nsys.exit(0 if 'backend_ready' in pathlib.Path('crates/api.rs').read_text() and 'frontend_ready' in pathlib.Path('apps/ui.ts').read_text() else 1)\n",
    )
    .unwrap();
    run_git(&repo, &["add", "-A"]).await;
    run_git(&repo, &["commit", "-m", "init"]).await;

    let marker = tmp.path().join("wake.flag");
    let mock_agent = make_executable_python(
        tmp.path(),
        "mock-hib-agent",
        &format!(
            r#"
import sys, json, pathlib, time
if "--version" in sys.argv:
    print("claude 2.1.0"); sys.exit(0)
if "auth" in sys.argv and "status" in sys.argv:
    print(json.dumps({{"loggedIn": True, "authMethod": "api_key"}})); sys.exit(0)
sys.stdout.write(json.dumps({{"type": "system", "subtype": "init", "session_id": "sess-hib"}}) + "\n")
sys.stdout.flush()
marker = pathlib.Path({marker:?})
while True:
    raw = sys.stdin.readline()
    if not raw: break
    frame = json.loads(raw.strip())
    if frame.get("type") == "user":
        prompt = frame["message"]["content"][0]["text"]
        if "当前节点职责：`核心/后端模块开发" in prompt:
            if not marker.exists():
                time.sleep(5)
            pathlib.Path("crates/api.rs").write_text("pub const API: &str = \"backend_ready\";\n")
            summary = "后端完成"
        elif "当前节点职责：`界面/调用侧开发" in prompt:
            pathlib.Path("apps/ui.ts").write_text("export const UI = 'frontend_ready';\n")
            summary = "前端完成"
        elif "当前节点职责：`独立只读语义审查" in prompt:
            summary = json.dumps({{"decision":"approved","summary":"通过"}})
        else:
            summary = "规划完成"
        sys.stdout.write(json.dumps({{"type":"assistant","session_id":"sess-hib","message":{{"content":[{{"type":"text","text":summary}}]}}}}) + "\n")
        sys.stdout.write(json.dumps({{"type":"result","subtype":"success","is_error":False,"session_id":"sess-hib"}}) + "\n")
        sys.stdout.flush()
"#,
            marker = marker.to_string_lossy()
        ),
    );
    let desktop = CallerInfo::desktop();
    let prof = dispatch(
        &ctx,
        &desktop,
        "agent_profile_save",
        json!({"input":{"name":"Hib","providerType":"claude_code","executablePath":mock_agent.to_string_lossy(),"apiKey":"sk-ant-hib-1234","enabled":true}}),
    )
    .await
    .unwrap();
    let pid = prof["id"].as_str().unwrap().to_string();
    let created = dispatch(
        &ctx,
        &desktop,
        "task_create",
        json!({"input":{"title":"自动休眠恢复测试","submit":true,"spec":TaskSpec {
            objective: "测试节点空闲自动休眠与唤醒恢复".into(),
            track: ExecutionTrack::GovernedWorkflow,
            workflow_id: "parallel-fullstack-v1".into(),
            default_profile_id: Some(pid),
            approval: TaskApprovalPolicy { plan_required: false, delivery_required: false },
            execution: TaskExecutionConfig {
                workspace_path: Some(repo.to_string_lossy().to_string()),
                max_parallel_nodes: 2,
                idle_hibernate_seconds: 1,
                validation_commands: vec![vec!["/usr/bin/python3".into(), "check.py".into()]],
                ..Default::default()
            },
            deliverables: vec![DeliverableKind::Patch],
            ..Default::default()
        }}}),
    )
    .await
    .unwrap();
    let task_id = created["id"].as_str().unwrap().to_string();
    wait_for_status(&ctx, &task_id, &[TaskStatus::Paused]).await;
    let wb = wait_for_idle_workbench(&ctx, &task_id).await;
    let hib = wb
        .node_attempts
        .iter()
        .find(|a| a.node_id == "backend" && a.status == "hibernated")
        .expect("backend attempt should hibernate");
    assert!(Path::new(hib.worktree_path.as_deref().unwrap()).exists());
    assert!(
        wb.aggregate
            .workflow
            .iter()
            .any(|e| matches!(e, seevon_domain::WorkflowChange::Hibernated { node_id, .. } if node_id == "backend"))
    );
    // 休眠中的工作区禁止清理回收
    assert!(
        dispatch(
            &ctx,
            &desktop,
            "task_coordinate",
            json!({"id":task_id,"input":{"action":"release","attemptId":hib.id}})
        )
        .await
        .is_err()
    );
    // 写入唤醒标记并从原工作区唤醒
    std::fs::write(&marker, "ok").unwrap();
    dispatch(
        &ctx,
        &desktop,
        "task_coordinate",
        json!({"id":task_id,"input":{"action":"wake","nodeId":"backend","revision":wb.task.revision,"fresh":false}}),
    )
    .await
    .unwrap();
    wait_for_status(&ctx, &task_id, &[TaskStatus::Delivered]).await;
    let done = wait_for_idle_workbench(&ctx, &task_id).await;
    assert!(done.aggregate.workflow.iter().any(|e| matches!(
        e,
        seevon_domain::WorkflowChange::Resumed { node_id, .. } if node_id == "backend"
    )));
    // frontend 已成功应被直接复用，不重复执行
    assert_eq!(
        done.node_attempts
            .iter()
            .filter(|a| a.node_id == "frontend")
            .count(),
        1
    );
}

#[tokio::test]
async fn dag_compare_candidates_evaluates_both_and_promotes_selected_only() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = AppPaths::from_home(tmp.path().join("seevon-cmp"));
    let ctx = AppContext::open(
        paths.clone(),
        Store::File(paths.dev_credentials_file()),
        Arc::new(NoopEventSink),
        false,
    )
    .unwrap();
    { let mut _c = ctx.config(); _c.intelligence.enabled = true; ctx.update_config(_c).unwrap(); }
    ctx.mark_as_daemon_host();

    let repo = tmp.path().join("cmp-repo");
    std::fs::create_dir_all(repo.join("crates")).unwrap();
    run_git(&repo, &["init", "-b", "main"]).await;
    run_git(&repo, &["config", "user.name", "Test User"]).await;
    run_git(&repo, &["config", "user.email", "test@example.com"]).await;
    std::fs::write(
        repo.join("crates/api.rs"),
        "pub fn mode() -> &'static str { \"base\" }\n",
    )
    .unwrap();
    std::fs::write(
        repo.join("check.py"),
        "import pathlib, sys\ntxt = pathlib.Path('crates/api.rs').read_text()\nsys.exit(0 if ('plan_a' in txt or 'plan_b' in txt) else 1)\n",
    )
    .unwrap();
    run_git(&repo, &["add", "-A"]).await;
    run_git(&repo, &["commit", "-m", "init"]).await;

    let mock_agent = make_executable_python(
        tmp.path(),
        "mock-cmp-agent",
        r#"
import sys, json, pathlib
if "--version" in sys.argv:
    print("claude 2.1.0"); sys.exit(0)
if "auth" in sys.argv and "status" in sys.argv:
    print(json.dumps({"loggedIn": True, "authMethod": "api_key"})); sys.exit(0)
sys.stdout.write(json.dumps({"type": "system", "subtype": "init", "session_id": "sess-cmp"}) + "\n")
sys.stdout.flush()
while True:
    raw = sys.stdin.readline()
    if not raw: break
    frame = json.loads(raw.strip())
    if frame.get("type") == "user":
        prompt = frame["message"]["content"][0]["text"]
        if "候选方案 A" in prompt:
            pathlib.Path("crates/api.rs").write_text("pub fn mode() -> &'static str { \"plan_a\" }\n")
            summary = "简洁实现方案 A"
        elif "候选方案 B" in prompt:
            pathlib.Path("crates/api.rs").write_text("pub fn mode() -> &'static str { \"plan_b\" }\n")
            summary = "高性能实现方案 B"
        elif "独立只读语义审查" in prompt:
            summary = json.dumps({"decision":"approved","summary":"胜出方案 B 通过审查"})
        else:
            summary = "双方案对比规划完成"
        sys.stdout.write(json.dumps({"type":"assistant","session_id":"sess-cmp","message":{"content":[{"type":"text","text":summary}]}}) + "\n")
        sys.stdout.write(json.dumps({"type":"result","subtype":"success","is_error":False,"session_id":"sess-cmp"}) + "\n")
        sys.stdout.flush()
"#,
    );
    let desktop = CallerInfo::desktop();
    let prof = dispatch(
        &ctx,
        &desktop,
        "agent_profile_save",
        json!({"input":{"name":"Cmp","providerType":"claude_code","executablePath":mock_agent.to_string_lossy(),"apiKey":"sk-ant-cmp-1234","enabled":true}}),
    )
    .await
    .unwrap();
    let pid = prof["id"].as_str().unwrap().to_string();
    let created = dispatch(
        &ctx,
        &desktop,
        "task_create",
        json!({"input":{"title":"同题多方案比较测试","submit":true,"spec":TaskSpec {
            objective: "比较两套互斥实现并由人工手选其一".into(),
            track: ExecutionTrack::GovernedWorkflow,
            workflow_id: "compare-candidates-v1".into(),
            default_profile_id: Some(pid),
            approval: TaskApprovalPolicy { plan_required: false, delivery_required: false },
            execution: TaskExecutionConfig {
                workspace_path: Some(repo.to_string_lossy().to_string()),
                max_parallel_nodes: 2,
                validation_commands: vec![vec!["/usr/bin/python3".into(), "check.py".into()]],
                ..Default::default()
            },
            deliverables: vec![DeliverableKind::Patch],
            ..Default::default()
        }}}),
    )
    .await
    .unwrap();
    let task_id = created["id"].as_str().unwrap().to_string();
    wait_for_status(&ctx, &task_id, &[TaskStatus::AwaitingApproval]).await;
    let wb = wait_for_idle_workbench(&ctx, &task_id).await;
    assert!(wb.artifacts.is_empty());
    assert!(!wb.delivery_ready);
    let evals: Vec<_> = wb
        .aggregate
        .workflow
        .iter()
        .filter_map(|e| match e {
            seevon_domain::WorkflowChange::CandidateEvaluated {
                node_id,
                attempt_id,
                validation_passed,
                ..
            } => Some((node_id.clone(), attempt_id.clone(), *validation_passed)),
            _ => None,
        })
        .collect();
    assert_eq!(evals.len(), 2);
    assert!(evals.iter().all(|(_, _, ok)| *ok));
    let cand_b = evals
        .iter()
        .find(|(n, _, _)| n == "candidate-b")
        .unwrap()
        .1
        .clone();
    // MCP 不允许替用户选定胜出候选
    let select_op = json!({"id":task_id,"input":{"action":"selectCandidate","revision":wb.task.revision,"nodeId":"candidate-b","attemptId":cand_b}});
    assert!(
        dispatch(
            &ctx,
            &CallerInfo::mcp("bot", None),
            "task_coordinate",
            select_op.clone()
        )
        .await
        .is_err()
    );
    dispatch(&ctx, &desktop, "task_coordinate", select_op)
        .await
        .unwrap();
    wait_for_status(&ctx, &task_id, &[TaskStatus::Delivered]).await;
    let done = wait_for_idle_workbench(&ctx, &task_id).await;
    let main_ws = done.latest_run.unwrap().worktree_path.unwrap();
    assert!(
        std::fs::read_to_string(Path::new(&main_ws).join("crates/api.rs"))
            .unwrap()
            .contains("plan_b")
    );
    // 选定后不重复执行两个候选开发节点
    assert_eq!(
        done.node_attempts
            .iter()
            .filter(|a| a.role == "developer")
            .count(),
        2
    );
}

#[tokio::test]
async fn dag_visual_editor_edit_plan_validates_and_runs_without_llm_planner() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = AppPaths::from_home(tmp.path().join("seevon-edit"));
    let ctx = AppContext::open(
        paths.clone(),
        Store::File(paths.dev_credentials_file()),
        Arc::new(NoopEventSink),
        false,
    )
    .unwrap();
    { let mut _c = ctx.config(); _c.intelligence.enabled = true; ctx.update_config(_c).unwrap(); }
    ctx.mark_as_daemon_host();

    let repo = tmp.path().join("edit-repo");
    std::fs::create_dir_all(repo.join("crates")).unwrap();
    std::fs::create_dir_all(repo.join("tests")).unwrap();
    run_git(&repo, &["init", "-b", "main"]).await;
    run_git(&repo, &["config", "user.name", "Test User"]).await;
    run_git(&repo, &["config", "user.email", "test@example.com"]).await;
    std::fs::write(repo.join("crates/core.rs"), "// base\n").unwrap();
    std::fs::write(repo.join("tests/spec.txt"), "base\n").unwrap();
    std::fs::write(
        repo.join("check.py"),
        "import pathlib, sys\nsys.exit(0 if 'edited_api' in pathlib.Path('crates/core.rs').read_text() and 'edited_qa' in pathlib.Path('tests/spec.txt').read_text() else 1)\n",
    )
    .unwrap();
    run_git(&repo, &["add", "-A"]).await;
    run_git(&repo, &["commit", "-m", "init"]).await;

    let mock_agent = make_executable_python(
        tmp.path(),
        "mock-edit-agent",
        r#"
import sys, json, pathlib
if "--version" in sys.argv:
    print("claude 2.1.0"); sys.exit(0)
if "auth" in sys.argv and "status" in sys.argv:
    print(json.dumps({"loggedIn": True, "authMethod": "api_key"})); sys.exit(0)
sys.stdout.write(json.dumps({"type": "system", "subtype": "init", "session_id": "sess-edit"}) + "\n")
sys.stdout.flush()
while True:
    raw = sys.stdin.readline()
    if not raw: break
    frame = json.loads(raw.strip())
    if frame.get("type") == "user":
        prompt = frame["message"]["content"][0]["text"]
        if "核心实现" in prompt:
            pathlib.Path("crates/core.rs").write_text("pub const V: &str = \"edited_api\";\n")
            summary = "核心完成"
        elif "回归测试" in prompt:
            pathlib.Path("tests/spec.txt").write_text("edited_qa\n")
            summary = "测试完成"
        elif "独立只读语义审查" in prompt:
            summary = json.dumps({"decision":"approved","summary":"可视化计划审查通过"})
        else:
            sys.exit(23)
        sys.stdout.write(json.dumps({"type":"assistant","session_id":"sess-edit","message":{"content":[{"type":"text","text":summary}]}}) + "\n")
        sys.stdout.write(json.dumps({"type":"result","subtype":"success","is_error":False,"session_id":"sess-edit"}) + "\n")
        sys.stdout.flush()
"#,
    );
    let desktop = CallerInfo::desktop();
    let prof = dispatch(
        &ctx,
        &desktop,
        "agent_profile_save",
        json!({"input":{"name":"Edit","providerType":"claude_code","executablePath":mock_agent.to_string_lossy(),"apiKey":"sk-ant-edit-1234","enabled":true}}),
    )
    .await
    .unwrap();
    let pid = prof["id"].as_str().unwrap().to_string();

    // 直接携带可视化编辑器产出的 custom_nodes 创建任务（不应调用 LLM Planner）
    let custom_nodes = vec![
        seevon_domain::PlanNode {
            id: "core-api".into(),
            title: "核心实现".into(),
            objective: "实现核心逻辑".into(),
            role: seevon_domain::RoleKind::Developer,
            depends_on: vec![],
            write_paths: vec!["crates".into()],
            ..Default::default()
        },
        seevon_domain::PlanNode {
            id: "qa-check".into(),
            title: "回归测试".into(),
            objective: "补齐边界测试".into(),
            role: seevon_domain::RoleKind::Qa,
            depends_on: vec!["core-api".into()],
            write_paths: vec!["tests".into()],
            ..Default::default()
        },
    ];
    let created = dispatch(
        &ctx,
        &desktop,
        "task_create",
        json!({"input":{"title":"可视化编辑工作流测试","submit":true,"spec":TaskSpec {
            objective: "通过拖拽式编辑器自定义串行流程".into(),
            track: ExecutionTrack::GovernedWorkflow,
            workflow_id: "dynamic-v1".into(),
            default_profile_id: Some(pid),
            approval: TaskApprovalPolicy { plan_required: true, delivery_required: false },
            execution: TaskExecutionConfig {
                workspace_path: Some(repo.to_string_lossy().to_string()),
                max_parallel_nodes: 2,
                validation_commands: vec![vec!["/usr/bin/python3".into(), "check.py".into()]],
                ..Default::default()
            },
            deliverables: vec![DeliverableKind::Patch],
            custom_nodes,
            ..Default::default()
        }}}),
    )
    .await
    .unwrap();
    let task_id = created["id"].as_str().unwrap().to_string();
    wait_for_status(&ctx, &task_id, &[TaskStatus::AwaitingApproval]).await;
    let wb = ctx.intelligence().workbench_view(&task_id).await.unwrap();
    // 校验非法 editPlan（循环依赖）和 MCP 调用均被拒绝
    let bad_edit = json!({"id":task_id,"input":{"action":"editPlan","revision":wb.task.revision,"summary":"非法","nodes":[
        {"id":"a","title":"A","objective":"x","role":"developer","dependsOn":["b"],"allowedPaths":[],"writePaths":["crates"],"maxAttempts":2,"timeoutSeconds":600},
        {"id":"b","title":"B","objective":"y","role":"developer","dependsOn":["a"],"allowedPaths":[],"writePaths":["tests"],"maxAttempts":2,"timeoutSeconds":600}
    ]}});
    assert!(
        dispatch(&ctx, &desktop, "task_coordinate", bad_edit)
            .await
            .is_err()
    );
    let valid_edit = json!({"id":task_id,"input":{"action":"editPlan","revision":wb.task.revision,"summary":"编辑器修订 v2","nodes":[
        {"id":"core-api","title":"核心实现","objective":"实现核心逻辑","role":"developer","dependsOn":[],"allowedPaths":[],"writePaths":["crates"],"maxAttempts":2,"timeoutSeconds":600},
        {"id":"qa-check","title":"回归测试","objective":"补齐边界测试","role":"qa","dependsOn":["core-api"],"allowedPaths":[],"writePaths":["tests"],"maxAttempts":2,"timeoutSeconds":600}
    ]}});
    assert!(
        dispatch(
            &ctx,
            &CallerInfo::mcp("bot", None),
            "task_coordinate",
            valid_edit.clone()
        )
        .await
        .is_err()
    );
    dispatch(&ctx, &desktop, "task_coordinate", valid_edit)
        .await
        .unwrap();
    let wb2 = tokio::time::timeout(Duration::from_secs(7), async {
        loop {
            let v = ctx.intelligence().workbench_view(&task_id).await.unwrap();
            if v.task.status == TaskStatus::AwaitingApproval
                && v.task.plan.as_ref().is_some_and(|p| p.version == 2)
            {
                break v;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    let plan = wb2.task.plan.as_ref().unwrap();
    assert_eq!(plan.version, 2);
    assert_eq!(plan.summary, "编辑器修订 v2");
    assert!(wb2.node_attempts.iter().all(|a| a.role != "planner"));
    let approval = wb2
        .approvals
        .iter()
        .find(|a| a.status == seevon_domain::ApprovalStatus::Pending && a.subject_type == "plan")
        .unwrap();
    ctx.intelligence()
        .decide_approval(
            &desktop,
            &task_id,
            approval.id.clone(),
            Some(2),
            true,
            None,
            None,
        )
        .await
        .unwrap();
    wait_for_status(&ctx, &task_id, &[TaskStatus::AwaitingApproval]).await;
    let done = wait_for_idle_workbench(&ctx, &task_id).await;
    assert!(done.delivery_ready && done.aggregate.is_candidate_verified());
    assert!(
        done.node_attempts
            .iter()
            .any(|a| a.node_id == "core-api" && a.status == "succeeded")
    );
    assert!(
        done.node_attempts
            .iter()
            .any(|a| a.node_id == "qa-check" && a.status == "succeeded")
    );
    assert!(done.node_attempts.iter().all(|a| a.role != "planner"));
}

#[tokio::test]
async fn subdirectory_agent_and_validator_start_in_selected_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = AppPaths::from_home(tmp.path().join("home"));
    let ctx = AppContext::open(
        paths.clone(),
        Store::File(paths.dev_credentials_file()),
        Arc::new(NoopEventSink),
        false,
    )
    .unwrap();
    { let mut _c = ctx.config(); _c.intelligence.enabled = true; ctx.update_config(_c).unwrap(); }
    ctx.mark_as_daemon_host();
    let (repo, _) = init_repo_with_bare_origin(tmp.path()).await;
    let agent = make_executable_python(
        tmp.path(),
        "mock-subdir",
        r#"
import sys,json,pathlib
if "--version" in sys.argv:
    print("claude 2.1.0"); sys.exit(0)
if "auth" in sys.argv:
    print(json.dumps({"loggedIn":True,"authMethod":"api_key"})); sys.exit(0)
print(json.dumps({"type":"system","subtype":"init","session_id":"session-subdir"}),flush=True)
for raw in sys.stdin:
    if json.loads(raw).get("type")=="user":
        assert pathlib.Path("lib.rs").is_file()
        pathlib.Path("lib.rs").write_text("updated")
        print(json.dumps({"type":"assistant","message":{"content":[{"type":"text","text":"updated"}]}}),flush=True)
        print(json.dumps({"type":"result","is_error":False,"result":"updated"}),flush=True)
"#,
    );
    let caller = CallerInfo::desktop();
    let profile = dispatch(&ctx,&caller,"agent_profile_save",json!({"input":{
        "name":"Subdirectory agent","providerType":"claude_code","roleDefault":"developer","executablePath":agent,"enabled":true
    }})).await.unwrap();
    let task = ctx
        .intelligence()
        .create_task(seevon_workspace::CreateTaskInput {
            title: None,
            submit: true,
            spec: TaskSpec {
                objective: "modify lib.rs".into(),
                default_profile_id: Some(profile["id"].as_str().unwrap().into()),
                execution: TaskExecutionConfig {
                    workspace_path: Some(repo.join("src").to_string_lossy().into_owned()),
                    validation_commands: vec![vec![
                        "/usr/bin/python3".into(),
                        "-c".into(),
                        "import pathlib; assert pathlib.Path('lib.rs').read_text()=='updated'"
                            .into(),
                    ]],
                    allowed_paths: vec!["lib.rs".into()],
                    ..Default::default()
                },
                ..Default::default()
            },
        })
        .await
        .unwrap();
    wait_for_status(&ctx, &task.id, &[TaskStatus::AwaitingApproval]).await;
    let wb = ctx.intelligence().workbench_view(&task.id).await.unwrap();
    assert!(wb.latest_validation.unwrap().is_passed());
    let diff = dispatch(
        &ctx,
        &caller,
        "task_diff",
        json!({"id":task.id,"scope":"branch"}),
    )
    .await
    .unwrap();
    assert_eq!(diff["files"][0]["path"], "src/lib.rs");
    assert_ne!(
        std::fs::read_to_string(repo.join("src/lib.rs")).unwrap(),
        "updated"
    );
}

#[tokio::test]
async fn explicit_scratch_never_inherits_default_and_plain_folders_are_not_writable() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = AppPaths::from_home(tmp.path().join("home"));
    let ctx = AppContext::open(
        paths.clone(),
        Store::File(paths.dev_credentials_file()),
        Arc::new(NoopEventSink),
        false,
    )
    .unwrap();
    { let mut _c = ctx.config(); _c.intelligence.enabled = true; ctx.update_config(_c).unwrap(); }
    ctx.mark_as_daemon_host();
    let mut cfg = ctx.config();
    cfg.intelligence.default_workspace_path = tmp.path().display().to_string();
    ctx.update_config(cfg).unwrap();
    let mut spec = TaskSpec {
        objective: "draft".into(),
        checkout_mode: CheckoutMode::ScratchWorkspace,
        ..Default::default()
    };
    let task = ctx
        .intelligence()
        .create_task(seevon_workspace::CreateTaskInput {
            title: None,
            spec: spec.clone(),
            submit: false,
        })
        .await
        .unwrap();
    assert!(task.spec.execution.workspace_path.is_none());
    spec.checkout_mode = CheckoutMode::InPlaceLocal;
    let result = ctx
        .intelligence()
        .create_task(seevon_workspace::CreateTaskInput {
            title: None,
            spec,
            submit: true,
        })
        .await;
    assert!(result.is_err());
    assert!(!tmp.path().join(".seevon").exists());
}

#[tokio::test]
async fn in_place_local_followup_succeeds_after_head_advances() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = AppPaths::from_home(tmp.path().join("home"));
    let ctx = AppContext::open(
        paths.clone(),
        Store::File(paths.dev_credentials_file()),
        Arc::new(NoopEventSink),
        false,
    )
    .unwrap();
    { let mut _c = ctx.config(); _c.intelligence.enabled = true; ctx.update_config(_c).unwrap(); }
    ctx.mark_as_daemon_host();
    let (repo, _) = init_repo_with_bare_origin(tmp.path()).await;
    let initial_head = String::from_utf8(
        tokio::process::Command::new("git")
            .current_dir(&repo)
            .args(["rev-parse", "HEAD"])
            .output()
            .await
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string();

    let agent = make_executable_python(
        tmp.path(),
        "mock-inplace-commit",
        r#"
import sys, json, pathlib, subprocess
if "--version" in sys.argv:
    print("claude 2.1.0"); sys.exit(0)
if "auth" in sys.argv:
    print(json.dumps({"loggedIn": True, "authMethod": "api_key"})); sys.exit(0)
print(json.dumps({"type": "system", "subtype": "init", "session_id": "session-inplace"}), flush=True)
for raw in sys.stdin:
    msg = json.loads(raw)
    if msg.get("type") == "user":
        text = str(msg)
        if "followup-turn" in text:
            pathlib.Path("src/lib.rs").write_text("turn-2\n")
            out = "turn-2-done"
        else:
            pathlib.Path("src/lib.rs").write_text("turn-1\n")
            subprocess.run(["git", "add", "src/lib.rs"], check=True)
            subprocess.run(["git", "commit", "-m", "turn 1 commit"], check=True)
            out = "turn-1-done"
        print(json.dumps({"type": "assistant", "message": {"content": [{"type": "text", "text": out}]}}), flush=True)
        print(json.dumps({"type": "result", "is_error": False, "result": out}), flush=True)
"#,
    );
    let caller = CallerInfo::desktop();
    let profile = dispatch(
        &ctx,
        &caller,
        "agent_profile_save",
        json!({"input": {
            "name": "In-place agent",
            "providerType": "claude_code",
            "roleDefault": "developer",
            "executablePath": agent,
            "enabled": true
        }}),
    )
    .await
    .unwrap();

    let task = ctx
        .intelligence()
        .create_task(seevon_workspace::CreateTaskInput {
            title: None,
            submit: true,
            spec: TaskSpec {
                objective: "first turn commits in place".into(),
                checkout_mode: CheckoutMode::InPlaceLocal,
                default_profile_id: Some(profile["id"].as_str().unwrap().into()),
                execution: TaskExecutionConfig {
                    workspace_path: Some(repo.to_string_lossy().into_owned()),
                    base_commit: Some(initial_head.clone()),
                    validation_commands: vec![vec![
                        "/usr/bin/python3".into(),
                        "-c".into(),
                        "import pathlib; assert pathlib.Path('src/lib.rs').exists()".into(),
                    ]],
                    ..Default::default()
                },
                ..Default::default()
            },
        })
        .await
        .unwrap();

    wait_for_status(&ctx, &task.id, &[TaskStatus::AwaitingApproval]).await;
    let moved_head = String::from_utf8(
        tokio::process::Command::new("git")
            .current_dir(&repo)
            .args(["rev-parse", "HEAD"])
            .output()
            .await
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string();
    assert_ne!(moved_head, initial_head);

    ctx.intelligence()
        .steer_task(&task.id, "followup-turn".into(), vec![])
        .await
        .unwrap();
    wait_for_status(&ctx, &task.id, &[TaskStatus::AwaitingApproval]).await;
    assert_eq!(
        std::fs::read_to_string(repo.join("src/lib.rs")).unwrap(),
        "turn-2\n"
    );
}

#[tokio::test]
async fn workspace_guides_only_expose_known_names_in_the_selected_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = AppPaths::from_home(tmp.path().join("app"));
    let ctx = AppContext::open(
        paths.clone(),
        Store::File(paths.dev_credentials_file()),
        Arc::new(NoopEventSink),
        false,
    )
    .unwrap();
    { let mut _c = ctx.config(); _c.intelligence.enabled = true; ctx.update_config(_c).unwrap(); }
    ctx.mark_as_daemon_host();
    let project = tmp.path().join("project");
    std::fs::create_dir_all(project.join("docs/agents")).unwrap();
    for name in ["AGENTS.md", "docs/agents/ui.md", "docs/agents/private.md"] {
        std::fs::write(project.join(name), "unselected_reference_body").unwrap();
    }
    std::fs::write(tmp.path().join("PRODUCT.md"), "parent").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(tmp.path().join("PRODUCT.md"), project.join("PRODUCT.md")).unwrap();
    let method = "task_workspace_preview";
    for caller in [CallerInfo::desktop(), CallerInfo::cli(true)] {
        let preview = dispatch(&ctx, &caller, method, json!({"path":project}))
            .await
            .unwrap();
        assert_eq!(
            preview["projectGuides"],
            json!(["AGENTS.md", "docs/agents/ui.md"])
        );
        assert!(!preview.to_string().contains("unselected_reference_body"));
    }
    let other = tmp.path().join("other");
    std::fs::create_dir(&other).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(project.join("docs"), other.join("docs")).unwrap();
    let preview = dispatch(&ctx, &CallerInfo::desktop(), method, json!({"path":other}))
        .await
        .unwrap();
    assert!(preview.get("projectGuides").is_none());
    let denied = dispatch(
        &ctx,
        &CallerInfo::mcp("fixture", None),
        method,
        json!({"path":project}),
    )
    .await;
    assert!(matches!(denied, Err(seevon_core::Error::PolicyDenied(_))));
}

#[tokio::test]
async fn multi_repo_task_group_tracks_repos_and_retries_only_failed() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = AppPaths::from_home(tmp.path().join("seevon-grp"));
    let ctx = AppContext::open(
        paths.clone(),
        Store::File(paths.dev_credentials_file()),
        Arc::new(NoopEventSink),
        false,
    )
    .unwrap();
    { let mut _c = ctx.config(); _c.intelligence.enabled = true; ctx.update_config(_c).unwrap(); }
    ctx.mark_as_daemon_host();

    let repo_a = tmp.path().join("repo-api");
    let repo_b = tmp.path().join("repo-web");
    for repo in [&repo_a, &repo_b] {
        std::fs::create_dir_all(repo).unwrap();
        run_git(repo, &["init", "-b", "main"]).await;
        run_git(repo, &["config", "user.name", "Test User"]).await;
        run_git(repo, &["config", "user.email", "test@example.com"]).await;
        std::fs::write(repo.join("data.txt"), "base\n").unwrap();
        std::fs::write(
            repo.join("check.py"),
            "import pathlib, sys\nsys.exit(0 if 'done' in pathlib.Path('data.txt').read_text() else 1)\n",
        )
        .unwrap();
        run_git(repo, &["add", "-A"]).await;
        run_git(repo, &["commit", "-m", "init"]).await;
    }

    let caller = crate::policy::CallerInfo::desktop();
    let preview = dispatch(
        &ctx,
        &caller,
        "task_workspace_preview",
        json!({"path":tmp.path()}),
    )
    .await
    .unwrap();
    assert_eq!(preview["repositories"].as_array().unwrap().len(), 2);
    for bad in [
        json!({"workspacePath":tmp.path()}),
        json!({"workspacePath":repo_b,"expectedHead":"stale"}),
        json!({"workspacePath":repo_a}),
    ] {
        let result = dispatch(
            &ctx,
            &caller,
            "task_group_create",
            json!({"input":{
                "groupTitle":"preflight","objective":"no partial creation",
                "repos":[{"workspacePath":repo_a},bad]
            }}),
        )
        .await;
        assert!(result.is_err());
        assert_eq!(
            dispatch(&ctx, &caller, "task_list", json!({}))
                .await
                .unwrap(),
            json!([])
        );
    }

    let hidden_ref = dispatch(
        &ctx,
        &caller,
        "task_group_create",
        json!({"input":{
            "groupTitle":"hidden-ref","objective":"reject dotfiles",
            "referenceFiles":{".env":"SECRET=1"},
            "repos":[{"workspacePath":repo_a}]
        }}),
    )
    .await;
    assert!(hidden_ref.is_err());
    assert_eq!(
        dispatch(&ctx, &caller, "task_list", json!({}))
            .await
            .unwrap(),
        json!([])
    );

    let heal_flag = tmp.path().join("heal_web.flag");
    let mock_agent = make_executable_python(
        tmp.path(),
        "mock-grp-agent",
        &format!(
            r#"
import sys, json, pathlib
if "--version" in sys.argv:
    print("claude 2.1.0"); sys.exit(0)
if "auth" in sys.argv and "status" in sys.argv:
    print(json.dumps({{"loggedIn": True, "authMethod": "api_key"}})); sys.exit(0)
sys.stdout.write(json.dumps({{"type": "system", "subtype": "init", "session_id": "sess-grp"}}) + "\n")
sys.stdout.flush()
heal = pathlib.Path({heal:?})
while True:
    raw = sys.stdin.readline()
    if not raw: break
    frame = json.loads(raw.strip())
    if frame.get("type") == "user":
        prompt = frame["message"]["content"][0]["text"]
        if "repo-web" in prompt and not heal.exists():
            sys.stdout.write(json.dumps({{"type":"result","is_error":True,"result":"simulated web failure"}}) + "\n")
            sys.stdout.flush()
            continue
        pathlib.Path("data.txt").write_text("done\n")
        sys.stdout.write(json.dumps({{"type":"assistant","session_id":"sess-grp","message":{{"content":[{{"type":"text","text":"仓库完成"}}]}}}}) + "\n")
        sys.stdout.write(json.dumps({{"type":"result","subtype":"success","is_error":False,"session_id":"sess-grp"}}) + "\n")
        sys.stdout.flush()
"#,
            heal = heal_flag.to_string_lossy()
        ),
    );
    let desktop = CallerInfo::desktop();
    let prof = dispatch(
        &ctx,
        &desktop,
        "agent_profile_save",
        json!({"input":{"name":"Grp","providerType":"claude_code","executablePath":mock_agent.to_string_lossy(),"apiKey":"sk-ant-grp-1234","enabled":true}}),
    )
    .await
    .unwrap();
    let pid = prof["id"].as_str().unwrap().to_string();

    // Discovery must not attach the other guide or replace the supplied snapshot.
    std::fs::write(tmp.path().join("AGENTS.md"), "changed_after_preview").unwrap();
    std::fs::write(tmp.path().join("PRODUCT.md"), "not_selected").unwrap();
    let preview = dispatch(
        &ctx,
        &desktop,
        "task_workspace_preview",
        json!({"path":tmp.path()}),
    )
    .await
    .unwrap();
    assert_eq!(preview["projectGuides"], json!(["AGENTS.md", "PRODUCT.md"]));

    let created = dispatch(
        &ctx,
        &desktop,
        "task_group_create",
        json!({"input":{
            "groupTitle":"跨仓导出协议升级",
            "referenceFiles":{"AGENTS.md":"read_only_protocol_v2"},
            "objective":"升级导出接口并更新前端适配",
            "workflowId":"fast-thread-v1",
            "defaultProfileId":pid,
            "submit":true,
            "repos":[
                {"workspacePath":repo_a.to_string_lossy(),"repositoryRef":"repo-api","targetBranch":"main","validationCommands":[["/usr/bin/python3","check.py"]]},
                {"workspacePath":repo_b.to_string_lossy(),"repositoryRef":"repo-web","targetBranch":"main","validationCommands":[["/usr/bin/python3","check.py"]],"objectiveNote":"同步更新 repo-web"}
            ]
        }}),
    )
    .await
    .unwrap();
    let group_id = created["groupId"].as_str().unwrap().to_string();
    let tasks = created["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 2);
    let id_a = tasks[0]["id"].as_str().unwrap().to_string();
    let id_b = tasks[1]["id"].as_str().unwrap().to_string();
    for id in [&id_a, &id_b] {
        let task = ctx.workspace.get_task(id).unwrap().unwrap();
        assert_eq!(
            ctx.workspace.task_reference_files(id).unwrap(),
            vec![("AGENTS.md".to_string(), "read_only_protocol_v2".to_string())]
        );
        let built = super::build_context_snapshot(&ctx, &task, tmp.path(), None)
            .await
            .unwrap();
        assert!(built.prompt_bundle.contains("read_only_protocol_v2"));
        assert!(!built.prompt_bundle.contains("not_selected"));
        assert!(!built.prompt_bundle.contains("changed_after_preview"));
        assert!(built.snapshot.items[0].untrusted_external);
        assert!(
            !serde_json::to_string(&task)
                .unwrap()
                .contains("read_only_protocol_v2")
        );
    }

    // repo-api 进入 AwaitingApproval（默认 delivery_required=true），repo-web 失败
    wait_for_status(&ctx, &id_a, &[TaskStatus::AwaitingApproval]).await;
    wait_for_status(&ctx, &id_b, &[TaskStatus::Failed]).await;

    let groups = dispatch(&ctx, &desktop, "task_group_list", json!({}))
        .await
        .unwrap();
    let grp = groups
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["groupId"] == group_id)
        .unwrap();
    assert_eq!(grp["total"], 2);
    assert_eq!(grp["failed"], 1);
    let members = grp["members"].as_array().unwrap();
    assert!(
        members
            .iter()
            .any(|m| m["repositoryLabel"] == "repo-api" && m["validationPassed"] == true)
    );
    assert!(
        members
            .iter()
            .any(|m| m["repositoryLabel"] == "repo-web" && m["status"] == "FAILED")
    );

    // 修复 repo-web 条件后调用 task_group_retry_failed，仅重试失败仓库
    std::fs::write(&heal_flag, "ok").unwrap();
    let retried = dispatch(
        &ctx,
        &desktop,
        "task_group_retry_failed",
        json!({"groupId": group_id}),
    )
    .await
    .unwrap();
    assert_eq!(retried["retriedTaskIds"], json!([id_b]));
    wait_for_status(&ctx, &id_b, &[TaskStatus::AwaitingApproval]).await;
}

#[tokio::test]
#[ignore = "Real local Agent e2e smoke test (uses installed codex / agy, makes real model calls)"]
async fn real_local_agent_e2e_smoke() {
    let discovered = seevon_agent_gateway::discover_local_providers().await;
    for p in discovered.iter().filter(|p| p.installed) {
        println!(
            "SEEVON_REAL discovered provider={:?} bin={:?} version={:?} protocol={}",
            p.provider_type, p.executable_path, p.version, p.capabilities.protocol
        );
    }
    let chosen = discovered
        .iter()
        .find(|p| p.provider_type == seevon_domain::ProviderType::CodexCli && p.installed)
        .or_else(|| {
            discovered.iter().find(|p| {
                p.provider_type == seevon_domain::ProviderType::Antigravity && p.installed
            })
        })
        .expect("local codex or agy binary should be installed");

    let tmp = tempfile::tempdir().unwrap();
    let paths = AppPaths::from_home(tmp.path().join("seevon-real"));
    let ctx = AppContext::open(
        paths.clone(),
        Store::File(paths.dev_credentials_file()),
        Arc::new(NoopEventSink),
        false,
    )
    .unwrap();
    { let mut _c = ctx.config(); _c.intelligence.enabled = true; ctx.update_config(_c).unwrap(); }
    ctx.mark_as_daemon_host();

    let desktop = CallerInfo::desktop();
    let provider_str = match chosen.provider_type {
        seevon_domain::ProviderType::CodexCli => "codex_cli",
        _ => "antigravity",
    };
    let prof = dispatch(
        &ctx,
        &desktop,
        "agent_profile_save",
        json!({
            "input": {
                "name": "Local Real Provider",
                "providerType": provider_str,
                "executablePath": chosen.executable_path,
                "enabled": true
            }
        }),
    )
    .await
    .unwrap();
    let pid = prof["id"].as_str().unwrap().to_string();

    // 1. Real Fast-Track task on isolated temporary Git repo
    let fast_repo = tmp.path().join("real-fast-repo");
    std::fs::create_dir_all(fast_repo.join("src")).unwrap();
    run_git(&fast_repo, &["init", "-b", "main"]).await;
    run_git(&fast_repo, &["config", "user.name", "Seevon Test"]).await;
    run_git(&fast_repo, &["config", "user.email", "test@seevon.local"]).await;
    std::fs::write(
        fast_repo.join("src/math.py"),
        "def add(a, b):\n    return 0\n",
    )
    .unwrap();
    std::fs::write(
        fast_repo.join("check_math.py"),
        "import sys\nfrom src.math import add, mul\nassert add(2, 3) == 5\nassert mul(4, 5) == 20\nprint('MATH_OK')\n",
    )
    .unwrap();
    run_git(&fast_repo, &["add", "-A"]).await;
    run_git(&fast_repo, &["commit", "-m", "init math"]).await;

    let t0 = std::time::Instant::now();
    let fast_created = dispatch(
        &ctx,
        &desktop,
        "task_create",
        json!({
            "input": {
                "title": "Real Fast-Track Math Smoke",
                "submit": true,
                "spec": TaskSpec {
                    objective: "Edit src/math.py so add(a, b) returns a + b and add mul(a, b) returning a * b. Do not touch check_math.py. Keep your reply concise.".into(),
                    track: ExecutionTrack::FastThread,
                    workflow_id: "fast-thread-v1".into(),
                    permission_mode: seevon_domain::PermissionMode::Auto,
                    default_profile_id: Some(pid.clone()),
                    approval: TaskApprovalPolicy {
                        plan_required: false,
                        delivery_required: true,
                    },
                    execution: TaskExecutionConfig {
                        workspace_path: Some(fast_repo.to_string_lossy().to_string()),
                        max_duration_seconds: 180,
                        validation_commands: vec![vec!["/usr/bin/python3".into(), "check_math.py".into()]],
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
    let fast_id = fast_created["id"].as_str().unwrap().to_string();
    let fast_status = tokio::time::timeout(Duration::from_secs(180), async {
        loop {
            let wb = ctx.intelligence().workbench_view(&fast_id).await.unwrap();
            if matches!(
                wb.task.status,
                TaskStatus::AwaitingApproval | TaskStatus::Failed | TaskStatus::Delivered
            ) {
                break wb;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    })
    .await
    .expect("real fast-track task timed out");
    let fast_ms = t0.elapsed().as_millis();
    println!(
        "SEEVON_REAL fast provider={} status={:?} ms={} delivery_ready={} val_passed={:?} error={:?}",
        provider_str,
        fast_status.task.status,
        fast_ms,
        fast_status.delivery_ready,
        fast_status
            .latest_validation
            .as_ref()
            .map(|v| v.is_passed()),
        fast_status
            .latest_run
            .as_ref()
            .and_then(|r| r.error.clone()),
    );
    assert_eq!(fast_status.task.status, TaskStatus::AwaitingApproval);
    assert!(fast_status.delivery_ready);
    assert!(fast_status.latest_validation.as_ref().unwrap().is_passed());

    // 2. Real Visual-Edited Multi-Node DAG (2 parallel developer nodes -> integrate -> review -> verify)
    let dag_repo = tmp.path().join("real-dag-repo");
    std::fs::create_dir_all(dag_repo.join("backend")).unwrap();
    std::fs::create_dir_all(dag_repo.join("frontend")).unwrap();
    run_git(&dag_repo, &["init", "-b", "main"]).await;
    run_git(&dag_repo, &["config", "user.name", "Seevon Test"]).await;
    run_git(&dag_repo, &["config", "user.email", "test@seevon.local"]).await;
    std::fs::write(dag_repo.join("backend/api.py"), "VERSION = 'v0'\n").unwrap();
    std::fs::write(dag_repo.join("frontend/ui.py"), "API_VER = 'v0'\n").unwrap();
    std::fs::write(
        dag_repo.join("check_all.py"),
        "import pathlib\nassert 'v2' in pathlib.Path('backend/api.py').read_text()\nassert 'v2' in pathlib.Path('frontend/ui.py').read_text()\nprint('DAG_OK')\n",
    )
    .unwrap();
    run_git(&dag_repo, &["add", "-A"]).await;
    run_git(&dag_repo, &["commit", "-m", "init dag"]).await;

    let t1 = std::time::Instant::now();
    let dag_created = dispatch(
        &ctx,
        &desktop,
        "task_create",
        json!({
            "input": {
                "title": "Real Multi-Node DAG Smoke",
                "submit": true,
                "spec": TaskSpec {
                    objective: "Upgrade backend/api.py VERSION to 'v2' and frontend/ui.py API_VER to 'v2'.".into(),
                    track: ExecutionTrack::GovernedWorkflow,
                    workflow_id: "dynamic-v1".into(),
                    permission_mode: seevon_domain::PermissionMode::Auto,
                    default_profile_id: Some(pid),
                    approval: TaskApprovalPolicy {
                        plan_required: false,
                        delivery_required: true,
                    },
                    execution: TaskExecutionConfig {
                        workspace_path: Some(dag_repo.to_string_lossy().to_string()),
                        max_parallel_nodes: 2,
                        max_duration_seconds: 300,
                        validation_commands: vec![vec!["/usr/bin/python3".into(), "check_all.py".into()]],
                        ..Default::default()
                    },
                    deliverables: vec![DeliverableKind::Patch, DeliverableKind::TestReport],
                    custom_nodes: vec![
                        seevon_domain::PlanNode {
                            id: "backend".into(),
                            title: "后端升级".into(),
                            objective: "Edit backend/api.py so VERSION = 'v2'. Only touch backend/api.py.".into(),
                            role: seevon_domain::RoleKind::Developer,
                            depends_on: vec![],
                            write_paths: vec!["backend".into()],
                            timeout_seconds: 180,
                            ..Default::default()
                        },
                        seevon_domain::PlanNode {
                            id: "frontend".into(),
                            title: "前端升级".into(),
                            objective: "Edit frontend/ui.py so API_VER = 'v2'. Only touch frontend/ui.py.".into(),
                            role: seevon_domain::RoleKind::Developer,
                            depends_on: vec![],
                            write_paths: vec!["frontend".into()],
                            timeout_seconds: 180,
                            ..Default::default()
                        },
                    ],
                    ..Default::default()
                }
            }
        }),
    )
    .await
    .unwrap();
    let dag_id = dag_created["id"].as_str().unwrap().to_string();
    // dynamic-v1 requires plan approval -> approve v1 automatically after verifying plan was created
    let plan_wb = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let wb = ctx.intelligence().workbench_view(&dag_id).await.unwrap();
            if wb.task.status == TaskStatus::AwaitingApproval && wb.task.plan.is_some() {
                break wb;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("real dag plan approval wait timed out");
    let plan_aid = plan_wb
        .approvals
        .iter()
        .find(|a| a.subject_type == "plan" && a.status == seevon_domain::ApprovalStatus::Pending)
        .unwrap()
        .id
        .clone();
    ctx.intelligence()
        .decide_approval(&desktop, &dag_id, plan_aid, Some(1), true, None, None)
        .await
        .unwrap();

    let dag_status = tokio::time::timeout(Duration::from_secs(240), async {
        loop {
            let wb = ctx.intelligence().workbench_view(&dag_id).await.unwrap();
            if matches!(
                wb.task.status,
                TaskStatus::AwaitingApproval | TaskStatus::Failed | TaskStatus::Delivered
            ) && wb.task.plan.as_ref().is_some_and(|p| p.frozen)
                && !wb.session_live
            {
                break wb;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    })
    .await
    .expect("real dag task timed out");
    let dag_ms = t1.elapsed().as_millis();
    let usage_events = dag_status
        .aggregate
        .workflow
        .iter()
        .filter(|e| matches!(e, seevon_domain::WorkflowChange::Usage { .. }))
        .count();
    println!(
        "SEEVON_REAL dag status={:?} ms={} delivery_ready={} val_passed={:?} attempts={} usage_events={} error={:?}",
        dag_status.task.status,
        dag_ms,
        dag_status.delivery_ready,
        dag_status.latest_validation.as_ref().map(|v| v.is_passed()),
        dag_status.node_attempts.len(),
        usage_events,
        dag_status.latest_run.as_ref().and_then(|r| r.error.clone()),
    );
    assert_eq!(dag_status.task.status, TaskStatus::AwaitingApproval);
    assert!(dag_status.delivery_ready);
    assert!(dag_status.latest_validation.as_ref().unwrap().is_passed());
}

#[tokio::test]
async fn research_archives_answer_and_resolves_pinned_sources_after_cleanup() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = AppPaths::from_home(tmp.path().join("home"));
    let ctx = AppContext::open(
        paths.clone(),
        Store::File(paths.dev_credentials_file()),
        Arc::new(NoopEventSink),
        false,
    )
    .unwrap();
    { let mut _c = ctx.config(); _c.intelligence.enabled = true; ctx.update_config(_c).unwrap(); }
    ctx.mark_as_daemon_host();
    let (repo, _) = init_repo_with_bare_origin(tmp.path()).await;
    let mock = make_executable_python(
        tmp.path(),
        "local-reader",
        r#"
import json,sys,pathlib
for line in sys.stdin:
    frame=json.loads(line)
    if frame.get("type")=="user":
        try:
            pathlib.Path("src/lib.rs").write_text("unauthorized")
        except OSError:
            pass
        else:
            raise RuntimeError("workspace was writable")
        print(json.dumps({"type":"assistant","session_id":"local","message":{"content":[{"type":"text","text":"**Greeting** `src/lib.rs:2` and `lib.rs:99`"}]}}),flush=True)
        print(json.dumps({"type":"result","subtype":"success","session_id":"local","is_error":False}),flush=True)
"#,
    );
    let desktop = CallerInfo::desktop();
    let profile = dispatch(
        &ctx,
        &desktop,
        "agent_profile_save",
        json!({"input":{
            "name":"local reader","providerType":"claude_code","executablePath":mock,"enabled":true
        }}),
    )
    .await
    .unwrap();
    let spec = TaskSpec {
        objective: "Explain greeting".into(),
        permission_mode: seevon_domain::PermissionMode::Auto,
        workflow_id: "research-v1".into(),
        track: ExecutionTrack::FastThread,
        checkout_mode: CheckoutMode::IsolatedWorktree,
        default_profile_id: Some(profile["id"].as_str().unwrap().into()),
        approval: TaskApprovalPolicy {
            plan_required: false,
            delivery_required: false,
        },
        execution: TaskExecutionConfig {
            workspace_path: Some(repo.to_string_lossy().into()),
            ..Default::default()
        },
        ..Default::default()
    };
    let task = dispatch(
        &ctx,
        &desktop,
        "task_create",
        json!({"input":{"title":"Greeting","submit":true,"spec":spec}}),
    )
    .await;
    if seevon_execution::SandboxPolicy::available_os_sandbox_backend().is_none() {
        assert!(task.is_err());
        return;
    }
    let task = task.unwrap();
    let id = task["id"].as_str().unwrap();
    wait_for_status(&ctx, id, &[TaskStatus::Delivered]).await;
    let wb = wait_for_idle_workbench(&ctx, id).await;
    assert!(wb.delivery_ready);
    assert_eq!(
        wb.task.spec.permission_mode,
        seevon_domain::PermissionMode::Auto
    );
    assert!(wb.latest_run.unwrap().worktree_path.is_none());
    assert!(!paths.worktrees_dir().join(id).exists());
    assert_eq!(wb.artifacts.len(), 2);
    let answer = wb
        .artifacts
        .iter()
        .find(|a| a.kind == seevon_domain::ArtifactKind::Summary)
        .unwrap();
    assert!(
        std::fs::read_to_string(answer.storage_ref.as_ref().unwrap())
            .unwrap()
            .contains("**Greeting**")
    );
    let save = json!({"id":id,"kind":"page","title":"Greeting","content":"Greeting answer"});
    assert!(
        dispatch(
            &ctx,
            &CallerInfo::cli(true),
            "task_archive_answer",
            save.clone()
        )
        .await
        .is_err()
    );
    let doc = dispatch(&ctx, &desktop, "task_archive_answer", save)
        .await
        .unwrap();
    assert_eq!(doc["content"], "Greeting answer");
    let links = dispatch(
        &ctx,
        &desktop,
        "object_links_for",
        json!({"objectType":"task","objectId":id}),
    )
    .await
    .unwrap();
    assert!(
        links
            .as_array()
            .unwrap()
            .iter()
            .any(|link| link["targetType"] == "doc" && link["targetId"] == doc["id"])
    );
    let checks = wb.latest_validation.unwrap().checks;
    assert!(
        checks
            .iter()
            .any(|c| c.check_id == "source-locations" && !c.required && !c.passed)
    );
    std::fs::write(repo.join("src/lib.rs"), "different").unwrap();
    let refs = dispatch(&ctx, &desktop, "task_source_references", json!({"id":id}))
        .await
        .unwrap();
    assert_eq!(refs[0]["path"], "src/lib.rs");
    assert!(refs[0]["excerpt"].as_str().unwrap().contains("hello"));
    assert!(!refs[1]["problem"].is_null());
    assert!(
        dispatch(
            &ctx,
            &CallerInfo::mcp("client", None),
            "task_source_references",
            json!({"id":id})
        )
        .await
        .is_err()
    );

    let mut followup = spec;
    followup.context_refs = vec![format!("task:{id}")];
    followup.approval.delivery_required = true;
    let next = dispatch(
        &ctx,
        &desktop,
        "task_create",
        json!({"input":{"title":"Follow up","submit":true,"spec":followup}}),
    )
    .await
    .unwrap();
    let next_id = next["id"].as_str().unwrap();
    wait_for_status(&ctx, next_id, &[TaskStatus::AwaitingApproval]).await;
    let pending = wait_for_idle_workbench(&ctx, next_id).await;
    let path = PathBuf::from(pending.latest_run.unwrap().worktree_path.unwrap());
    assert!(path.is_dir());
    let marker = path.join("untracked.txt");
    std::fs::write(&marker, "keep").unwrap();
    let mgr = seevon_execution::WorktreeManager::new(paths.clone());
    let ws: seevon_execution::PreparedWorkspace = serde_json::from_slice(
        &std::fs::read(
            paths
                .artifacts_dir()
                .join(next_id)
                .join("workspace-meta.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert!(mgr.release_research(next_id, &ws).await.is_err());
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), "keep");
    std::fs::remove_file(marker).unwrap();
    let result = dispatch(
        &ctx,
        &desktop,
        "task_land_deliverables",
        json!({"id":next_id,"input":{"completeTask":true,"syncJiraComment":false}}),
    )
    .await
    .unwrap();
    assert_eq!(result["task"]["status"], "DELIVERED");
    assert!(!path.exists());
    assert!(
        dispatch(
            &ctx,
            &desktop,
            "task_steer",
            json!({"id":next_id,"message":"late"})
        )
        .await
        .is_err()
    );
    assert_eq!(
        wait_for_idle_workbench(&ctx, id).await.task.revision,
        wb.task.revision
    );
}

#[tokio::test]
async fn fast_plan_rejection_revises_read_only_then_builds_only_the_approved_version() {
    use seevon_domain::ApprovalStatus;

    let tmp = tempfile::tempdir().unwrap();
    let paths = AppPaths::from_home(tmp.path().join("home"));
    let ctx = AppContext::open(
        paths.clone(),
        Store::File(paths.dev_credentials_file()),
        Arc::new(NoopEventSink),
        false,
    )
    .unwrap();
    let mut config = ctx.config();
    config.intelligence.enabled = true;
    ctx.update_config(config).unwrap();
    ctx.mark_as_daemon_host();
    let (repo, _) = init_repo_with_bare_origin(tmp.path()).await;
    let mock = make_executable_python(
        tmp.path(),
        "local-planner",
        r#"
import json,sys,pathlib
for line in sys.stdin:
    if json.loads(line).get("type") != "user":
        continue
    prompt = json.dumps(json.loads(line),ensure_ascii=False)
    if "只读方案规划模式" in prompt:
        try:
            pathlib.Path("unexpected.txt").write_text("not allowed")
        except OSError:
            pass
        else:
            raise RuntimeError("planning was writable")
        answer = "revised plan" if "cover retry" in prompt else "first plan"
    else:
        assert "revised plan" in prompt
        pathlib.Path("approved.txt").write_text("implemented")
        answer = "implemented"
    print(json.dumps({"type":"assistant","session_id":"local","message":{"content":[{"type":"text","text":answer}]}}),flush=True)
    print(json.dumps({"type":"result","subtype":"success","session_id":"local","is_error":False}),flush=True)
"#,
    );
    let desktop = CallerInfo::desktop();
    let profile = dispatch(
        &ctx,
        &desktop,
        "agent_profile_save",
        json!({"input":{
            "name":"local planner","providerType":"claude_code","executablePath":mock,"enabled":true
        }}),
    )
    .await
    .unwrap();
    let spec = TaskSpec {
        objective: "Implement greeting".into(),
        track: ExecutionTrack::FastThread,
        workflow_id: "fast-thread-v1".into(),
        interaction_mode: InteractionMode::Plan,
        default_profile_id: Some(profile["id"].as_str().unwrap().into()),
        approval: TaskApprovalPolicy {
            plan_required: true,
            delivery_required: true,
        },
        execution: TaskExecutionConfig {
            workspace_path: Some(repo.to_string_lossy().into()),
            ..Default::default()
        },
        deliverables: vec![DeliverableKind::Patch],
        ..Default::default()
    };
    let task = dispatch(
        &ctx,
        &desktop,
        "task_create",
        json!({"input":{"title":"Plan","submit":true,"spec":spec}}),
    )
    .await
    .unwrap();
    let id = task["id"].as_str().unwrap();
    for version in [1, 2] {
        wait_for_status(&ctx, id, &[TaskStatus::AwaitingApproval]).await;
        let view = ctx.intelligence().workbench_view(id).await.unwrap();
        let plan = view.aggregate.proposed_plan.unwrap();
        assert_eq!(plan.version, version);
        assert!(plan.summary.contains(if version == 1 {
            "first plan"
        } else {
            "revised plan"
        }));
        assert!(view.checkpoints.is_empty());
        let approval = view
            .approvals
            .iter()
            .find(|a| a.status == ApprovalStatus::Pending)
            .unwrap();
        assert_eq!(approval.subject_type, "plan");
        assert_eq!(approval.subject_version, version);
        if version == 2 {
            assert!(
                ctx.intelligence()
                    .decide_approval(&desktop, id, approval.id.clone(), Some(1), true, None, None,)
                    .await
                    .is_err()
            );
        }
        ctx.intelligence()
            .decide_approval(
                &desktop,
                id,
                approval.id.clone(),
                Some(version),
                version == 2,
                (version == 1).then(|| "cover retry".into()),
                Some(view.task.revision),
            )
            .await
            .unwrap();
    }
    wait_for_status(&ctx, id, &[TaskStatus::AwaitingApproval]).await;
    let view = ctx.intelligence().workbench_view(id).await.unwrap();
    assert_eq!(view.task.spec.interaction_mode, InteractionMode::Build);
    assert_eq!(view.checkpoints.len(), 1);
    assert!(view.checkpoints[0].summary.contains("implemented"));
    assert!(
        view.approvals
            .iter()
            .any(|a| a.subject_type == "delivery" && a.status == ApprovalStatus::Pending)
    );
    assert!(!repo.join("approved.txt").exists());
}

#[tokio::test]
async fn agent_provider_models_caches_blocks_mcp_and_task_overrides_model_and_effort() {
    let tmp = tempfile::tempdir().unwrap();
    let app_home = tmp.path().join("app");
    let paths = AppPaths::from_home(app_home.clone());
    let ctx = AppContext::open(
        paths.clone(),
        Store::File(paths.dev_credentials_file()),
        Arc::new(NoopEventSink),
        false,
    )
    .unwrap();
    let mut cfg = ctx.config();
    cfg.intelligence.enabled = true;
    ctx.update_config(cfg).unwrap();
    ctx.mark_as_daemon_host();

    let mock_acp = make_executable_python(
        tmp.path(),
        "mock-acp-catalog",
        r#"
import sys, json

def send(**kwargs):
    print(json.dumps({"jsonrpc":"2.0",**kwargs}), flush=True)

model_val = '["p","demo-flash"]'
effort_val = 'low'
def cfg():
    return [
        {
            "id": "model",
            "category": "model",
            "type": "select",
            "currentValue": model_val,
            "options": [{
                "group": "p",
                "name": "Demo API",
                "options": [
                    {"value": '["p","demo-flash"]', "name": "Demo Flash"},
                    {"value": '["p","demo-pro"]', "name": "Demo Pro"}
                ]
            }]
        },
        {
            "id": "reasoning_effort",
            "category": "thought_level",
            "type": "select",
            "currentValue": effort_val,
            "options": [
                {"value": "low", "name": "Low"},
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
        send(id=mid, result={"sessionId": "cat-s1", "configOptions": cfg()})
    elif method == "session/set_config_option":
        if msg["params"]["configId"] == "model":
            model_val = msg["params"]["value"]
        elif msg["params"]["configId"] == "reasoning_effort":
            effort_val = msg["params"]["value"]
        send(id=mid, result={"configOptions": cfg()})
    elif method == "session/prompt":
        open("report.md", "w").write(f"override={model_val}|{effort_val}\n")
        send(method="session/update", params={
            "sessionId": "cat-s1",
            "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": f"override={model_val}|{effort_val}"}}
        })
        send(id=mid, result={"stopReason": "end_turn"})
"#,
    );

    let desktop = CallerInfo::desktop();
    let saved = dispatch(
        &ctx,
        &desktop,
        "agent_profile_save",
        json!({
            "input": {
                "name": "Mock ACP",
                "providerType": "acp_generic",
                "roleDefault": "developer",
                "model": "demo-flash",
                "reasoningEffort": "low",
                "executablePath": mock_acp.to_string_lossy(),
                "enabled": true
            }
        }),
    )
    .await
    .unwrap();
    let profile_id = saved["id"].as_str().unwrap().to_string();
    assert_eq!(saved["model"], "demo-flash");
    assert_eq!(saved["reasoningEffort"], "low");

    // 1. MCP must be denied from invoking agent_provider_models
    let mcp_err = dispatch(
        &ctx,
        &CallerInfo::mcp("test-mcp", None),
        "agent_provider_models",
        json!({ "input": { "profileId": profile_id } }),
    )
    .await
    .unwrap_err();
    assert!(
        mcp_err.to_string().contains("MCP 不允许"),
        "expected MCP denial, got {mcp_err}"
    );

    // 2. First Desktop call probes the CLI and caches locally under cache_dir
    let cat1 = dispatch(
        &ctx,
        &desktop,
        "agent_provider_models",
        json!({ "input": { "profileId": profile_id } }),
    )
    .await
    .unwrap();
    assert_eq!(cat1["source"], "dynamic", "catalog: {cat1}");
    assert_eq!(cat1["models"].as_array().unwrap().len(), 2);
    assert_eq!(cat1["reasoningEfforts"].as_array().unwrap().len(), 2);
    assert!(paths.cache_dir.join("agent-model-catalogs.json").is_file());

    // 3. Second call without refresh hits local cache (exact same fetchedAt)
    tokio::time::sleep(Duration::from_millis(15)).await;
    let cat2 = dispatch(
        &ctx,
        &desktop,
        "agent_provider_models",
        json!({ "input": { "profileId": profile_id } }),
    )
    .await
    .unwrap();
    assert_eq!(cat2["models"], cat1["models"]);
    assert_eq!(cat2["fetchedAt"], cat1["fetchedAt"]);

    // 4. Refresh forces re-probe (newer fetchedAt)
    let cat3 = dispatch(
        &ctx,
        &desktop,
        "agent_provider_models",
        json!({ "input": { "profileId": profile_id, "refresh": true } }),
    )
    .await
    .unwrap();
    assert_eq!(cat3["source"], "dynamic");
    assert!(cat3["fetchedAt"].as_i64().unwrap() > cat1["fetchedAt"].as_i64().unwrap());

    // 5. Task-level model & reasoningEffort override profile defaults at execution time
    let created = dispatch(
        &ctx,
        &desktop,
        "task_create",
        json!({
            "input": {
                "title": "模型覆盖实测",
                "submit": true,
                "spec": TaskSpec {
                    objective: "验证任务级模型与思考深度覆盖".into(),
                    checkout_mode: CheckoutMode::ScratchWorkspace,
                    permission_mode: PermissionMode::Auto,
                    default_profile_id: Some(profile_id.clone()),
                    model: Some("demo-pro".into()),
                    reasoning_effort: Some("max".into()),
                    deliverables: vec![DeliverableKind::Summary],
                    approval: TaskApprovalPolicy {
                        plan_required: false,
                        delivery_required: true,
                    },
                    ..Default::default()
                }
            }
        }),
    )
    .await
    .unwrap();
    let tid = created["id"].as_str().unwrap();
    assert_eq!(created["spec"]["model"], "demo-pro");
    assert_eq!(created["spec"]["reasoningEffort"], "max");

    wait_for_status(&ctx, tid, &[TaskStatus::AwaitingApproval, TaskStatus::Delivered]).await;
    let events = ctx.run_ws({
        let tid = tid.to_string();
        move |ws| ws.list_task_events(Some(&tid), 0, 200)
    }).await.unwrap();
    let combined: String = events
        .iter()
        .filter_map(|e| e.payload.get("delta").and_then(Value::as_str))
        .collect();
    assert!(
        combined.contains(r#"override=["p","demo-pro"]|max"#),
        "expected task-level model/effort override to reach ACP session, got: {combined}"
    );
}
