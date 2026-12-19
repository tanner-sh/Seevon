//! 本机安全 IPC 通道与智能双模路由（Hybrid Backend）：
//! - **Server**：嵌入桌面端进程启动，Unix（macOS/Linux）监听 `0600` Unix Domain Socket，Windows 监听 `127.0.0.1` 随机端口，配合 `0600` 端点元数据文件中的每次启动随机令牌双重鉴权；
//! - **Backend**：供 CLI 与 MCP 客户端使用——桌面端运行时自动走本地 IPC（实时刷新 UI + 免钥匙串重复弹窗 + 复用 SSO 会话）；桌面端未启动或中途退出时，毫秒级无缝回退至进程内直连 `AppContext`。

use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use seevon_core::secrets::Store;
use seevon_core::{AppPaths, Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::context::{AppContext, NoopEventSink};
use crate::policy::{CallerInfo, Channel, record_denied_audit};
use crate::rpc::{self, RpcErrorPayload};

const MAX_IPC_LINE_BYTES: usize = 32 * 1024 * 1024;
const IPC_CONNECT_TIMEOUT: Duration = Duration::from_millis(250);
const IPC_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const IPC_REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcEndpointMeta {
    pub pid: u32,
    pub transport: String,
    pub address: String,
    pub token: String,
    pub started_at: i64,
    /// 宿主可执行文件指纹（路径|修改时间|大小）；用于识别重新编译/安装后遗留的旧版守护进程。
    #[serde(default)]
    pub exe_stamp: String,
}

/// 计算可执行文件指纹，无法读取元数据时返回空串。
pub fn exe_stamp_of(path: &Path) -> String {
    let Ok(md) = std::fs::metadata(path) else {
        return String::new();
    };
    let mtime = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let canon = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    format!("{}|{}|{}", canon.display(), mtime, md.len())
}

fn current_exe_stamp() -> String {
    std::env::current_exe()
        .map(|p| exe_stamp_of(&p))
        .unwrap_or_default()
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireRequest {
    token: String,
    caller: CallerInfo,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireResponse {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<RpcErrorPayload>,
}

pub struct IpcServerHandle {
    endpoint_file: PathBuf,
    socket_path: Option<PathBuf>,
    shutdown: tokio::sync::watch::Sender<bool>,
}

impl IpcServerHandle {
    pub fn shutdown(self) {
        let _ = self.shutdown.send(true);
    }
}

impl Drop for IpcServerHandle {
    fn drop(&mut self) {
        let _ = self.shutdown.send(true);
        let _ = std::fs::remove_file(&self.endpoint_file);
        if let Some(sock) = &self.socket_path {
            let _ = std::fs::remove_file(sock);
        }
    }
}

fn write_private_file(path: &Path, content: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
    }
    let tmp = path.with_extension("tmp");
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let mut f = opts.open(&tmp)?;
    f.write_all(content)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, path)
}

/// 在活跃的 Tokio 运行时上下文内启动本机安全 IPC 服务端（桌面宿主端点）。
pub async fn start_ipc_server(ctx: Arc<AppContext>) -> Result<IpcServerHandle> {
    let endpoint_file = ctx.paths.ipc_endpoint_file();
    let socket_path = ctx.paths.ipc_socket_path();
    start_ipc_server_at(ctx, endpoint_file, socket_path).await
}

/// 启动独立守护进程（`seevon daemon serve`）专用的安全 IPC 端点，与桌面端 `seevon.sock` 物理分离共存。
pub async fn start_daemon_ipc_server(ctx: Arc<AppContext>) -> Result<IpcServerHandle> {
    let endpoint_file = ctx.paths.daemon_meta_file();
    let socket_path = ctx.paths.daemon_socket_path();
    start_ipc_server_at(ctx, endpoint_file, socket_path).await
}

async fn start_ipc_server_at(
    ctx: Arc<AppContext>,
    endpoint_file: PathBuf,
    sock_path_cfg: PathBuf,
) -> Result<IpcServerHandle> {
    let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let sock_path = sock_path_cfg;
        if let Some(parent) = sock_path.parent() {
            std::fs::create_dir_all(parent)?;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
        if sock_path.exists() {
            let _ = std::fs::remove_file(&sock_path);
        }
        let listener = tokio::net::UnixListener::bind(&sock_path)?;
        std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600))?;

        let meta = IpcEndpointMeta {
            pid: std::process::id(),
            transport: "unix".into(),
            address: sock_path.to_string_lossy().into_owned(),
            token: token.clone(),
            started_at: chrono::Utc::now().timestamp_millis(),
            exe_stamp: current_exe_stamp(),
        };
        write_private_file(&endpoint_file, &serde_json::to_vec_pretty(&meta)?)?;

        let server_ctx = ctx.clone();
        let sock_cleanup = sock_path.clone();
        let meta_cleanup = endpoint_file.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    accepted = listener.accept() => {
                        match accepted {
                            Ok((stream, _)) => {
                                let (c, t) = (server_ctx.clone(), token.clone());
                                tokio::spawn(async move {
                                    let (r, w) = stream.into_split();
                                    let _ = handle_connection(r, w, c, t).await;
                                });
                            }
                            Err(_) => break,
                        }
                    }
                }
            }
            let _ = std::fs::remove_file(&sock_cleanup);
            let _ = std::fs::remove_file(&meta_cleanup);
        });

        Ok(IpcServerHandle {
            endpoint_file,
            socket_path: Some(sock_path),
            shutdown: shutdown_tx,
        })
    }

    #[cfg(not(unix))]
    {
        let _ = sock_path_cfg;
        let std_listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        std_listener.set_nonblocking(true)?;
        let addr = std_listener.local_addr()?;
        let listener = tokio::net::TcpListener::from_std(std_listener)?;

        let meta = IpcEndpointMeta {
            pid: std::process::id(),
            transport: "tcp".into(),
            address: addr.to_string(),
            token: token.clone(),
            started_at: chrono::Utc::now().timestamp_millis(),
            exe_stamp: current_exe_stamp(),
        };
        write_private_file(&endpoint_file, &serde_json::to_vec_pretty(&meta)?)?;

        let server_ctx = ctx.clone();
        let meta_cleanup = endpoint_file.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    accepted = listener.accept() => {
                        match accepted {
                            Ok((stream, _)) => {
                                let (c, t) = (server_ctx.clone(), token.clone());
                                tokio::spawn(async move {
                                    let (r, w) = stream.into_split();
                                    let _ = handle_connection(r, w, c, t).await;
                                });
                            }
                            Err(_) => break,
                        }
                    }
                }
            }
            let _ = std::fs::remove_file(&meta_cleanup);
        });

        Ok(IpcServerHandle {
            endpoint_file,
            socket_path: None,
            shutdown: shutdown_tx,
        })
    }
}

