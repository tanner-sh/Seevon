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
        .args(["--json", "todo", "add", "验证登录限流", "--priority", "3", "--jira", "AUTH-42"])
        .output()
        .unwrap();
    assert!(add.status.success(), "stderr: {}", String::from_utf8_lossy(&add.stderr));
    let todo: Value = serde_json::from_slice(&add.stdout).unwrap();
    let todo_id = todo["id"].as_str().unwrap().to_string();
    assert_eq!(todo["refKey"], "AUTH-42");

    // 2. 创建自主任务并关联该待办，随后查询对象双向关联图谱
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
    assert!(link_arr.iter().any(|l| l["relation"] == "delegated_to" && l["targetType"] == "task"));
    assert!(link_arr.iter().any(|l| l["targetType"] == "jira" && l["targetId"] == "AUTH-42"));

    // 3. --read-only 模式下执行写入应返回退出码 5（POLICY_DENIED）
    let denied = Command::new(bin())
        .env("SEEVON_HOME", home.path())
        .args(["--json", "--read-only", "todo", "rm", &todo_id])
        .output()
        .unwrap();
    assert_eq!(denied.status.code(), Some(5));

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
fn cli_mcp_serve_stdio_subprocess_roundtrip() {
    let home = tempfile::tempdir().unwrap();
    let mut child = Command::new(bin())
        .env("SEEVON_HOME", home.path())
        .args(["mcp", "serve", "--read-only", "--toolsets", "core,workspace"])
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

    // --read-only 且限定 core,workspace 时，任何写工具与 jira/gitlab 工具均不应出现在列表中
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
    assert!(!names.contains(&"ws_todo_upsert"));
    assert!(!names.contains(&"jira_issue_context"));

    drop(stdin);
    let status = child.wait().unwrap();
    assert!(status.success());
}
