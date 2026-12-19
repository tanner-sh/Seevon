use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

use serde_json::{Value, json};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_seevon")
}

#[test]
fn cli_end_to_end_workspace_tasks_read_only_and_audit() {
    let home = tempfile::tempdir().unwrap();

    // 1. 创建待办并关联 Jira 单号
    let add = Command::new(bin())
        .env("SEEVON_HOME", home.path())
        .args([
            "--json",
            "todo",
            "add",
            "验证登录限流",
            "--priority",
            "3",
            "--jira",
            "AUTH-42",
        ])
        .output()
        .unwrap();
    assert!(
        add.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&add.stderr)
    );
    let todo: Value = serde_json::from_slice(&add.stdout).unwrap();
    let todo_id = todo["id"].as_str().unwrap().to_string();
    assert_eq!(todo["refKey"], "AUTH-42");

    // 2. 默认关闭智能工作时 task create 应被拒绝；通过 `config set-intelligence true` 开启后可创建自主任务并查询双向关联图谱
    let blocked_task = Command::new(bin())
        .env("SEEVON_HOME", home.path())
        .args(["--json", "task", "create", "未开启时不得创建"])
        .output()
        .unwrap();
    assert_eq!(blocked_task.status.code(), Some(5));

    let enable_out = Command::new(bin())
        .env("SEEVON_HOME", home.path())
        .args(["--json", "config", "set-intelligence", "true"])
        .output()
        .unwrap();
    assert!(enable_out.status.success());

    {
        let task_out = Command::new(bin())
            .env("SEEVON_HOME", home.path())
            .args([
                "--json",
                "task",
                "create",
                "为登录接口实现令牌桶限流并补齐单测",
                "--from-todo",
                &todo_id,
                "--submit",
            ])
            .output()
            .unwrap();
        assert!(task_out.status.success());
        let task: Value = serde_json::from_slice(&task_out.stdout).unwrap();
        assert_eq!(task["status"], "QUEUED");

        let links_out = Command::new(bin())
            .env("SEEVON_HOME", home.path())
            .args(["--json", "task", "links", "todo", &todo_id])
            .output()
            .unwrap();
        assert!(links_out.status.success());
        let links: Value = serde_json::from_slice(&links_out.stdout).unwrap();
        let link_arr = links.as_array().unwrap();
        assert_eq!(link_arr.len(), 2);
        assert!(
            link_arr
                .iter()
                .any(|l| l["relation"] == "delegated_to" && l["targetType"] == "task")
        );
        assert!(
            link_arr
                .iter()
                .any(|l| l["targetType"] == "jira" && l["targetId"] == "AUTH-42")
        );
    }

    // 3. --read-only 模式下执行写入应返回退出码 5（POLICY_DENIED），且 stderr 为合法错误 JSON
    let denied = Command::new(bin())
        .env("SEEVON_HOME", home.path())
        .args(["--json", "--read-only", "todo", "rm", &todo_id])
        .output()
        .unwrap();
    assert_eq!(denied.status.code(), Some(5));
    let err_json: Value = serde_json::from_slice(&denied.stderr).unwrap();
    assert_eq!(err_json["ok"], false);
    assert_eq!(err_json["error"]["code"], "POLICY_DENIED");

    // 4. 审计日志应完整记录允许的写操作与被拦截的写操作
    let audit_out = Command::new(bin())
        .env("SEEVON_HOME", home.path())
        .args(["--json", "audit", "--limit", "10"])
        .output()
        .unwrap();
    assert!(audit_out.status.success());
    let audits: Value = serde_json::from_slice(&audit_out.stdout).unwrap();
    let arr = audits.as_array().unwrap();
    assert!(arr.len() >= 3);
    assert_eq!(arr[0]["action"], "ws_delete_todo");
    assert_eq!(arr[0]["allowed"], false);
}

