use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use seevon_core::AppPaths;
use seevon_core::Service;
use seevon_core::secrets::{Secret, Store};
use seevon_workspace::{
    WebhookDeliveryStatus, WebhookFilters, WebhookLocalAction, WebhookPayloadFormat,
};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex;

use crate::context::{AppContext, NoopEventSink};
use crate::webhook::crypto::seevon_signature_256;
use crate::webhook::{
    SaveWebhookEndpointInput, deliver_due_outbox, list_deliveries, list_endpoints,
    poll_and_dispatch_now, retry_delivery, save_endpoint, test_endpoint,
};

use crate::read_full_http_request;

#[tokio::test]
async fn delivers_signed_json_bypasses_app_proxy_for_loopback_and_retries_5xx() {
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::from_home(dir.path());
    let ctx = AppContext::open(
        paths.clone(),
        Store::File(paths.dev_credentials_file()),
        Arc::new(NoopEventSink),
        false,
    )
    .unwrap();

    // 故意配置一个不可达的应用代理端口，验证 127.0.0.1 回环 Webhook 在 auto 模式下自动直连绕过代理
    let mut cfg = ctx.config();
    cfg.proxy = Some("http://127.0.0.1:65531".into());
    ctx.update_config(cfg).unwrap();

    let hook_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hook_url = format!(
        "http://{}/hooks/seevon",
        hook_listener.local_addr().unwrap()
    );
    let received: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let hit_count = Arc::new(AtomicUsize::new(0));
    let recv_clone = received.clone();
    let hits_clone = hit_count.clone();

    let hook_srv = tokio::spawn(async move {
        while let Ok((mut stream, _)) = hook_listener.accept().await {
            let (headers, body) = read_full_http_request(&mut stream).await;
            let n = hits_clone.fetch_add(1, Ordering::SeqCst);
            recv_clone.lock().await.push((headers, body));
            // 第 1 次（test_endpoint）返回 200；第 2 次（模拟业务事件首次投递）返回 502；第 3 次（重试）返回 200
            let (status, resp_body) = if n == 1 {
                (
                    "502 Bad Gateway",
                    r#"{"error":"upstream temporary failure"}"#,
                )
            } else {
                ("200 OK", r#"{"code":0,"msg":"ok"}"#)
            };
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                resp_body.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
        }
    });

    let mut custom_headers = BTreeMap::new();
    custom_headers.insert("X-Agent-Token".into(), "openclaw-local-secret".into());
    let ep = save_endpoint(
        &ctx,
        SaveWebhookEndpointInput {
            name: "Local OpenClaw".into(),
            url: hook_url,
            enabled: true,
            payload_format: WebhookPayloadFormat::Json,
            events: vec!["jira.*".into()],
            signing_secret: Some("whsec_unit_test".into()),
            secret_headers: Some(custom_headers),
            max_retries: Some(3),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(ep.has_signing_secret);
    assert_eq!(ep.secret_header_names, vec!["X-Agent-Token".to_string()]);

    // 1. 发送连通性测试并校验 HMAC-SHA256 签名头与自定义敏感头
    let ping_res = test_endpoint(&ctx, &ep.id, Some("jira.issue.assigned"))
        .await
        .unwrap();
    assert!(ping_res.ok, "error: {:?}", ping_res.error);
    assert_eq!(ping_res.http_status, Some(200));

    {
        let logs = received.lock().await;
        assert_eq!(logs.len(), 1);
        let (ref hdrs, ref body) = logs[0];
        let lower = hdrs.to_ascii_lowercase();
        assert!(lower.contains("x-agent-token: openclaw-local-secret"));
        assert!(lower.contains("x-seevon-event: jira.issue.assigned"));

        let ts: i64 = hdrs
            .lines()
            .find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.trim()
                    .eq_ignore_ascii_case("x-seevon-timestamp")
                    .then(|| v.trim().parse().ok())
                    .flatten()
            })
            .unwrap();
        let sig = hdrs
            .lines()
            .find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.trim()
                    .eq_ignore_ascii_case("x-seevon-signature-256")
                    .then(|| v.trim().to_string())
            })
            .unwrap();
        assert_eq!(
            sig,
            seevon_signature_256("whsec_unit_test", ts, body.as_bytes())
        );

        let hdr_delivery_id = hdrs
            .lines()
            .find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.trim()
                    .eq_ignore_ascii_case("x-seevon-delivery")
                    .then(|| v.trim().to_string())
            })
            .unwrap();
        let body_json: Value = serde_json::from_str(body).unwrap();
        assert_eq!(
            body_json["deliveryId"].as_str(),
            Some(hdr_delivery_id.as_str()),
            "请求头 X-Seevon-Delivery 必须与 JSON Body deliveryId 严格一致"
        );
        assert_eq!(
            body_json["seevonHints"]["cliContextCommand"].as_str(),
            Some("seevon jira context DEMO-108 --json")
        );
    }

    // 2. 路由一条真实事件：首次遇到 502 进入 retrying，随后手动 retry 成功恢复
    let sample = crate::webhook::payload::NormalizedWebhookEvent::sample_for_test(Some(
        "jira.issue.assigned",
    ));
    let (enq, _, _) = crate::webhook::route_normalized_event(&ctx, &sample)
        .await
        .unwrap();
    assert_eq!(enq, 1);
    let (ok_cnt, fail_cnt) = deliver_due_outbox(&ctx).await.unwrap();
    assert_eq!((ok_cnt, fail_cnt), (0, 1));

    let delivs = list_deliveries(&ctx, Some(ep.id.clone()), 10)
        .await
        .unwrap();
    let retrying = delivs
        .iter()
        .find(|d| d.dedup_key == sample.dedup_key)
        .unwrap();
    assert_eq!(retrying.status, WebhookDeliveryStatus::Retrying);
    assert_eq!(
        list_endpoints(&ctx).await.unwrap()[0].consecutive_failures,
        1
    );

    let replayed = retry_delivery(&ctx, &retrying.id).await.unwrap();
    assert_eq!(replayed.status, WebhookDeliveryStatus::Delivered);
    assert_eq!(
        list_endpoints(&ctx).await.unwrap()[0].consecutive_failures,
        0
    );

    {
        let logs = received.lock().await;
        assert_eq!(logs.len(), 3);
        let (ref replay_hdrs, ref replay_body) = logs[2];
        let hdr_deliv = replay_hdrs
            .lines()
            .find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.trim()
                    .eq_ignore_ascii_case("x-seevon-delivery")
                    .then(|| v.trim().to_string())
            })
            .unwrap();
        let parsed: Value = serde_json::from_str(replay_body).unwrap();
        assert_eq!(hdr_deliv, replayed.id);
        assert_eq!(
            parsed["deliveryId"].as_str(),
            Some(replayed.id.as_str()),
            "Outbox 投递记录 ID、X-Seevon-Delivery 请求头与 JSON Body deliveryId 必须三者一致"
        );
    }

    hook_srv.abort();
}

