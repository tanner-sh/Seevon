//! CLI 输出格式化层：`--json` 输出确定性 JSON 供脚本与 Agent 解析；默认终端模式输出紧凑可读的中文摘要与对齐列表。

use seevon_core::Error;
use serde_json::{Value, json};

pub fn exit_code_for(err: &Error) -> i32 {
    match err {
        Error::NotConfigured(_)
        | Error::MissingToken(_)
        | Error::SessionRequired(_)
        | Error::Unauthorized { .. } => 3,
        Error::Conflict(_) => 4,
        Error::PolicyDenied(_) | Error::Forbidden { .. } => 5,
        _ => 1,
    }
}

pub fn error_code_str(err: &Error) -> &'static str {
    match err {
        Error::NotConfigured(_) => "NOT_CONFIGURED",
        Error::MissingToken(_) => "MISSING_TOKEN",
        Error::SessionRequired(_) => "SESSION_REQUIRED",
        Error::InvalidUrl(_) => "INVALID_URL",
        Error::Unauthorized { .. } => "UNAUTHORIZED",
        Error::Forbidden { .. } => "FORBIDDEN",
        Error::Conflict(_) => "CONFLICT",
        Error::PolicyDenied(_) => "POLICY_DENIED",
        Error::Http { .. } => "HTTP_ERROR",
        Error::Network(_) => "NETWORK_ERROR",
        Error::Keyring(_) => "KEYRING_ERROR",
        Error::Io(_) => "IO_ERROR",
        Error::Json(_) => "JSON_ERROR",
        Error::Other(_) => "ERROR",
    }
}

pub fn print_error(err: &Error, json_mode: bool) {
    let detail = err.diagnostic();
    let has_detail = detail != err.to_string();
    if json_mode {
        let mut error = json!({
            "code": error_code_str(err),
            "message": err.to_string(),
            "exitCode": exit_code_for(err)
        });
        // 网络、HTTP 错误附带底层原因，便于脚本与 Agent 排查
        if has_detail {
            error["detail"] = json!(detail);
        }
        let payload = json!({ "ok": false, "error": error });
        eprintln!(
            "{}",
            serde_json::to_string_pretty(&payload).unwrap_or_else(|_| err.to_string())
        );
    } else {
        eprintln!("错误：{}", err);
        if has_detail && std::env::var_os("SEEVON_DEBUG").is_some() {
            eprintln!("详情：{detail}");
        }
    }
}

pub fn print_json(val: &Value) {
    println!(
        "{}",
        serde_json::to_string_pretty(val).unwrap_or_else(|_| val.to_string())
    );
}

pub fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

pub fn b(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(false)
}

pub fn u(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(Value::as_u64).unwrap_or(0)
}

pub fn print_todos(val: &Value, json_mode: bool) {
    if json_mode {
        return print_json(val);
    }
    let Some(items) = val.as_array() else {
        return print_json(val);
    };
    if items.is_empty() {
        println!("暂无匹配的待办事项。");
        return;
    }
    for t in items {
        let check = if b(t, "done") { "[x]" } else { "[ ]" };
        let pri = match t.get("priority").and_then(Value::as_i64).unwrap_or(0) {
            3 => "P1",
            2 => "P2",
            1 => "P3",
            _ => "  ",
        };
        let due = t
            .get("due")
            .and_then(Value::as_str)
            .filter(|d| !d.is_empty())
            .map(|d| format!(" (截止 {d})"))
            .unwrap_or_default();
        let ref_tag = t
            .get("refKey")
            .and_then(Value::as_str)
            .filter(|k| !k.is_empty())
            .map(|k| format!(" [{k}]"))
            .unwrap_or_default();
        println!(
            "{check} {pri} {:<36} {}{}{}",
            s(t, "id"),
            s(t, "title"),
            ref_tag,
            due
        );
    }
}

pub fn print_docs(val: &Value, json_mode: bool) {
    if json_mode {
        return print_json(val);
    }
    let Some(items) = val.as_array() else {
        return print_json(val);
    };
    if items.is_empty() {
        println!("暂无文档。");
        return;
    }
    for d in items {
        let pin = if b(d, "pinned") { "★ " } else { "  " };
        let title = match s(d, "title") {
            "" => "(无标题)",
            t => t,
        };
        println!("{pin}{:<36}  {}", s(d, "id"), title);
    }
}