#[test]
fn cli_mcp_serve_stdio_subprocess_roundtrip_and_readonly_audit() {
    let home = tempfile::tempdir().unwrap();
    let mut child = Command::new(bin())
        .env("SEEVON_HOME", home.path())
        .args([
            "mcp",
            "serve",
            "--read-only",
            "--toolsets",
            "core,workspace,wiki",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());

    let init_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-03-26",
            "clientInfo": { "name": "e2e-runner", "version": "0.1" },
            "capabilities": {}
        }
    });
    writeln!(stdin, "{init_req}").unwrap();
    stdin.flush().unwrap();

    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    let init_resp: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(init_resp["result"]["serverInfo"]["name"], "seevon");

    // --read-only 且限定 core,workspace,wiki 时：暴露只读工具（含 wiki_edit_preview），隐藏一切写工具与 jira/gitlab 工具
    let list_req = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" });
    writeln!(stdin, "{list_req}").unwrap();
    stdin.flush().unwrap();
    line.clear();
    stdout.read_line(&mut line).unwrap();
    let list_resp: Value = serde_json::from_str(&line).unwrap();
    let names: Vec<&str> = list_resp["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(names.contains(&"seevon_today_attention"));
    assert!(names.contains(&"ws_todo_list"));
    assert!(names.contains(&"wiki_edit_preview"));
    assert!(!names.contains(&"ws_todo_upsert"));
    assert!(!names.contains(&"wiki_edit_commit"));
    assert!(!names.contains(&"jira_issue_context"));

    // 尝试越权调用本地写工具 ws_todo_upsert：返回 isError=true 并落盘拒绝审计日志
    let write_req = json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {
            "name": "ws_todo_upsert",
            "arguments": { "title": "越权新建待办" }
        }
    });
    writeln!(stdin, "{write_req}").unwrap();
    stdin.flush().unwrap();
    line.clear();
    stdout.read_line(&mut line).unwrap();
    let write_resp: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(write_resp["result"]["isError"], true);

    drop(stdin);
    let status = child.wait().unwrap();
    assert!(status.success());

    // 通过 CLI `audit --json` 核验网关越权拦截记录
    let audit_out = Command::new(bin())
        .env("SEEVON_HOME", home.path())
        .args(["--json", "audit", "--limit", "10"])
        .output()
        .unwrap();
    assert!(audit_out.status.success());
    let audits: Value = serde_json::from_slice(&audit_out.stdout).unwrap();
    let arr = audits.as_array().unwrap();
    assert!(arr.iter().any(|l| {
        l["channel"] == "mcp"
            && l["actor"] == "e2e-runner"
            && l["action"] == "ws_todo_upsert"
            && l["allowed"] == false
    }));
}