async fn read_bounded_ipc_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    out: &mut Vec<u8>,
    max_bytes: usize,
) -> std::io::Result<Option<bool>> {
    out.clear();
    let mut over = false;
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            if out.is_empty() && !over {
                return Ok(None);
            }
            return Ok(Some(over));
        }
        if let Some(nl) = available.iter().position(|&b| b == b'\n') {
            let slice = &available[..=nl];
            if !over && out.len() + slice.len() <= max_bytes {
                out.extend_from_slice(slice);
            } else {
                over = true;
                out.clear();
            }
            reader.consume(nl + 1);
            return Ok(Some(over));
        }
        let len = available.len();
        if !over && out.len() + len <= max_bytes {
            out.extend_from_slice(available);
        } else {
            over = true;
            out.clear();
        }
        reader.consume(len);
    }
}

async fn handle_connection<R, W>(
    reader: R,
    mut writer: W,
    ctx: Arc<AppContext>,
    expected_token: String,
) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    handle_connection_with_limit(reader, &mut writer, ctx, expected_token, MAX_IPC_LINE_BYTES).await
}

async fn handle_connection_with_limit<R, W>(
    reader: R,
    writer: &mut W,
    ctx: Arc<AppContext>,
    expected_token: String,
    max_line_bytes: usize,
) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut lines = BufReader::new(reader);
    let mut line_buf = Vec::new();
    loop {
        let Some(over) = read_bounded_ipc_line(&mut lines, &mut line_buf, max_line_bytes).await?
        else {
            return Ok(());
        };
        if over {
            let resp = WireResponse {
                ok: false,
                result: None,
                error: Some(RpcErrorPayload {
                    code: "PAYLOAD_TOO_LARGE".into(),
                    message: "IPC 请求体超过最大限制".into(),
                }),
            };
            send_wire(writer, &resp).await?;
            continue;
        }
        let req: WireRequest = match serde_json::from_slice(&line_buf) {
            Ok(req) => req,
            Err(e) => {
                let resp = WireResponse {
                    ok: false,
                    result: None,
                    error: Some(RpcErrorPayload {
                        code: "JSON_ERROR".into(),
                        message: e.to_string(),
                    }),
                };
                send_wire(writer, &resp).await?;
                continue;
            }
        };
        if !constant_time_eq(req.token.as_bytes(), expected_token.as_bytes()) {
            let resp = WireResponse {
                ok: false,
                result: None,
                error: Some(RpcErrorPayload {
                    code: "UNAUTHORIZED".into(),
                    message: "本机 IPC 令牌校验失败".into(),
                }),
            };
            send_wire(writer, &resp).await?;
            return Ok(());
        }

        if req.method == "task_events_subscribe" {
            if let Err(err) = ctx.require_intelligence_enabled() {
                let resp = WireResponse {
                    ok: false,
                    result: None,
                    error: Some(RpcErrorPayload::from_error(&err)),
                };
                send_wire(writer, &resp).await?;
                continue;
            }
            if let Err(err) = crate::policy::enforce_and_audit(
                &ctx,
                &req.caller,
                "task_events_subscribe",
                "tasks",
                crate::policy::RiskLevel::ReadOnly,
                "",
            ) {
                let resp = WireResponse {
                    ok: false,
                    result: None,
                    error: Some(RpcErrorPayload::from_error(&err)),
                };
                send_wire(writer, &resp).await?;
                continue;
            }
            let task_id = req
                .params
                .get("taskId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let mut cursor = req
                .params
                .get("afterSeq")
                .and_then(Value::as_u64)
                .unwrap_or(0);

            // 先注册内存广播订阅再读取 SQLite 历史游标，彻底杜绝历史与实时切换窗口丢帧（PRD §14.3）
            let mut rx = ctx.subscribe_task_events();
            let ack = WireResponse {
                ok: true,
                result: Some(json!({ "subscribed": true })),
                error: None,
            };
            send_wire(writer, &ack).await?;

            loop {
                let tid = task_id.clone();
                let batch = ctx
                    .run_ws(move |ws| ws.list_task_events(tid.as_deref(), cursor, 500))
                    .await?;
                if batch.is_empty() {
                    break;
                }
                for env in batch {
                    cursor = env.seq;
                    send_ndjson_item(writer, &env).await?;
                }
            }

            loop {
                tokio::select! {
                    recv_res = rx.recv() => {
                        match recv_res {
                            Ok(env) => {
                                if env.seq > cursor
                                    && task_id.as_deref().is_none_or(|tid| tid == env.task_id)
                                {
                                    cursor = env.seq;
                                    if send_ndjson_item(writer, &env).await.is_err() {
                                        return Ok(());
                                    }
                                }
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                                loop {
                                    let tid = task_id.clone();
                                    let Ok(batch) = ctx
                                        .run_ws(move |ws| ws.list_task_events(tid.as_deref(), cursor, 500))
                                        .await
                                    else {
                                        return Ok(());
                                    };
                                    if batch.is_empty() {
                                        break;
                                    }
                                    for env in batch {
                                        cursor = env.seq;
                                        if send_ndjson_item(writer, &env).await.is_err() {
                                            return Ok(());
                                        }
                                    }
                                }
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                                return Ok(());
                            }
                        }
                    }
                    client_line = read_bounded_ipc_line(&mut lines, &mut line_buf, max_line_bytes) => {
                        match client_line {
                            Ok(None) | Err(_) => return Ok(()),
                            Ok(Some(_)) => {}
                        }
                    }
                }
            }
        }

        let resp = match rpc::dispatch(&ctx, &req.caller, &req.method, req.params).await {
            Ok(val) => WireResponse {
                ok: true,
                result: Some(val),
                error: None,
            },
            Err(err) => WireResponse {
                ok: false,
                result: None,
                error: Some(RpcErrorPayload::from_error(&err)),
            },
        };
        send_wire(writer, &resp).await?;
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

async fn send_wire<W: AsyncWrite + Unpin>(writer: &mut W, resp: &WireResponse) -> Result<()> {
    let mut bytes = serde_json::to_vec(resp)?;
    bytes.push(b'\n');
    writer.write_all(&bytes).await?;
    writer.flush().await?;
    Ok(())
}

async fn send_ndjson_item<W: AsyncWrite + Unpin, T: Serialize>(
    writer: &mut W,
    item: &T,
) -> Result<()> {
    let mut bytes = serde_json::to_vec(item)?;
    bytes.push(b'\n');
    writer.write_all(&bytes).await?;
    writer.flush().await?;
    Ok(())
}

#[derive(Debug)]
pub enum IpcCallOutcome {
    /// 端点文件不存在或建立连接失败（请求尚未发出，可安全降级直连）。
    Unavailable,
    /// 请求已成功发送至桌面端，但在收到合法响应前连接中断（非幂等写操作不得自动重放）。
    DisconnectedAfterSend,
    /// 已收到桌面端业务回执。
    Completed(Result<Value>),
}

/// 尝试向桌面端本地 IPC 发送一次请求，明确区分“未建立连接”与“请求已发出但丢失回执”。
pub async fn try_call_ipc_detailed(
    paths: &AppPaths,
    caller: &CallerInfo,
    method: &str,
    params: &Value,
) -> IpcCallOutcome {
    try_call_endpoint_detailed(&paths.ipc_endpoint_file(), caller, method, params).await
}

/// 尝试向独立守护进程（`seevon daemon serve`）发送一次本地 IPC 请求。
pub async fn try_call_daemon_ipc_detailed(
    paths: &AppPaths,
    caller: &CallerInfo,
    method: &str,
    params: &Value,
) -> IpcCallOutcome {
    try_call_endpoint_detailed(&paths.daemon_meta_file(), caller, method, params).await
}

pub async fn try_call_endpoint_detailed(
    endpoint_file: &Path,
    caller: &CallerInfo,
    method: &str,
    params: &Value,
) -> IpcCallOutcome {
    let Ok(meta_bytes) = std::fs::read(endpoint_file) else {
        return IpcCallOutcome::Unavailable;
    };
    let Ok(meta) = serde_json::from_slice::<IpcEndpointMeta>(&meta_bytes) else {
        return IpcCallOutcome::Unavailable;
    };
    let wire_req = WireRequest {
        token: meta.token,
        caller: caller.clone(),
        method: method.to_string(),
        params: params.clone(),
    };
    let Ok(mut payload) = serde_json::to_vec(&wire_req) else {
        return IpcCallOutcome::Unavailable;
    };
    payload.push(b'\n');

    let read_timeout = if method == "ping" {
        IPC_HANDSHAKE_TIMEOUT
    } else {
        IPC_REQUEST_TIMEOUT
    };

    #[cfg(unix)]
    if meta.transport == "unix" {
        let Ok(Ok(stream)) = tokio::time::timeout(
            IPC_CONNECT_TIMEOUT,
            tokio::net::UnixStream::connect(&meta.address),
        )
        .await
        else {
            return IpcCallOutcome::Unavailable;
        };
        let (r, w) = stream.into_split();
        return exchange_once(r, w, &payload, read_timeout).await;
    }

    let Ok(Ok(stream)) = tokio::time::timeout(
        IPC_CONNECT_TIMEOUT,
        tokio::net::TcpStream::connect(&meta.address),
    )
    .await
    else {
        return IpcCallOutcome::Unavailable;
    };
    let (r, w) = stream.into_split();
    exchange_once(r, w, &payload, read_timeout).await
}

/// 兼容探测辅助：仅在收到回执时返回 `Some`。
pub async fn try_call_ipc(
    paths: &AppPaths,
    caller: &CallerInfo,
    method: &str,
    params: &Value,
) -> Option<Result<Value>> {
    match try_call_ipc_detailed(paths, caller, method, params).await {
        IpcCallOutcome::Completed(res) => Some(res),
        IpcCallOutcome::Unavailable | IpcCallOutcome::DisconnectedAfterSend => None,
    }
}

async fn exchange_once<R, W>(
    reader: R,
    writer: W,
    payload: &[u8],
    read_timeout: Duration,
) -> IpcCallOutcome
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    exchange_once_with_timeouts(reader, writer, payload, IPC_HANDSHAKE_TIMEOUT, read_timeout).await
}

async fn exchange_once_with_timeouts<R, W>(
    reader: R,
    mut writer: W,
    payload: &[u8],
    write_timeout: Duration,
    read_timeout: Duration,
) -> IpcCallOutcome
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let write_res = tokio::time::timeout(write_timeout, async {
        writer.write_all(payload).await?;
        writer.flush().await
    })
    .await;
    if !matches!(write_res, Ok(Ok(()))) {
        return IpcCallOutcome::Unavailable;
    }

    let mut lines = BufReader::new(reader);
    let mut line_buf = Vec::new();
    let read_res = tokio::time::timeout(
        read_timeout,
        read_bounded_ipc_line(&mut lines, &mut line_buf, MAX_IPC_LINE_BYTES),
    )
    .await;
    let Ok(Ok(Some(false))) = read_res else {
        return IpcCallOutcome::DisconnectedAfterSend;
    };
    let Ok(resp) = serde_json::from_slice::<WireResponse>(&line_buf) else {
        return IpcCallOutcome::DisconnectedAfterSend;
    };
    if resp.ok {
        IpcCallOutcome::Completed(Ok(resp.result.unwrap_or(Value::Null)))
    } else {
        let err = resp
            .error
            .map(RpcErrorPayload::into_error)
            .unwrap_or_else(|| Error::Other("IPC 调用失败".into()));
        IpcCallOutcome::Completed(Err(err))
    }
}