#[tokio::test]
async fn gitlab_mr_tracker_establishes_silent_baseline_and_fires_incremental_events_with_local_actions()
 {
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::from_home(dir.path());
    let ctx = AppContext::open(
        paths.clone(),
        Store::File(paths.dev_credentials_file()),
        Arc::new(NoopEventSink),
        false,
    )
    .unwrap();

    // 轮次 0：已存在历史待审 MR !10 与我发起的 MR !11（流水线 running）
    // 轮次 1：新增待审 MR !12（Alice 发起）、新增我自己发起的待审 MR !13（应因本人操作被过滤）、!11 流水线变 failed 且评论数 +1
    let round = Arc::new(AtomicUsize::new(0));
    let gl_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gl_base = format!("http://{}", gl_listener.local_addr().unwrap());
    let gl_base_srv = gl_base.clone();
    let round_srv = round.clone();

    let gl_srv = tokio::spawn(async move {
        while let Ok((mut stream, _)) = gl_listener.accept().await {
            let (headers, _) = read_full_http_request(&mut stream).await;
            let req_line = headers.lines().next().unwrap_or("");
            let r = round_srv.load(Ordering::SeqCst);

            let body_val: Value = if req_line.contains("/api/v4/user") {
                json!({ "id": 7, "username": "tanner", "name": "Tanner" })
            } else if req_line.contains("reviewer_id=7") {
                if r == 0 {
                    json!([{
                        "id": 1010, "iid": 10, "project_id": 200, "title": "存量历史 MR",
                        "state": "opened", "author": { "id": 2, "username": "alice", "name": "Alice" },
                        "source_branch": "feat/old", "target_branch": "main",
                        "created_at": "2026-12-09T10:00:00Z", "updated_at": "2026-12-09T10:00:00Z",
                        "user_notes_count": 1, "upvotes": 0, "sha": "sha10a",
                        "web_url": format!("{gl_base_srv}/team/core/-/merge_requests/10"),
                        "references": { "full": "team/core!10" }
                    }])
                } else {
                    json!([
                        {
                            "id": 1010, "iid": 10, "project_id": 200, "title": "存量历史 MR",
                            "state": "opened", "author": { "id": 2, "username": "alice", "name": "Alice" },
                            "source_branch": "feat/old", "target_branch": "main",
                            "created_at": "2026-12-09T10:00:00Z", "updated_at": "2026-12-09T10:00:00Z",
                            "user_notes_count": 1, "upvotes": 0, "sha": "sha10a",
                            "web_url": format!("{gl_base_srv}/team/core/-/merge_requests/10"),
                            "references": { "full": "team/core!10" }
                        },
                        {
                            "id": 1012, "iid": 12, "project_id": 200, "title": "新增网关鉴权 PR",
                            "description": "请帮忙审核鉴权改动",
                            "state": "opened", "author": { "id": 2, "username": "alice", "name": "Alice" },
                            "source_branch": "feat/gateway-auth", "target_branch": "main",
                            "created_at": "2026-12-10T11:00:00Z", "updated_at": "2026-12-10T11:00:00Z",
                            "user_notes_count": 0, "upvotes": 0, "sha": "sha12a",
                            "web_url": format!("{gl_base_srv}/team/core/-/merge_requests/12"),
                            "references": { "full": "team/core!12" }
                        },
                        {
                            "id": 1013, "iid": 13, "project_id": 200, "title": "我自己提的 MR",
                            "state": "opened", "author": { "id": 7, "username": "tanner", "name": "Tanner" },
                            "source_branch": "feat/self", "target_branch": "main",
                            "created_at": "2026-12-10T11:01:00Z", "updated_at": "2026-12-10T11:01:00Z",
                            "user_notes_count": 0, "upvotes": 0, "sha": "sha13a",
                            "web_url": format!("{gl_base_srv}/team/core/-/merge_requests/13"),
                            "references": { "full": "team/core!13" }
                        }
                    ])
                }
            } else if req_line.contains("scope=created_by_me") {
                if r == 0 {
                    json!([{
                        "id": 1011, "iid": 11, "project_id": 200, "title": "我的重构 MR",
                        "state": "opened", "author": { "id": 7, "username": "tanner", "name": "Tanner" },
                        "source_branch": "refactor/db", "target_branch": "main",
                        "created_at": "2026-12-09T12:00:00Z", "updated_at": "2026-12-09T12:00:00Z",
                        "user_notes_count": 0, "upvotes": 0, "sha": "sha11a",
                        "head_pipeline": { "id": 501, "status": "running" },
                        "web_url": format!("{gl_base_srv}/team/core/-/merge_requests/11"),
                        "references": { "full": "team/core!11" }
                    }])
                } else {
                    json!([{
                        "id": 1011, "iid": 11, "project_id": 200, "title": "我的重构 MR",
                        "state": "opened", "author": { "id": 7, "username": "tanner", "name": "Tanner" },
                        "source_branch": "refactor/db", "target_branch": "main",
                        "created_at": "2026-12-09T12:00:00Z", "updated_at": "2026-12-10T11:05:00Z",
                        "user_notes_count": 1, "upvotes": 0, "sha": "sha11a",
                        "head_pipeline": { "id": 501, "status": "failed" },
                        "web_url": format!("{gl_base_srv}/team/core/-/merge_requests/11"),
                        "references": { "full": "team/core!11" }
                    }])
                }
            } else if req_line.contains("/discussions") {
                json!([{
                    "id": "disc-1",
                    "individual_note": false,
                    "notes": [{
                        "id": 9001,
                        "body": "这里事务锁顺序可能死锁，建议调整",
                        "author": { "id": 3, "username": "bob", "name": "Bob" },
                        "created_at": "2026-12-10T11:04:00Z",
                        "system": false,
                        "resolvable": true,
                        "resolved": false
                    }]
                }])
            } else {
                json!([])
            };

            let body_str = serde_json::to_string(&body_val).unwrap();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body_str}",
                body_str.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
        }
    });

    let hook_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hook_url = format!("http://{}/hook", hook_listener.local_addr().unwrap());
    let delivered_payloads: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let payloads_srv = delivered_payloads.clone();
    let hook_srv = tokio::spawn(async move {
        while let Ok((mut stream, _)) = hook_listener.accept().await {
            let (_, body) = read_full_http_request(&mut stream).await;
            if let Ok(v) = serde_json::from_str::<Value>(&body) {
                payloads_srv.lock().await.push(v);
            }
            let ok = r#"{"ok":true}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{ok}",
                ok.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
        }
    });

    let mut cfg = ctx.config();
    cfg.gitlab.base_url = gl_base;
    ctx.update_config(cfg).unwrap();
    ctx.set_secret(Service::Gitlab, Secret::Token, "glpat-unit")
        .unwrap();

    save_endpoint(
        &ctx,
        SaveWebhookEndpointInput {
            name: "MR Watcher".into(),
            url: hook_url,
            enabled: true,
            payload_format: WebhookPayloadFormat::Json,
            events: vec!["gitlab.mr.*".into()],
            filters: WebhookFilters {
                projects: vec!["team/core".into()],
                keywords: Vec::new(),
                ignore_self_actions: true,
            },
            local_action: WebhookLocalAction {
                auto_create_todo: true,
                auto_create_task: true,
                auto_task_mode: "draft".into(),
                auto_task_workspace_path: None,
            },
            proxy_mode: "direct".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    // 1. 首轮扫描：仅静默建基线，绝不推送历史存量 MR !10
    let r0 = poll_and_dispatch_now(&ctx).await.unwrap();
    assert_eq!(r0.events_detected, 0, "首轮基线不应触发存量 MR 事件");
    assert!(delivered_payloads.lock().await.is_empty());

    // 2. 第二轮扫描：状态演进后精准识别 3 个事件（!12 待审、!13 本人发起被 ignore_self_actions 过滤、!11 新讨论 + !11 流水线失败）
    round.store(1, Ordering::SeqCst);
    let r1 = poll_and_dispatch_now(&ctx).await.unwrap();
    assert_eq!(r1.deliveries_succeeded, 3, "report: {r1:?}");
    {
        let items = delivered_payloads.lock().await;
        assert_eq!(items.len(), 3);
        let types: Vec<&str> = items
            .iter()
            .filter_map(|v| v["eventType"].as_str())
            .collect();
        assert!(types.contains(&"gitlab.mr.review_requested"));
        assert!(types.contains(&"gitlab.mr.commented"));
        assert!(types.contains(&"gitlab.mr.pipeline_failed"));
        // 验证本人发起的 !13 未被推送
        assert!(items.iter().all(|v| v["object"]["key"] != "team/core!13"));
    }

    // 验证本机联动：已自动为新事件建立去重待办；测试版同时创建了 Draft 任务（且 delivery_required = true）
    let todos = ctx.workspace.todos().unwrap();
    assert!(
        todos
            .iter()
            .any(|t| t.ref_key.as_deref() == Some("team/core!12"))
    );

    #[cfg(feature = "intelligence")]
    {
        let tasks = ctx.workspace.list_tasks().unwrap();
        let mr12_task = tasks
            .iter()
            .find(|t| t.spec.source.ref_id.as_deref() == Some("team/core!12"))
            .expect("测试版应为新待审 MR 自动创建草稿自主任务");
        assert_eq!(mr12_task.status, seevon_domain::TaskStatus::Draft);
        assert!(mr12_task.spec.approval.delivery_required);
    }
    #[cfg(not(feature = "intelligence"))]
    {
        assert_eq!(r1.tasks_created, 0);
    }

    // 3. 第三轮无新增变化：0 重复推送
    let r2 = poll_and_dispatch_now(&ctx).await.unwrap();
    assert_eq!(r2.deliveries_enqueued, 0);
    assert_eq!(delivered_payloads.lock().await.len(), 3);

    gl_srv.abort();
    hook_srv.abort();
}

#[cfg(feature = "intelligence")]
#[tokio::test]
async fn task_event_bus_transitions_trigger_realtime_outbound_webhook() {
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::from_home(dir.path());
    let ctx = AppContext::open(
        paths.clone(),
        Store::File(paths.dev_credentials_file()),
        Arc::new(NoopEventSink),
        false,
    )
    .unwrap();

    let hook_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hook_url = format!("http://{}/task-hook", hook_listener.local_addr().unwrap());
    let received: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let recv_srv = received.clone();
    let hook_srv = tokio::spawn(async move {
        while let Ok((mut stream, _)) = hook_listener.accept().await {
            let (_, body) = read_full_http_request(&mut stream).await;
            if let Ok(v) = serde_json::from_str::<Value>(&body) {
                recv_srv.lock().await.push(v);
            }
            let ok = r#"{"ok":true}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{ok}",
                ok.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
        }
    });

    save_endpoint(
        &ctx,
        SaveWebhookEndpointInput {
            name: "Task Alert".into(),
            url: hook_url,
            enabled: true,
            payload_format: WebhookPayloadFormat::Json,
            events: vec!["task.*".into()],
            proxy_mode: "direct".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    let stop_tx = crate::webhook::spawn_webhook_background_loops(ctx.clone());

    let (task, create_envs) = ctx
        .workspace
        .create_task_with_events(seevon_workspace::CreateTaskInput {
            title: Some("升级鉴权中间件".into()),
            spec: serde_json::from_value(json!({
                "objective": "重构中间件并补充集成测试",
                "workflowId": "software-delivery-v1"
            }))
            .unwrap(),
            submit: true,
        })
        .unwrap();
    ctx.publish_task_events(&create_envs);

    for next in [
        seevon_domain::TaskStatus::Contextualizing,
        seevon_domain::TaskStatus::Planning,
        seevon_domain::TaskStatus::AwaitingApproval,
    ] {
        let (_, envs) = ctx
            .workspace
            .execute_task_command(
                &task.id,
                None,
                seevon_domain::TaskCommand::TransitionStatus {
                    expected_revision: None,
                    next_status: next,
                    reason: Some("方案生成完毕，请审批".into()),
                },
            )
            .unwrap();
        ctx.publish_task_events(&envs);
    }

    for _ in 0..30 {
        if !received.lock().await.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    }

    let payloads = received.lock().await;
    assert_eq!(payloads.len(), 1);
    assert_eq!(payloads[0]["eventType"], "task.awaiting_approval");
    assert_eq!(payloads[0]["object"]["key"], task.id);
    assert!(payloads[0]["taskEventSeq"].as_u64().unwrap() > 0);

    let _ = stop_tx.send(true);
    hook_srv.abort();
}

#[cfg(feature = "intelligence")]
#[tokio::test]
async fn replay_consumes_multiple_pages_without_broadcast() {
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::from_home(dir.path());
    let ctx = AppContext::open(
        paths.clone(),
        Store::File(paths.dev_credentials_file()),
        Arc::new(NoopEventSink),
        false,
    )
    .unwrap();
    assert_eq!(ctx.workspace.webhook_task_cursor().unwrap(), 0);
    for _ in 0..350 {
        ctx.workspace
            .create_task_with_events(seevon_workspace::CreateTaskInput {
                title: Some("离线任务".to_string()),
                spec: serde_json::from_value(
                    json!({"objective":"回放","workflowId":"software-delivery-v1"}),
                )
                .unwrap(),
                submit: true,
            })
            .unwrap();
    }
    let latest = ctx.workspace.latest_task_event_seq().unwrap();
    assert!(latest > 256);
    let (_stop, rx) = tokio::sync::watch::channel(false);
    assert!(super::replay_task_events(&ctx, &rx).await.unwrap());
    while super::replay_task_events(&ctx, &rx).await.unwrap() {}
    assert_eq!(ctx.workspace.webhook_task_cursor().unwrap(), latest);
    assert!(!super::replay_task_events(&ctx, &rx).await.unwrap());
}