#[test]
fn cli_note_kb_trash_restore_and_backup_restore_roundtrip() {
    let home = tempfile::tempdir().unwrap();
    let backup_dir = tempfile::tempdir().unwrap();
    let backup_file = backup_dir.path().join("workspace-snapshot.db");

    // 确认已移除 `seevon daily` 子命令
    let daily_removed = Command::new(bin())
        .env("SEEVON_HOME", home.path())
        .args(["daily"])
        .output()
        .unwrap();
    assert!(!daily_removed.status.success());

    // 1. 新建笔记与知识库页面
    let note_create = Command::new(bin())
        .env("SEEVON_HOME", home.path())
        .args([
            "--json",
            "note",
            "create",
            "--title",
            "排障复盘笔记",
            "--body",
            "记录网关超时原因",
        ])
        .output()
        .unwrap();
    assert!(note_create.status.success());
    let note: Value = serde_json::from_slice(&note_create.stdout).unwrap();
    let note_id = note["id"].as_str().unwrap().to_string();

    let kb_create = Command::new(bin())
        .env("SEEVON_HOME", home.path())
        .args([
            "--json",
            "kb",
            "create",
            "--title",
            "限流设计规范",
            "--body",
            "# 令牌桶方案",
        ])
        .output()
        .unwrap();
    assert!(kb_create.status.success());
    let kb: Value = serde_json::from_slice(&kb_create.stdout).unwrap();
    let kb_id = kb["id"].as_str().unwrap().to_string();

    // 2. 创建工作空间全量备份快照
    let backup_out = Command::new(bin())
        .env("SEEVON_HOME", home.path())
        .args(["--json", "backup", backup_file.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        backup_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&backup_out.stderr)
    );
    let backup_info: Value = serde_json::from_slice(&backup_out.stdout).unwrap();
    assert_eq!(backup_info["docCount"], 2);
    assert!(backup_info["sizeBytes"].as_u64().unwrap() > 0);

    // 3. 软删除笔记与知识库页面，验证回收站 `--deleted` 查询与 `restore` 恢复
    assert!(
        Command::new(bin())
            .env("SEEVON_HOME", home.path())
            .args(["--json", "note", "rm", &note_id])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(
        Command::new(bin())
            .env("SEEVON_HOME", home.path())
            .args(["--json", "kb", "rm", &kb_id])
            .output()
            .unwrap()
            .status
            .success()
    );

    let deleted_notes: Value = serde_json::from_slice(
        &Command::new(bin())
            .env("SEEVON_HOME", home.path())
            .args(["--json", "note", "--deleted"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert_eq!(deleted_notes.as_array().unwrap().len(), 1);
    assert_eq!(deleted_notes[0]["id"], note_id);

    let deleted_kb: Value = serde_json::from_slice(
        &Command::new(bin())
            .env("SEEVON_HOME", home.path())
            .args(["--json", "kb", "list", "--deleted"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert_eq!(deleted_kb.as_array().unwrap().len(), 1);
    assert_eq!(deleted_kb[0]["id"], kb_id);

    // 从回收站恢复
    let note_restored: Value = serde_json::from_slice(
        &Command::new(bin())
            .env("SEEVON_HOME", home.path())
            .args(["--json", "note", "restore", &note_id])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert_eq!(note_restored["restored"], 1);

    let kb_restored: Value = serde_json::from_slice(
        &Command::new(bin())
            .env("SEEVON_HOME", home.path())
            .args(["--json", "kb", "restore", &kb_id])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert_eq!(kb_restored["restored"], 1);

    // 4. 再次删除并制造增量脏数据，验证 `restore` 从备份文件完整回滚还原
    Command::new(bin())
        .env("SEEVON_HOME", home.path())
        .args(["note", "rm", &note_id])
        .output()
        .unwrap();
    Command::new(bin())
        .env("SEEVON_HOME", home.path())
        .args(["todo", "add", "备份之后的临时脏待办"])
        .output()
        .unwrap();

    let restore_out = Command::new(bin())
        .env("SEEVON_HOME", home.path())
        .args(["--json", "restore", backup_file.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        restore_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&restore_out.stderr)
    );
    let restore_info: Value = serde_json::from_slice(&restore_out.stdout).unwrap();
    assert_eq!(restore_info["docCount"], 2);
    assert_eq!(restore_info["todoCount"], 0);

    let notes_after: Value = serde_json::from_slice(
        &Command::new(bin())
            .env("SEEVON_HOME", home.path())
            .args(["--json", "note", "list"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert_eq!(notes_after.as_array().unwrap().len(), 1);
    assert_eq!(notes_after[0]["title"], "排障复盘笔记");
}

#[test]
fn cli_doctor_auth_and_mcp_install_json_contracts_and_exit_codes() {
    let home = tempfile::tempdir().unwrap();
    let fake_user_home = tempfile::tempdir().unwrap();
    let creds_file = home.path().join("isolated-creds.json");

    // 1. doctor --offline --json 返回合法结构化 JSON
    let doc_out = Command::new(bin())
        .env("SEEVON_HOME", home.path())
        .env("SEEVON_CREDENTIALS_FILE", &creds_file)
        .args(["--json", "doctor", "--offline"])
        .output()
        .unwrap();
    assert!(
        doc_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&doc_out.stderr)
    );
    let doc_json: Value = serde_json::from_slice(&doc_out.stdout).unwrap();
    assert_eq!(doc_json["intelligenceEnabled"], false);
    assert_eq!(doc_json["edition"], "stable");
    assert!(doc_json["configDir"].is_string());
    assert!(doc_json["mcpPolicy"].is_object());
    assert_eq!(doc_json["services"].as_array().unwrap().len(), 3);

    // 2. config set-url + auth set-token --json + auth test --json（失败退出码非 0）+ auth clear-token --json
    let set_url = Command::new(bin())
        .env("SEEVON_HOME", home.path())
        .env("SEEVON_CREDENTIALS_FILE", &creds_file)
        .args(["--json", "config", "set-url", "jira", "http://127.0.0.1:9"])
        .output()
        .unwrap();
    assert!(set_url.status.success());

    let set_tok = Command::new(bin())
        .env("SEEVON_HOME", home.path())
        .env("SEEVON_CREDENTIALS_FILE", &creds_file)
        .args([
            "--json",
            "auth",
            "set-token",
            "jira",
            "--token",
            "secret-pat-xyz",
        ])
        .output()
        .unwrap();
    assert!(
        set_tok.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&set_tok.stderr)
    );
    let set_tok_stdout = String::from_utf8_lossy(&set_tok.stdout);
    assert!(
        !set_tok_stdout.contains("secret-pat-xyz"),
        "不得回显明文 Token"
    );
    let set_tok_json: Value = serde_json::from_slice(&set_tok.stdout).unwrap();
    assert_eq!(set_tok_json["ok"], true);
    assert_eq!(set_tok_json["service"], "jira");
    assert_eq!(set_tok_json["hasToken"], true);

    let auth_test = Command::new(bin())
        .env("SEEVON_HOME", home.path())
        .env("SEEVON_CREDENTIALS_FILE", &creds_file)
        .args(["--json", "auth", "test", "jira"])
        .output()
        .unwrap();
    assert!(
        !auth_test.status.success(),
        "连接失败时 auth test 必须返回非零退出码"
    );
    let auth_test_json: Value = serde_json::from_slice(&auth_test.stdout).unwrap();
    assert_eq!(auth_test_json["ok"], false);
    assert_eq!(auth_test_json["results"][0]["service"], "jira");
    assert_eq!(auth_test_json["results"][0]["connected"], false);

    let clear_tok = Command::new(bin())
        .env("SEEVON_HOME", home.path())
        .env("SEEVON_CREDENTIALS_FILE", &creds_file)
        .args(["--json", "auth", "clear-token", "jira"])
        .output()
        .unwrap();
    assert!(clear_tok.status.success());
    let clear_json: Value = serde_json::from_slice(&clear_tok.stdout).unwrap();
    assert_eq!(clear_json["ok"], true);
    assert_eq!(clear_json["hasToken"], false);

    // 3. mcp install --json、未知 target 报错与 AppImage 复制分支验证
    for target in ["snippet", "claude-code", "codex"] {
        let inst = Command::new(bin())
            .env("SEEVON_HOME", home.path())
            .args([
                "--json",
                "mcp",
                "install",
                "--target",
                target,
                "--read-only",
            ])
            .output()
            .unwrap();
        assert!(inst.status.success(), "target={target} failed");
        let parsed: Value = serde_json::from_slice(&inst.stdout).unwrap();
        assert!(parsed.is_object());
    }

    let bad_target = Command::new(bin())
        .env("SEEVON_HOME", home.path())
        .args(["--json", "mcp", "install", "--target", "non-existent-ide"])
        .output()
        .unwrap();
    assert!(!bad_target.status.success());

    let appimage_install = Command::new(bin())
        .env("SEEVON_HOME", home.path())
        .env("HOME", fake_user_home.path())
        .env("USERPROFILE", fake_user_home.path())
        .env("APPIMAGE", "/opt/Seevon.AppImage")
        .args(["--json", "mcp", "install", "--target", "path"])
        .output()
        .unwrap();
    assert!(
        appimage_install.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&appimage_install.stderr)
    );
    let inst_path_json: Value = serde_json::from_slice(&appimage_install.stdout).unwrap();
    assert_eq!(inst_path_json["ok"], true);
    assert_eq!(inst_path_json["method"], "copy");
    let installed_bin = std::path::PathBuf::from(inst_path_json["installedPath"].as_str().unwrap());
    let meta = std::fs::symlink_metadata(&installed_bin).unwrap();
    assert!(
        meta.is_file() && !meta.file_type().is_symlink(),
        "AppImage 环境必须复制实体二进制而非软链"
    );
}

#[test]
fn cli_daemon_lifecycle_and_task_workbench_commands_work_end_to_end() {
    let home = tempfile::tempdir().unwrap();
    let creds_file = home.path().join("beta-creds.json");

    // 1. 初始守护进程状态为离线，开启智能工作并执行 `seevon daemon start` 独立后台拉起并验证在线
    let st0: Value = serde_json::from_slice(
        &Command::new(bin())
            .env("SEEVON_HOME", home.path())
            .env("SEEVON_CREDENTIALS_FILE", &creds_file)
            .args(["--json", "daemon", "status"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert_eq!(st0["online"], false);

    let en = Command::new(bin())
        .env("SEEVON_HOME", home.path())
        .env("SEEVON_CREDENTIALS_FILE", &creds_file)
        .args(["--json", "config", "set-intelligence", "true"])
        .output()
        .unwrap();
    assert!(en.status.success());

    let started: Value = serde_json::from_slice(
        &Command::new(bin())
            .env("SEEVON_HOME", home.path())
            .env("SEEVON_CREDENTIALS_FILE", &creds_file)
            .args(["--json", "daemon", "start"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert_eq!(started["online"], true);
    assert!(started["pid"].as_u64().unwrap() > 0);

    // 2. 通过 CLI 创建草稿任务、查询 `task workbench`、`task events` 与 `task providers`
    let created: Value = serde_json::from_slice(
        &Command::new(bin())
            .env("SEEVON_HOME", home.path())
            .env("SEEVON_CREDENTIALS_FILE", &creds_file)
            .args([
                "--json",
                "task",
                "create",
                "验证守护进程与 CLI 工作台联动",
                "--title",
                "CLI E2E 任务",
                "--track",
                "fast_thread",
            ])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let tid = created["id"].as_str().unwrap().to_string();

    let wb: Value = serde_json::from_slice(
        &Command::new(bin())
            .env("SEEVON_HOME", home.path())
            .env("SEEVON_CREDENTIALS_FILE", &creds_file)
            .args(["--json", "task", "workbench", &tid])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert_eq!(wb["task"]["id"], tid);

    let events: Value = serde_json::from_slice(
        &Command::new(bin())
            .env("SEEVON_HOME", home.path())
            .env("SEEVON_CREDENTIALS_FILE", &creds_file)
            .args(["--json", "task", "events", "--task-id", &tid])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert!(!events.as_array().unwrap().is_empty());

    let providers: Value = serde_json::from_slice(
        &Command::new(bin())
            .env("SEEVON_HOME", home.path())
            .env("SEEVON_CREDENTIALS_FILE", &creds_file)
            .args(["--json", "task", "providers"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert_eq!(providers.as_array().unwrap().len(), 6);

    // 3. 优雅停止后台守护进程并确认下线
    let stopped: Value = serde_json::from_slice(
        &Command::new(bin())
            .env("SEEVON_HOME", home.path())
            .env("SEEVON_CREDENTIALS_FILE", &creds_file)
            .args(["--json", "daemon", "stop"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert_eq!(stopped["online"], false);
}

#[test]
fn cli_daemon_full_fast_thread_worktree_checkpoint_validation_and_delivery_e2e() {
    let home = tempfile::tempdir().unwrap();
    let creds_file = home.path().join("e2e-creds.json");
    let repo_dir = tempfile::tempdir().unwrap();
    let mock_bin_dir = tempfile::tempdir().unwrap();

    let en = Command::new(bin())
        .env("SEEVON_HOME", home.path())
        .env("SEEVON_CREDENTIALS_FILE", &creds_file)
        .args(["--json", "config", "set-intelligence", "true"])
        .output()
        .unwrap();
    assert!(en.status.success());

    // 1. 初始化真实本地 Git 仓库
    let run_git = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(repo_dir.path())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run_git(&["init", "-b", "main"]);
    run_git(&["config", "user.name", "Seevon E2E"]);
    run_git(&["config", "user.email", "e2e@seevon.local"]);
    std::fs::write(repo_dir.path().join("README.md"), "# Demo Repo\n").unwrap();
    run_git(&["add", "."]);
    run_git(&["commit", "-m", "initial commit"]);

    // 2. 构造符合 Claude Code stream-json 官方协议的跨进程测试桩脚本
    let mock_claude = mock_bin_dir.path().join("mock-claude");
    let script = r#"#!/usr/bin/env python3
import json, os, sys

if "--version" in sys.argv:
    print("claude 1.2.3-mock")
    sys.exit(0)

# 验证隔离 BYOK API Key 已仅对子进程环境注入
assert os.environ.get("ANTHROPIC_API_KEY", "").startswith("sk-ant-e2e-"), "missing isolated API key"

print(json.dumps({"type": "system", "subtype": "init", "session_id": "sess-cli-e2e"}), flush=True)
for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    frame = json.loads(raw)
    if frame.get("type") == "user":
        with open("feature.txt", "w", encoding="utf-8") as f:
            f.write("implemented in isolated worktree\n")
        print(json.dumps({
            "type": "assistant",
            "message": {"content": [{"type": "text", "text": "已在隔离 Worktree 完成 feature.txt 实现。"}]}
        }), flush=True)
        print(json.dumps({
            "type": "result",
            "subtype": "success",
            "session_id": "sess-cli-e2e",
            "result": "已在隔离 Worktree 完成 feature.txt 实现。",
            "usage": {"input_tokens": 120, "output_tokens": 45},
            "total_cost_usd": 0.0012
        }), flush=True)
        break
"#;
    std::fs::write(&mock_claude, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&mock_claude, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let run_cli = |args: &[&str]| -> Value {
        let out = Command::new(bin())
            .env("SEEVON_HOME", home.path())
            .env("SEEVON_CREDENTIALS_FILE", &creds_file)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "seevon {args:?} failed (code {:?}): stdout={} stderr={}",
            out.status.code(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    };

    // 3. 启动真实后台守护进程，登记带隔离 BYOK 密钥的 Profile 并执行健康探测
    let daemon = run_cli(&["--json", "daemon", "start"]);
    assert_eq!(daemon["online"], true);

    let profile = run_cli(&[
        "--json",
        "task",
        "profile-save",
        "--name",
        "E2E Claude",
        "--provider",
        "claude_code",
        "--executable",
        mock_claude.to_str().unwrap(),
        "--api-key",
        "sk-ant-e2e-secret-999",
    ]);
    let profile_id = profile["id"].as_str().unwrap().to_string();
    assert_eq!(profile["hasApiKey"], true);

    let probe = run_cli(&["--json", "task", "probe", &profile_id]);
    assert_eq!(probe["readyForExecution"], true);

    // 4. 创建来源待办并委托给后台守护进程在 IsolatedWorktree 中执行
    let todo = run_cli(&["--json", "todo", "add", "实现 feature.txt 并自动交付"]);
    let todo_id = todo["id"].as_str().unwrap().to_string();

    let created = run_cli(&[
        "--json",
        "task",
        "create",
        "请在工作区新建 feature.txt",
        "--from-todo",
        &todo_id,
        "--workspace",
        repo_dir.path().to_str().unwrap(),
        "--profile-id",
        &profile_id,
        "--submit",
    ]);
    let task_id = created["id"].as_str().unwrap().to_string();

    // 5. 轮询等待后台守护进程完成会话轮次、隐藏检查点捕获与 D-10 独立验收（进入 AWAITING_APPROVAL）
    let mut final_wb = Value::Null;
    for _ in 0..80 {
        let wb = run_cli(&["--json", "task", "workbench", &task_id]);
        let st = wb["task"]["status"].as_str().unwrap_or("");
        if st == "AWAITING_APPROVAL" || st == "DELIVERED" || st == "FAILED" {
            final_wb = wb;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert_eq!(
        final_wb["task"]["status"], "AWAITING_APPROVAL",
        "unexpected workbench state: {final_wb}"
    );
    assert!(
        !final_wb["checkpoints"].as_array().unwrap().is_empty(),
        "expected turn checkpoint"
    );
    assert!(
        final_wb["latestValidation"]["candidateHash"]
            .as_str()
            .is_some(),
        "expected D-10 validation result"
    );

    // 此时原仓库目录仍保持干净（证明 IsolatedWorktree 物理隔离生效）
    assert!(!repo_dir.path().join("feature.txt").exists());

    // 6. 查询三态结构化 Diff，确认检测到 feature.txt 新增
    let diff = run_cli(&["--json", "task", "diff", &task_id, "--scope", "branch"]);
    assert!(
        diff["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["path"] == "feature.txt")
    );

    // 7. 确认交付并将已验真补丁应用回原仓库，同时核验来源待办已自动勾选完成、密钥未泄露到事件流
    let delivered = run_cli(&["--json", "task", "deliver", &task_id, "--apply-patch"]);
    assert_eq!(delivered["task"]["status"], "DELIVERED");
    assert_eq!(
        std::fs::read_to_string(repo_dir.path().join("feature.txt")).unwrap(),
        "implemented in isolated worktree\n"
    );

    let updated_todo = run_cli(&["--json", "todo", "get", &todo_id]);
    assert_eq!(updated_todo["done"], true);

    let events_raw = Command::new(bin())
        .env("SEEVON_HOME", home.path())
        .env("SEEVON_CREDENTIALS_FILE", &creds_file)
        .args(["--json", "task", "events", "--task-id", &task_id])
        .output()
        .unwrap()
        .stdout;
    let events_str = String::from_utf8_lossy(&events_raw);
    assert!(
        !events_str.contains("sk-ant-e2e-secret-999"),
        "API key must never leak into events"
    );

    let stopped = run_cli(&["--json", "daemon", "stop"]);
    assert_eq!(stopped["online"], false);
}

#[test]
fn cli_default_disabled_intelligence_rejects_task_and_daemon_start_while_preserving_todo_and_doctor() {
    let home = tempfile::tempdir().unwrap();
    let creds_file = home.path().join("stable-creds.json");

    // 1. 默认关闭智能工作时 `seevon task list` 与 `seevon daemon start` 必须以策略拒绝（退出码 5）失败
    let blocked_task = Command::new(bin())
        .env("SEEVON_HOME", home.path())
        .env("SEEVON_CREDENTIALS_FILE", &creds_file)
        .args(["--json", "task", "list"])
        .output()
        .unwrap();
    assert_eq!(
        blocked_task.status.code(),
        Some(5),
        "关闭智能工作时 task list 应返回 POLICY_DENIED"
    );

    let blocked_daemon = Command::new(bin())
        .env("SEEVON_HOME", home.path())
        .env("SEEVON_CREDENTIALS_FILE", &creds_file)
        .args(["--json", "daemon", "start"])
        .output()
        .unwrap();
    assert_eq!(
        blocked_daemon.status.code(),
        Some(5),
        "关闭智能工作时 daemon start 应返回 POLICY_DENIED"
    );

    // 2. Shell 补全脚本可正常输出
    let comp = Command::new(bin())
        .env("SEEVON_HOME", home.path())
        .args(["completions", "zsh"])
        .output()
        .unwrap();
    assert!(comp.status.success());

    // 3. `seevon todo` 与 `seevon doctor --json`（edition == "stable"）正常工作
    let add_todo = Command::new(bin())
        .env("SEEVON_HOME", home.path())
        .env("SEEVON_CREDENTIALS_FILE", &creds_file)
        .args(["--json", "todo", "add", "正式版核心待办"])
        .output()
        .unwrap();
    assert!(add_todo.status.success());

    let list_todo = Command::new(bin())
        .env("SEEVON_HOME", home.path())
        .env("SEEVON_CREDENTIALS_FILE", &creds_file)
        .args(["--json", "todo", "list"])
        .output()
        .unwrap();
    assert!(list_todo.status.success());
    let todos: Value = serde_json::from_slice(&list_todo.stdout).unwrap();
    assert_eq!(todos.as_array().unwrap().len(), 1);
    assert_eq!(todos[0]["title"], "正式版核心待办");

    let doc_json_out = Command::new(bin())
        .env("SEEVON_HOME", home.path())
        .env("SEEVON_CREDENTIALS_FILE", &creds_file)
        .args(["--json", "doctor", "--offline"])
        .output()
        .unwrap();
    assert!(doc_json_out.status.success());
    let doc_json: Value = serde_json::from_slice(&doc_json_out.stdout).unwrap();
    assert_eq!(doc_json["edition"], "stable");
    assert_eq!(doc_json["activeTodos"], 1);
    assert_eq!(doc_json["activeTasks"], 0);

    let doc_human_out = Command::new(bin())
        .env("SEEVON_HOME", home.path())
        .env("SEEVON_CREDENTIALS_FILE", &creds_file)
        .args(["doctor", "--offline"])
        .output()
        .unwrap();
    assert!(doc_human_out.status.success());
    let doc_human = String::from_utf8_lossy(&doc_human_out.stdout);
    assert!(doc_human.contains("stable"));
    assert!(!doc_human.contains("自主任务"));
}

#[test]
fn cli_webhook_lifecycle_test_ping_and_secret_isolation() {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let home = tempfile::tempdir().unwrap();
    let creds_file = home.path().join("dev-credentials.json");

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let hook_url = format!("http://{addr}/hooks/e2e");

    let srv = std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            let body = r#"{"code":0,"msg":"ok"}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            return req;
        }
        String::new()
    });

    let run = |args: &[&str]| -> Value {
        let out = Command::new(bin())
            .env("SEEVON_HOME", home.path())
            .env("SEEVON_CREDENTIALS_FILE", &creds_file)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "cmd {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    };

    let added = run(&[
        "--json",
        "webhook",
        "add",
        "--name",
        "E2E Hook",
        "--url",
        &hook_url,
        "--format",
        "json",
        "--events",
        "jira.issue.assigned,gitlab.mr.review_requested",
        "--secret",
        "whsec_e2e_super_secret",
        "--header",
        "X-Custom-Auth: bearer-e2e-99",
    ]);
    let ep_id = added["id"].as_str().unwrap().to_string();
    assert_eq!(added["hasSigningSecret"], true);
    // 列表与回执绝不回显明文密钥
    let added_str = serde_json::to_string(&added).unwrap();
    assert!(!added_str.contains("whsec_e2e_super_secret"));
    assert!(!added_str.contains("bearer-e2e-99"));

    let tested = run(&[
        "--json",
        "webhook",
        "test",
        &ep_id,
        "--event",
        "gitlab.mr.review_requested",
    ]);
    assert_eq!(tested["ok"], true);
    assert_eq!(tested["httpStatus"], 200);

    let captured_req = srv.join().unwrap();
    let lower_req = captured_req.to_ascii_lowercase();
    assert!(lower_req.contains("x-seevon-signature-256: sha256="));
    assert!(lower_req.contains("x-custom-auth: bearer-e2e-99"));
    assert!(captured_req.contains("gitlab.mr.review_requested"));

    let deliveries = run(&["--json", "webhook", "deliveries", "--endpoint", &ep_id]);
    assert_eq!(deliveries.as_array().unwrap().len(), 1);
    assert_eq!(deliveries[0]["status"], "delivered");

    let disabled = run(&["--json", "webhook", "disable", &ep_id]);
    assert_eq!(disabled["enabled"], false);

    let removed = run(&["--json", "webhook", "remove", &ep_id]);
    assert_eq!(removed["deleted"], true);
}
