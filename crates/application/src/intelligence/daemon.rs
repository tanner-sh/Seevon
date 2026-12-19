//! 本机守护进程生命周期管理（`seevon daemon serve / status / stop`，PRD D-14 / §16）：
//! - 与桌面端 `seevon.sock` 物理分离，独占 `<cache_dir>/daemon.json` + `daemon.sock`；
//! - 关闭或重启桌面窗口时任务会话不中断；桌面端重连后通过游标 `after_seq` 追赶并实时转发流式事件。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use seevon_core::{AppPaths, Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::context::AppContext;
use crate::ipc::{
    IpcCallOutcome, exe_stamp_of, probe_daemon_ipc, start_daemon_ipc_server,
    subscribe_endpoint_events, try_call_daemon_ipc_detailed,
};
use crate::policy::CallerInfo;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonStatus {
    pub online: bool,
    pub enabled: bool,
    pub pid: Option<u32>,
    pub started_at: Option<i64>,
    pub transport: Option<String>,
    pub active_tasks: usize,
}

/// 查询当前守护进程在线状态与活跃任务数。
pub async fn daemon_status(ctx: &Arc<AppContext>) -> Result<DaemonStatus> {
    let enabled = ctx.config().intelligence.daemon_enabled;
    if ctx.is_daemon_host() {
        let active_tasks = ctx.intelligence().active_session_count().await;
        return Ok(DaemonStatus {
            online: true,
            enabled,
            pid: Some(std::process::id()),
            started_at: None,
            transport: Some(if cfg!(unix) {
                "unix".into()
            } else {
                "tcp".into()
            }),
            active_tasks,
        });
    }

    if let Some(meta) = probe_daemon_ipc(&ctx.paths).await {
        ctx.set_external_daemon_online(meta.pid != std::process::id());
        let active_tasks = match try_call_daemon_ipc_detailed(
            &ctx.paths,
            &CallerInfo::desktop(),
            "daemon_active_count",
            &json!({}),
        )
        .await
        {
            IpcCallOutcome::Completed(Ok(v)) => {
                v.get("activeTasks").and_then(|n| n.as_u64()).unwrap_or(0) as usize
            }
            _ => 0,
        };
        return Ok(DaemonStatus {
            online: true,
            enabled,
            pid: Some(meta.pid),
            started_at: Some(meta.started_at),
            transport: Some(meta.transport),
            active_tasks,
        });
    }

    ctx.set_external_daemon_online(false);
    let in_proc_active = ctx.intelligence().active_session_count().await;
    Ok(DaemonStatus {
        online: false,
        enabled,
        pid: None,
        started_at: None,
        transport: None,
        active_tasks: in_proc_active,
    })
}

/// 在当前进程阻塞运行 `seevon daemon serve` 主循环（幂等防重入，支持崩溃未完任务恢复与优雅退出）。
pub async fn run_daemon_serve(ctx: Arc<AppContext>) -> Result<()> {
    // 跨进程单实例互斥锁：并发拉起或旧实例退出中时，仅一个进程能成为守护进程；旧实例退出期间最多等待 6 秒。
    let Some(_instance_lock) = acquire_daemon_lock(&ctx.paths, Duration::from_secs(6)).await else {
        return Ok(());
    };
    if probe_daemon_ipc(&ctx.paths).await.is_some() {
        return Ok(());
    }
    ctx.mark_as_daemon_host();
    let server = start_daemon_ipc_server(ctx.clone()).await?;
    let runtime = ctx.intelligence();
    let _ = runtime.recover_unfinished_runs().await;
    let webhook_stop = crate::webhook::spawn_webhook_background_loops(ctx.clone());

    tokio::select! {
        _ = runtime.wait_for_daemon_shutdown() => {}
        _ = tokio::signal::ctrl_c() => {}
    }

    let _ = webhook_stop.send(true);
    runtime.graceful_stop_all().await;
    server.shutdown();
    Ok(())
}