pub fn print_attention(val: &Value, json_mode: bool) {
    if json_mode {
        return print_json(val);
    }
    let items = val
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if items.is_empty() {
        println!("✓ 当前没有需要紧急处理的事项。");
    } else {
        println!("需要关注（共 {} 项）：", items.len());
        for item in items {
            let key = item
                .get("key")
                .and_then(Value::as_str)
                .filter(|k| !k.is_empty())
                .map(|k| format!("[{k}] "))
                .unwrap_or_default();
            println!(
                "  • [{:<8}] {}{} — {}",
                s(&item, "source"),
                key,
                s(&item, "title"),
                s(&item, "reason")
            );
        }
    }
    if let Some(notes) = val.get("notes").and_then(Value::as_array) {
        for note in notes.iter().filter_map(Value::as_str) {
            eprintln!("提示：{note}");
        }
    }
}

pub fn print_tasks(val: &Value, json_mode: bool) {
    if json_mode {
        return print_json(val);
    }
    let Some(items) = val.as_array() else {
        return print_json(val);
    };
    if items.is_empty() {
        println!("暂无自主任务。");
        return;
    }
    for t in items {
        println!(
            "{:<36}  [{:<17}] v{:<3} {}",
            s(t, "id"),
            s(t, "status"),
            u(t, "revision"),
            s(t, "title")
        );
    }
}

pub fn print_doctor(val: &Value, ipc_pid: Option<u32>, json_mode: bool) {
    if json_mode {
        let mut merged = val.clone();
        if let Some(obj) = merged.as_object_mut() {
            obj.insert("desktopIpcPid".into(), json!(ipc_pid));
        }
        return print_json(&merged);
    }
    let intelligence_enabled = b(val, "intelligenceEnabled");
    let edition = match s(val, "edition") {
        "" => {
            if intelligence_enabled {
                "beta"
            } else {
                "stable"
            }
        }
        ed => ed,
    };
    println!("Seevon 环境与健康诊断（{edition}）");
    println!(
        "  智能工作: {}",
        if intelligence_enabled {
            "已开启（Beta）"
        } else {
            "未开启（可在设置中开启）"
        }
    );
    println!("  配置目录: {}", s(val, "configDir"));
    println!("  数据目录: {}", s(val, "dataDir"));
    println!("  缓存目录: {}", s(val, "cacheDir"));
    println!("  设备标识: {}", s(val, "deviceId"));
    match ipc_pid {
        Some(pid) => {
            println!("  桌面协同: ✓ 在线（PID {pid}，CLI/MCP 自动复用本地 IPC 并实时刷新界面）")
        }
        None => println!("  桌面协同: ○ 未启动（CLI/MCP 当前以独立 SQLite WAL 直连模式运行）"),
    }
    if intelligence_enabled {
        println!(
            "  本地数据: 活跃待办 {} 条 · 自主任务 {} 个 · 本机问题库 {} 条 · 本机 Wiki 库 {} 页",
            u(val, "activeTodos"),
            u(val, "activeTasks"),
            u(val, "jiraIndexedIssues"),
            u(val, "wikiIndexedPages")
        );
    } else {
        println!(
            "  本地数据: 活跃待办 {} 条 · 本机问题库 {} 条 · 本机 Wiki 库 {} 页",
            u(val, "activeTodos"),
            u(val, "jiraIndexedIssues"),
            u(val, "wikiIndexedPages")
        );
    }
    if let Some(mcp) = val.get("mcpPolicy") {
        let ro = b(mcp, "readOnly");
        let writes: Vec<&str> = mcp
            .get("allowWriteServices")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        println!(
            "  MCP 策略: 本地只读={} · 允许外部写入连接器={}",
            ro,
            if writes.is_empty() {
                "无（默认安全只读）".into()
            } else {
                writes.join(", ")
            }
        );
    }
    println!("\n连接器状态：");
    if let Some(services) = val.get("services").and_then(Value::as_array) {
        for svc in services {
            let label = s(svc, "label");
            if !b(svc, "configured") {
                println!("  - {:<10} 未配置地址", label);
            } else if !b(svc, "hasToken") {
                println!("  ✗ {:<10} 已配置地址，缺少 Token", label);
            } else if b(svc, "connected") {
                let info = &svc["info"];
                println!(
                    "  ✓ {:<10} {} ({}) 版本 {}",
                    label,
                    s(info, "displayName"),
                    s(info, "username"),
                    info.get("serverVersion")
                        .and_then(Value::as_str)
                        .unwrap_or("未知")
                );
            } else if let Some(err) = svc.get("error").and_then(Value::as_str) {
                println!("  ✗ {:<10} 连接失败：{err}", label);
            } else {
                println!("  • {:<10} 已配置（跳过网络探测）", label);
            }
        }
    }
}