/// 探测当前桌面端本地 IPC 是否在线，若在线返回其宿主 PID。
pub async fn probe_desktop_ipc(paths: &AppPaths) -> Option<u32> {
    let val = try_call_ipc(paths, &CallerInfo::cli(true), "ping", &json!({}))
        .await?
        .ok()?;
    val.get("pid").and_then(Value::as_u64).map(|p| p as u32)
}

/// 真实发起一次 `ping` 探测本机 IPC 是否在线响应，供桌面宿主设置页准确判断 `ipc_online`，避免崩溃残留 endpoint 文件误报。
pub async fn probe_ipc_alive(paths: &AppPaths) -> bool {
    probe_desktop_ipc(paths).await.is_some()
}

/// 探测独立守护进程（`seevon daemon serve`）是否在线，若在线返回其宿主 PID 与元数据。
pub async fn probe_daemon_ipc(paths: &AppPaths) -> Option<IpcEndpointMeta> {
    let meta_bytes = std::fs::read(paths.daemon_meta_file()).ok()?;
    let meta: IpcEndpointMeta = serde_json::from_slice(&meta_bytes).ok()?;
    match try_call_daemon_ipc_detailed(paths, &CallerInfo::cli(true), "ping", &json!({})).await {
        IpcCallOutcome::Completed(Ok(val)) => {
            let live_pid = val.get("pid").and_then(Value::as_u64).map(|p| p as u32)?;
            Some(IpcEndpointMeta {
                pid: live_pid,
                ..meta
            })
        }
        _ => None,
    }
}