/// 持有期间保证本机（同一 cache_dir）只有一个守护进程；进程退出（含崩溃）时由操作系统自动释放。
pub struct DaemonInstanceLock(#[allow(dead_code)] std::fs::File);

async fn acquire_daemon_lock(paths: &AppPaths, wait: Duration) -> Option<DaemonInstanceLock> {
    let path = paths.daemon_meta_file().with_file_name("daemon.lock");
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        let deadline = std::time::Instant::now() + wait;
        loop {
            // SAFETY: fd 在 `file` 存活期间有效；flock 仅操作内核锁状态。
            if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                return Some(DaemonInstanceLock(file));
            }
            // 已有健康守护进程在线则立即退出；仅在旧实例退出过程中（IPC 已下线但锁未释放）才等待。
            if std::time::Instant::now() >= deadline || probe_daemon_ipc(paths).await.is_some() {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    #[cfg(not(unix))]
    {
        let _ = wait;
        Some(DaemonInstanceLock(file))
    }
}

/// 请求在线守护进程优雅停止。
pub async fn request_daemon_stop(ctx: &Arc<AppContext>) -> Result<DaemonStatus> {
    if ctx.is_daemon_host() {
        ctx.intelligence().trigger_daemon_shutdown();
        return daemon_status(ctx).await;
    }
    if probe_daemon_ipc(&ctx.paths).await.is_some() {
        let _ = try_call_daemon_ipc_detailed(
            &ctx.paths,
            &CallerInfo::desktop(),
            "daemon_shutdown_internal",
            &json!({}),
        )
        .await;
        for _ in 0..25 {
            if probe_daemon_ipc(&ctx.paths).await.is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
    }
    daemon_status(ctx).await
}

/// 从桌面端或 CLI 拉起独立后台 `seevon daemon serve` 子进程并等待其就绪。
pub async fn ensure_daemon_started(
    ctx: &Arc<AppContext>,
    sidecar_binary: Option<&Path>,
) -> Result<DaemonStatus> {
    if ctx.is_daemon_host() {
        return daemon_status(ctx).await;
    }
    let bin = resolve_seevon_cli_binary(sidecar_binary)?;
    if let Some(meta) = probe_daemon_ipc(&ctx.paths).await {
        let expected = exe_stamp_of(&bin);
        // 在线守护进程来自已被替换的旧二进制（重新编译/安装后）时，优雅停止并换成新版本，避免长期遗留旧进程。
        if expected.is_empty() || meta.exe_stamp == expected {
            return daemon_status(ctx).await;
        }
        request_daemon_stop(ctx).await?;
        if probe_daemon_ipc(&ctx.paths).await.is_some() {
            return daemon_status(ctx).await;
        }
    }
    let mut cmd = std::process::Command::new(&bin);
    cmd.arg("daemon")
        .arg("serve")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        cmd.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
    }

    cmd.spawn()
        .map_err(|e| Error::Other(format!("拉起后台守护进程 `{}` 失败：{e}", bin.display())))?;

    for _ in 0..40 {
        if probe_daemon_ipc(&ctx.paths).await.is_some() {
            return daemon_status(ctx).await;
        }
        tokio::time::sleep(Duration::from_millis(75)).await;
    }
    Err(Error::Other(
        "后台守护进程启动超时，未检测到就绪 IPC 端点".into(),
    ))
}

/// 供桌面 GUI 进程启动后台流式事件桥：当外部 `seevon daemon serve` 在线时，实时订阅其事件流并转发至本进程 `EventSink`。
pub fn spawn_daemon_event_bridge(ctx: Arc<AppContext>) -> tokio::sync::watch::Sender<bool> {
    let (stop_tx, mut stop_rx) = tokio::sync::watch::channel(false);
    if ctx.is_daemon_host() {
        return stop_tx;
    }
    tokio::spawn(async move {
        let mut cursor = ctx.workspace.latest_task_event_seq().unwrap_or(0);
        loop {
            if *stop_rx.borrow() {
                break;
            }
            if !ctx.is_intelligence_enabled() {
                ctx.set_external_daemon_online(false);
                tokio::select! {
                    _ = stop_rx.changed() => {
                        if *stop_rx.borrow() {
                            break;
                        }
                    }
                    _ = tokio::time::sleep(Duration::from_millis(800)) => {}
                }
                continue;
            }
            if probe_daemon_ipc(&ctx.paths).await.is_some() {
                ctx.set_external_daemon_online(true);
                let endpoint = ctx.paths.daemon_meta_file();
                let bridge_ctx = ctx.clone();
                if let Ok(next_seq) = subscribe_endpoint_events(
                    &endpoint,
                    &CallerInfo::desktop(),
                    None,
                    cursor,
                    stop_rx.clone(),
                    move |env| {
                        bridge_ctx.publish_task_events(std::slice::from_ref(&env));
                        true
                    },
                )
                .await
                {
                    cursor = cursor.max(next_seq);
                }
                ctx.set_external_daemon_online(probe_daemon_ipc(&ctx.paths).await.is_some());
            } else {
                ctx.set_external_daemon_online(false);
            }
            tokio::select! {
                _ = stop_rx.changed() => {
                    if *stop_rx.borrow() {
                        break;
                    }
                }
                _ = tokio::time::sleep(Duration::from_millis(800)) => {}
            }
        }
    });
    stop_tx
}

fn resolve_seevon_cli_binary(explicit: Option<&Path>) -> Result<PathBuf> {
    if let Some(p) = explicit
        && p.is_file()
    {
        return Ok(p.to_path_buf());
    }
    if let Ok(cur) = std::env::current_exe() {
        let exe_name = if cfg!(windows) {
            "seevon.exe"
        } else {
            "seevon"
        };
        if cur.file_name().and_then(|n| n.to_str()) == Some(exe_name) {
            return Ok(cur);
        }
        if let Some(dir) = cur.parent() {
            let sibling = dir.join(exe_name);
            if sibling.is_file() {
                return Ok(sibling);
            }
            // Tauri 打包 sidecar 可能带有 target triple 后缀（如 `seevon-aarch64-apple-darwin`）
            if let Ok(entries) = std::fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if let Some(name) = p.file_name().and_then(|n| n.to_str())
                        && name.starts_with("seevon-")
                        && !name.contains("desktop")
                        && p.is_file()
                    {
                        return Ok(p);
                    }
                }
            }
        }
    }
    if let Some(found) = seevon_agent_gateway::resolve_binary(None, &["seevon"]) {
        return Ok(found);
    }
    Err(Error::Other(
        "未找到 `seevon` CLI 可执行文件，无法拉起独立守护进程".into(),
    ))
}

/// 判断目标调用是否应自动转发至在线的外部 `seevon daemon serve` 守护进程。
pub async fn try_forward_to_external_daemon(
    ctx: &Arc<AppContext>,
    caller: &CallerInfo,
    method: &str,
    params: &serde_json::Value,
) -> Option<Result<serde_json::Value>> {
    if ctx.is_daemon_host() || !ctx.config().intelligence.daemon_enabled {
        return None;
    }
    let meta = probe_daemon_ipc(&ctx.paths).await?;
    if meta.pid == std::process::id() {
        return None;
    }
    match try_call_daemon_ipc_detailed(&ctx.paths, caller, method, params).await {
        IpcCallOutcome::Completed(res) => Some(res),
        IpcCallOutcome::DisconnectedAfterSend => Some(Err(Error::Other(
            "独立守护进程在处理任务操作期间中断连接，请检查任务最新状态".into(),
        ))),
        IpcCallOutcome::Unavailable => None,
    }
}

pub fn cleanup_stale_daemon_meta(paths: &AppPaths) {
    let _ = std::fs::remove_file(paths.daemon_meta_file());
}