/// 订阅指定 IPC 端点（守护进程或桌面宿主）的 `task_events_subscribe` NDJSON 实时事件流（支持 `after_seq` 游标续传）。
pub async fn subscribe_endpoint_events<F>(
    endpoint_file: &Path,
    caller: &CallerInfo,
    task_id: Option<&str>,
    after_seq: u64,
    mut stop_rx: tokio::sync::watch::Receiver<bool>,
    mut on_event: F,
) -> Result<u64>
where
    F: FnMut(seevon_domain::TaskEventEnvelope) -> bool,
{
    let meta_bytes =
        std::fs::read(endpoint_file).map_err(|_| Error::Other("本地流式 IPC 端点未在线".into()))?;
    let meta: IpcEndpointMeta = serde_json::from_slice(&meta_bytes)?;
    let wire_req = WireRequest {
        token: meta.token,
        caller: caller.clone(),
        method: "task_events_subscribe".into(),
        params: json!({
            "taskId": task_id,
            "afterSeq": after_seq,
        }),
    };
    let mut payload = serde_json::to_vec(&wire_req)?;
    payload.push(b'\n');

    #[cfg(unix)]
    if meta.transport == "unix" {
        let stream = tokio::time::timeout(
            IPC_CONNECT_TIMEOUT,
            tokio::net::UnixStream::connect(&meta.address),
        )
        .await
        .map_err(|_| Error::Other("连接本地 IPC 超时".into()))??;
        let (r, w) = stream.into_split();
        return consume_event_stream(r, w, &payload, after_seq, &mut stop_rx, &mut on_event).await;
    }

    let stream = tokio::time::timeout(
        IPC_CONNECT_TIMEOUT,
        tokio::net::TcpStream::connect(&meta.address),
    )
    .await
    .map_err(|_| Error::Other("连接本地 IPC 超时".into()))??;
    let (r, w) = stream.into_split();
    consume_event_stream(r, w, &payload, after_seq, &mut stop_rx, &mut on_event).await
}

async fn consume_event_stream<R, W, F>(
    reader: R,
    mut writer: W,
    payload: &[u8],
    mut last_seq: u64,
    stop_rx: &mut tokio::sync::watch::Receiver<bool>,
    on_event: &mut F,
) -> Result<u64>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
    F: FnMut(seevon_domain::TaskEventEnvelope) -> bool,
{
    writer.write_all(payload).await?;
    writer.flush().await?;

    let mut lines = BufReader::new(reader);
    let mut line_buf = Vec::new();
    let ack_line = tokio::time::timeout(
        IPC_HANDSHAKE_TIMEOUT,
        read_bounded_ipc_line(&mut lines, &mut line_buf, MAX_IPC_LINE_BYTES),
    )
    .await
    .map_err(|_| Error::Other("流式订阅握手超时".into()))??;
    let Some(false) = ack_line else {
        return Err(Error::Other("流式订阅握手响应异常".into()));
    };
    let ack: WireResponse = serde_json::from_slice(&line_buf)?;
    if !ack.ok {
        return Err(ack
            .error
            .map(RpcErrorPayload::into_error)
            .unwrap_or_else(|| Error::Other("流式订阅被拒绝".into())));
    }

    loop {
        if *stop_rx.borrow() {
            return Ok(last_seq);
        }
        tokio::select! {
            _ = stop_rx.changed() => {
                if *stop_rx.borrow() {
                    return Ok(last_seq);
                }
            }
            next = read_bounded_ipc_line(&mut lines, &mut line_buf, MAX_IPC_LINE_BYTES) => {
                match next? {
                    None => return Ok(last_seq),
                    Some(true) => continue,
                    Some(false) => {
                        if let Ok(env) = serde_json::from_slice::<seevon_domain::TaskEventEnvelope>(&line_buf) {
                            last_seq = last_seq.max(env.seq);
                            if !on_event(env) {
                                return Ok(last_seq);
                            }
                        }
                    }
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileStamp {
    exists: bool,
    len: u64,
    modified: Option<SystemTime>,
    content_hash: Option<u64>,
}

impl FileStamp {
    fn of(path: &Path) -> Self {
        match std::fs::metadata(path) {
            Ok(meta) => {
                let len = meta.len();
                let modified = meta.modified().ok();
                let content_hash = (len <= 256 * 1024)
                    .then(|| std::fs::read(path).ok())
                    .flatten()
                    .map(|bytes| {
                        let mut hasher = std::collections::hash_map::DefaultHasher::new();
                        bytes.hash(&mut hasher);
                        hasher.finish()
                    });
                Self {
                    exists: true,
                    len,
                    modified,
                    content_hash,
                }
            }
            Err(_) => Self {
                exists: false,
                len: 0,
                modified: None,
                content_hash: None,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DiskFingerprint(BTreeMap<PathBuf, FileStamp>);

impl DiskFingerprint {
    fn capture(paths: &AppPaths) -> Self {
        let mut map = BTreeMap::new();
        let mut watch = vec![
            paths.config_file(),
            paths.dev_credentials_file(),
            paths.config_dir.join("credentials.json"),
            paths.config_dir.join("web-sessions.json"),
        ];
        if let Ok(sess) = Store::default_for(&paths.config_dir).session_file() {
            watch.push(sess);
        }
        if let Some(custom) = std::env::var_os("SEEVON_CREDENTIALS_FILE").filter(|v| !v.is_empty())
        {
            let p = PathBuf::from(custom);
            watch.push(p.with_extension("sessions.json"));
            watch.push(p);
        }

        let mut session_dirs = vec![paths.config_dir.clone()];
        if paths
            .config_dir
            .parent()
            .and_then(Path::file_name)
            .and_then(|n| n.to_str())
            == Some("profiles")
            && let Some(root_cfg) = paths.config_dir.parent().and_then(Path::parent)
        {
            session_dirs.push(root_cfg.to_path_buf());
        }
        for dir in session_dirs {
            if let Ok(entries) = std::fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with("web-sessions") && n.ends_with(".json"))
                    {
                        watch.push(p);
                    }
                }
            }
        }

        for p in watch {
            map.entry(p.clone()).or_insert_with(|| FileStamp::of(&p));
        }
        Self(map)
    }
}

struct StandaloneSnapshot {
    ctx: Arc<AppContext>,
    fingerprint: DiskFingerprint,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionMode {
    /// 默认智能混合模式：优先复用在线桌面端本地 IPC，不可达时自动降级直连本地核心。
    Auto,
    /// 强制进程内独立直连模式（忽略在线桌面端）。
    Standalone,
    /// 强制要求通过桌面端 IPC 执行（桌面未运行时报错）。
    IpcOnly,
}

/// CLI 与 MCP 共用的统一后端门面。
pub struct HybridBackend {
    pub paths: AppPaths,
    mode: ExecutionMode,
    standalone_ctx: Mutex<Option<StandaloneSnapshot>>,
}

impl HybridBackend {
    pub fn new(paths: AppPaths, mode: ExecutionMode) -> Self {
        Self {
            paths,
            mode,
            standalone_ctx: Mutex::new(None),
        }
    }

    pub fn from_profile(profile: Option<&str>, mode: ExecutionMode) -> Result<Self> {
        Ok(Self::new(AppPaths::resolve(profile)?, mode))
    }

    async fn ensure_standalone(&self) -> Result<Arc<AppContext>> {
        let mut slot = self.standalone_ctx.lock().await;
        let current_fp = DiskFingerprint::capture(&self.paths);
        if let Some(existing) = slot.as_ref()
            && existing.fingerprint == current_fp
        {
            return Ok(existing.ctx.clone());
        }
        let store = Store::default_for(&self.paths.config_dir);
        let ctx = AppContext::open(self.paths.clone(), store, Arc::new(NoopEventSink), true)?;
        let fresh_fp = DiskFingerprint::capture(&self.paths);
        *slot = Some(StandaloneSnapshot {
            ctx: ctx.clone(),
            fingerprint: fresh_fp,
        });
        Ok(ctx)
    }

    /// 执行一次方法调用并返回 `(结果 JSON, 实际走的通道 "desktop-ipc" | "standalone")`。
    pub async fn call_with_route(
        &self,
        caller: &CallerInfo,
        method: &str,
        params: Value,
    ) -> Result<(Value, &'static str)> {
        Box::pin(self.call_with_route_inner(caller, method, params)).await
    }

    async fn call_with_route_inner(
        &self,
        caller: &CallerInfo,
        method: &str,
        params: Value,
    ) -> Result<(Value, &'static str)> {
        match self.mode {
            ExecutionMode::IpcOnly => {
                match try_call_ipc_detailed(&self.paths, caller, method, &params).await {
                    IpcCallOutcome::Completed(res) => res.map(|v| (v, "desktop-ipc")),
                    IpcCallOutcome::DisconnectedAfterSend => Err(Error::Other(
                        "桌面端 IPC 在请求已发出后断开连接，操作结果待核对，未自动重试".into(),
                    )),
                    IpcCallOutcome::Unavailable => Err(Error::Other(
                        "Seevon 桌面端当前未运行，无法使用 --ipc-only 模式".into(),
                    )),
                }
            }
            ExecutionMode::Standalone => {
                let ctx = self.ensure_standalone().await?;
                let val = rpc::dispatch(&ctx, caller, method, params).await?;
                Ok((val, "standalone"))
            }
            ExecutionMode::Auto => {
                // 若当前进程设置了显式服务环境变量覆盖（如 CI 注入 Token），优先走本进程直连确保环境变量生效
                if has_explicit_service_env_override() {
                    let ctx = self.ensure_standalone().await?;
                    let val = rpc::dispatch(&ctx, caller, method, params).await?;
                    return Ok((val, "standalone"));
                }
                match try_call_ipc_detailed(&self.paths, caller, method, &params).await {
                    IpcCallOutcome::Completed(res) => return res.map(|v| (v, "desktop-ipc")),
                    IpcCallOutcome::DisconnectedAfterSend
                        if !rpc::is_read_only_request(method, &params) =>
                    {
                        return Err(Error::Other(
                            "桌面端在处理请求期间退出或中断响应，写操作可能已生效；为避免重复提交未自动重放，请先核对当前状态".into(),
                        ));
                    }
                    IpcCallOutcome::DisconnectedAfterSend | IpcCallOutcome::Unavailable => {}
                }
                let ctx = self.ensure_standalone().await?;
                let val = rpc::dispatch(&ctx, caller, method, params).await?;
                Ok((val, "standalone"))
            }
        }
    }

    pub async fn call(&self, caller: &CallerInfo, method: &str, params: Value) -> Result<Value> {
        self.call_with_route(caller, method, params)
            .await
            .map(|(v, _)| v)
    }

    /// 供网关侧（如 `crates/mcp`）在拦截越权写工具时通过当前后端落盘一条 `allowed = false` 的拒绝审计记录。
    pub async fn record_denied_audit(
        &self,
        caller: &CallerInfo,
        action: &str,
        resource: &str,
        risk_level: &str,
        detail: &str,
        error: &str,
    ) {
        if caller.channel == Channel::Desktop {
            return;
        }
        let params = json!({
            "action": action,
            "resource": resource,
            "riskLevel": risk_level,
            "detail": detail,
            "error": error,
        });
        if self
            .call(caller, "audit_record_denied", params)
            .await
            .is_err()
            && self.mode != ExecutionMode::IpcOnly
            && let Ok(ctx) = self.ensure_standalone().await
        {
            record_denied_audit(&ctx, caller, action, resource, risk_level, detail, error);
        }
    }
}

fn has_explicit_service_env_override() -> bool {
    [
        "SEEVON_JIRA_TOKEN",
        "SEEVON_CONFLUENCE_TOKEN",
        "SEEVON_WIKI_TOKEN",
        "SEEVON_GITLAB_TOKEN",
        "SEEVON_JIRA_URL",
        "SEEVON_CONFLUENCE_URL",
        "SEEVON_WIKI_URL",
        "SEEVON_GITLAB_URL",
    ]
    .iter()
    .any(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::EventSink;
    use seevon_core::Service;
    use seevon_core::secrets::Secret;
    use std::sync::Mutex as StdMutex;

    struct RecordingSink(StdMutex<Vec<String>>);
    impl EventSink for RecordingSink {
        fn emit(&self, event: &str, _payload: Value) {
            self.0.lock().unwrap().push(event.to_string());
        }
    }

    #[tokio::test]
    async fn hybrid_backend_uses_live_ipc_and_falls_back_seamlessly_on_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::from_home(dir.path());
        let events = Arc::new(RecordingSink(StdMutex::new(Vec::new())));
        let host_ctx = AppContext::open(
            paths.clone(),
            Store::File(paths.dev_credentials_file()),
            events.clone(),
            false,
        )
        .unwrap();

        let server = start_ipc_server(host_ctx.clone()).await.unwrap();
        let backend = HybridBackend::new(paths.clone(), ExecutionMode::Auto);
        let caller = CallerInfo::cli(false);

        // 1. 桌面端在线时：走 desktop-ipc，且宿主收到 UI 刷新事件
        let (todo, route) = backend
            .call_with_route(
                &caller,
                "ws_save_todo",
                json!({ "input": { "title": "通过 IPC 创建的待办", "priority": 2 } }),
            )
            .await
            .unwrap();
        assert_eq!(route, "desktop-ipc");
        assert_eq!(todo["title"], "通过 IPC 创建的待办");
        assert!(
            events
                .0
                .lock()
                .unwrap()
                .iter()
                .any(|e| e == "workspace-synced")
        );

        // 2. 模拟桌面端退出：不重启客户端，下一次调用无缝回退到 standalone 直连 SQLite WAL
        drop(server);
        tokio::time::sleep(Duration::from_millis(50)).await;

        let (todos, fallback_route) = backend
            .call_with_route(&caller, "ws_todos", json!({}))
            .await
            .unwrap();
        assert_eq!(fallback_route, "standalone");
        assert_eq!(todos.as_array().unwrap().len(), 1);
        assert_eq!(todos[0]["title"], "通过 IPC 创建的待办");
    }

    #[tokio::test]
    async fn does_not_replay_write_when_ipc_drops_after_request_sent() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::from_home(dir.path());

        // 用 TCP 本地监听模拟桌面端在收到写请求后、回写响应前意外退出
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        std::fs::create_dir_all(&paths.cache_dir).unwrap();
        let meta = IpcEndpointMeta {
            pid: std::process::id(),
            transport: "tcp".into(),
            address: addr.to_string(),
            token: "test-token".into(),
            started_at: 1,
            exe_stamp: String::new(),
        };
        std::fs::write(
            paths.ipc_endpoint_file(),
            serde_json::to_vec(&meta).unwrap(),
        )
        .unwrap();

        let accept_once = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(stream);
            let mut req_line = String::new();
            reader.read_line(&mut req_line).await.unwrap();
            // 不返回响应直接关闭连接，模拟宿主完成写入后崩溃
        });

        let backend = HybridBackend::new(paths.clone(), ExecutionMode::Auto);
        let caller = CallerInfo::cli(false);
        let res = backend
            .call_with_route(
                &caller,
                "ws_save_todo",
                json!({ "input": { "title": "绝不能被重放的写操作" } }),
            )
            .await;
        accept_once.await.unwrap();
        assert!(
            res.is_err(),
            "已发送但丢失回执的写请求不得在独立模式自动重放"
        );

        // 确认 standalone 本地库中没有因为自动重放产生记录
        let todos = backend.call(&caller, "ws_todos", json!({})).await.unwrap();
        assert_eq!(todos.as_array().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn bounded_ipc_line_rejects_oversized_request_and_keeps_connection_usable() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::from_home(dir.path());
        let ctx = AppContext::open(
            paths.clone(),
            Store::File(paths.dev_credentials_file()),
            Arc::new(NoopEventSink),
            false,
        )
        .unwrap();

        let (client, server) = tokio::io::duplex(8192);
        let (srv_r, mut srv_w) = tokio::io::split(server);
        let srv_task = tokio::spawn(async move {
            handle_connection_with_limit(srv_r, &mut srv_w, ctx, "tok".into(), 256)
                .await
                .unwrap();
        });

        let (cli_r, mut cli_w) = tokio::io::split(client);
        let mut cli_lines = BufReader::new(cli_r);

        // 1. 超过 256 字节限额的请求被流式拦截并返回 PAYLOAD_TOO_LARGE
        let big = format!(
            "{{\"token\":\"tok\",\"caller\":{{\"channel\":\"cli\",\"actor\":\"t\"}},\"method\":\"ping\",\"params\":{{\"pad\":\"{}\"}}}}\n",
            "x".repeat(400)
        );
        cli_w.write_all(big.as_bytes()).await.unwrap();
        cli_w.flush().await.unwrap();
        let mut resp_line = String::new();
        cli_lines.read_line(&mut resp_line).await.unwrap();
        let resp: WireResponse = serde_json::from_str(&resp_line).unwrap();
        assert!(!resp.ok);
        assert_eq!(resp.error.unwrap().code, "PAYLOAD_TOO_LARGE");

        // 2. 同一连接后续正常请求继续成功处理
        let ok_req = "{\"token\":\"tok\",\"caller\":{\"channel\":\"cli\",\"actor\":\"t\"},\"method\":\"ping\",\"params\":{}}\n";
        cli_w.write_all(ok_req.as_bytes()).await.unwrap();
        cli_w.flush().await.unwrap();
        resp_line.clear();
        cli_lines.read_line(&mut resp_line).await.unwrap();
        let ok_resp: WireResponse = serde_json::from_str(&resp_line).unwrap();
        assert!(ok_resp.ok);

        drop(cli_w);
        drop(cli_lines);
        srv_task.await.unwrap();
    }

    #[tokio::test]
    async fn standalone_snapshot_reloads_on_external_config_or_credentials_change() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::from_home(dir.path());
        let backend = HybridBackend::new(paths.clone(), ExecutionMode::Standalone);
        let caller = CallerInfo::cli(false);

        let initial = backend
            .call(&caller, "get_settings", json!({}))
            .await
            .unwrap();
        assert_eq!(initial["proxy"], "");

        // 模拟外部进程直接修改磁盘 config.json 与凭据文件，不重启长驻 backend（如 seevon mcp serve）
        let mut cfg = seevon_core::AppConfig::load(&paths.config_file()).unwrap();
        cfg.proxy = Some("http://127.0.0.1:8899".into());
        cfg.jira.base_url = "https://jira.hot-reload.example.com".into();
        cfg.mcp.read_only = true;
        cfg.save(&paths.config_file()).unwrap();

        let store = Store::default_for(&paths.config_dir);
        let mut secrets = std::collections::HashMap::new();
        secrets.insert(
            seevon_core::secrets::key(Service::Jira, Secret::Token),
            "hot-reloaded-pat".into(),
        );
        store.save(&secrets).unwrap();

        let refreshed = backend
            .call(&caller, "get_settings", json!({}))
            .await
            .unwrap();
        assert_eq!(refreshed["proxy"], "http://127.0.0.1:8899");
        let jira_svc = refreshed["services"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["service"] == "jira")
            .unwrap();
        assert_eq!(jira_svc["baseUrl"], "https://jira.hot-reload.example.com");
        assert_eq!(jira_svc["hasToken"], true);

        // MCP 策略热刷生效：原先只读=false，外部改为 read_only=true 后立即拦截 MCP 本地写
        let mcp_caller = CallerInfo::mcp("cursor", None);
        let denied = backend
            .call(
                &mcp_caller,
                "ws_save_todo",
                json!({ "input": { "title": "应被新策略拦截" } }),
            )
            .await;
        assert!(matches!(denied, Err(Error::PolicyDenied(_))));
    }

    #[tokio::test]
    async fn exchange_once_times_out_on_hung_half_open_socket_and_probe_ipc_alive_is_accurate() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::from_home(dir.path());

        // 1. 残留崩溃后的陈旧 ipc-endpoint.json 时，probe_ipc_alive 必须返回 false
        std::fs::create_dir_all(&paths.cache_dir).unwrap();
        let stale_meta = IpcEndpointMeta {
            pid: 999_999,
            transport: "tcp".into(),
            address: "127.0.0.1:1".into(),
            token: "dead-token".into(),
            started_at: 1,
            exe_stamp: String::new(),
        };
        std::fs::write(
            paths.ipc_endpoint_file(),
            serde_json::to_vec(&stale_meta).unwrap(),
        )
        .unwrap();
        assert!(!probe_ipc_alive(&paths).await);

        // 2. 正常启动 IPC Server 后，probe_ipc_alive 返回 true；同时验证网关拒绝审计落盘
        let host_ctx = AppContext::open(
            paths.clone(),
            Store::File(paths.dev_credentials_file()),
            Arc::new(NoopEventSink),
            false,
        )
        .unwrap();
        let server = start_ipc_server(host_ctx.clone()).await.unwrap();
        assert!(probe_ipc_alive(&paths).await);

        let backend = HybridBackend::new(paths.clone(), ExecutionMode::Auto);
        let mcp_caller = CallerInfo::mcp("claude-code", None);
        backend
            .record_denied_audit(
                &mcp_caller,
                "jira_mutate_issue",
                "ABC-9",
                "L2_JIRA_WRITE",
                "网关侧拦截未授权写工具",
                "MCP 未开启 jira 写权限",
            )
            .await;
        let logs = host_ctx.workspace.list_audit_logs(10).unwrap();
        assert_eq!(logs.len(), 1);
        assert!(!logs[0].allowed);
        assert_eq!(logs[0].action, "jira_mutate_issue");
        drop(server);

        // 3. 验证半开挂起连接在超时时间内返回 DisconnectedAfterSend，绝不永久阻塞
        let (cli, _srv_hung) = tokio::io::duplex(4096);
        let (r, w) = tokio::io::split(cli);
        let outcome = exchange_once_with_timeouts(
            r,
            w,
            b"{\"token\":\"t\"}\n",
            Duration::from_millis(50),
            Duration::from_millis(50),
        )
        .await;
        assert!(matches!(outcome, IpcCallOutcome::DisconnectedAfterSend));
    }
}
