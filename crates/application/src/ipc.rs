//! 本机安全 IPC 通道与智能双模路由（Hybrid Backend）：
//! - **Server**：嵌入桌面端进程启动，Unix（macOS/Linux）监听 `0600` Unix Domain Socket，Windows 监听 `127.0.0.1` 随机端口，配合 `0600` 端点元数据文件中的每次启动随机令牌双重鉴权；
//! - **Backend**：供 CLI 与 MCP 客户端使用——桌面端运行时自动走本地 IPC（实时刷新 UI + 免钥匙串重复弹窗 + 复用 SSO 会话）；桌面端未启动或中途退出时，毫秒级无缝回退至进程内直连 `AppContext`。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use seevon_core::secrets::Store;
use seevon_core::{AppPaths, Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::context::{AppContext, NoopEventSink};
use crate::policy::CallerInfo;
use crate::rpc::{self, RpcErrorPayload};

const MAX_IPC_LINE_BYTES: usize = 32 * 1024 * 1024;
const IPC_CONNECT_TIMEOUT: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcEndpointMeta {
    pub pid: u32,
    pub transport: String,
    pub address: String,
    pub token: String,
    pub started_at: i64,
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

/// 在活跃的 Tokio 运行时上下文内启动本机安全 IPC 服务端。
pub async fn start_ipc_server(ctx: Arc<AppContext>) -> Result<IpcServerHandle> {
    let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let endpoint_file = ctx.paths.ipc_endpoint_file();
    let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let sock_path = ctx.paths.ipc_socket_path();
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

async fn handle_connection<R, W>(reader: R, mut writer: W, ctx: Arc<AppContext>, expected_token: String) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut lines = BufReader::new(reader);
    let mut line = String::new();
    loop {
        line.clear();
        let n = lines.read_line(&mut line).await?;
        if n == 0 {
            return Ok(());
        }
        if line.len() > MAX_IPC_LINE_BYTES {
            let resp = WireResponse {
                ok: false,
                result: None,
                error: Some(RpcErrorPayload {
                    code: "PAYLOAD_TOO_LARGE".into(),
                    message: "IPC 请求体超过最大限制".into(),
                }),
            };
            send_wire(&mut writer, &resp).await?;
            return Ok(());
        }
        let req: WireRequest = match serde_json::from_str(&line) {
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
                send_wire(&mut writer, &resp).await?;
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
            send_wire(&mut writer, &resp).await?;
            return Ok(());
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
        send_wire(&mut writer, &resp).await?;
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

/// 尝试向桌面端本地 IPC 发送一次请求。连接不可达时返回 `Ok(None)` 以便调用方无缝回退；业务错误返回 `Ok(Some(Err(..)))`。
pub async fn try_call_ipc(
    paths: &AppPaths,
    caller: &CallerInfo,
    method: &str,
    params: &Value,
) -> Option<Result<Value>> {
    let meta_bytes = std::fs::read(paths.ipc_endpoint_file()).ok()?;
    let meta: IpcEndpointMeta = serde_json::from_slice(&meta_bytes).ok()?;
    let wire_req = WireRequest {
        token: meta.token,
        caller: caller.clone(),
        method: method.to_string(),
        params: params.clone(),
    };
    let mut payload = serde_json::to_vec(&wire_req).ok()?;
    payload.push(b'\n');

    #[cfg(unix)]
    if meta.transport == "unix" {
        let stream = tokio::time::timeout(IPC_CONNECT_TIMEOUT, tokio::net::UnixStream::connect(&meta.address))
            .await
            .ok()?
            .ok()?;
        let (r, w) = stream.into_split();
        return exchange_once(r, w, &payload).await;
    }

    let stream = tokio::time::timeout(IPC_CONNECT_TIMEOUT, tokio::net::TcpStream::connect(&meta.address))
        .await
        .ok()?
        .ok()?;
    let (r, w) = stream.into_split();
    exchange_once(r, w, &payload).await
}

async fn exchange_once<R, W>(reader: R, mut writer: W, payload: &[u8]) -> Option<Result<Value>>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    writer.write_all(payload).await.ok()?;
    writer.flush().await.ok()?;
    let mut line = String::new();
    let n = BufReader::new(reader).read_line(&mut line).await.ok()?;
    if n == 0 {
        return None;
    }
    let resp: WireResponse = serde_json::from_str(&line).ok()?;
    if resp.ok {
        Some(Ok(resp.result.unwrap_or(Value::Null)))
    } else {
        let err = resp
            .error
            .map(RpcErrorPayload::into_error)
            .unwrap_or_else(|| Error::Other("IPC 调用失败".into()));
        Some(Err(err))
    }
}

/// 探测当前桌面端本地 IPC 是否在线，若在线返回其宿主 PID。
pub async fn probe_desktop_ipc(paths: &AppPaths) -> Option<u32> {
    let val = try_call_ipc(paths, &CallerInfo::cli(true), "ping", &json!({}))
        .await?
        .ok()?;
    val.get("pid").and_then(Value::as_u64).map(|p| p as u32)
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
    standalone_ctx: Mutex<Option<Arc<AppContext>>>,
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
        if let Some(ctx) = slot.as_ref() {
            return Ok(ctx.clone());
        }
        let store = Store::default_for(&self.paths.config_dir);
        let ctx = AppContext::open(self.paths.clone(), store, Arc::new(NoopEventSink), true)?;
        *slot = Some(ctx.clone());
        Ok(ctx)
    }

    /// 执行一次方法调用并返回 `(结果 JSON, 实际走的通道 "desktop-ipc" | "standalone")`。
    pub async fn call_with_route(
        &self,
        caller: &CallerInfo,
        method: &str,
        params: Value,
    ) -> Result<(Value, &'static str)> {
        match self.mode {
            ExecutionMode::IpcOnly => match try_call_ipc(&self.paths, caller, method, &params).await {
                Some(res) => res.map(|v| (v, "desktop-ipc")),
                None => Err(Error::Other("Seevon 桌面端当前未运行，无法使用 --ipc-only 模式".into())),
            },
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
                if let Some(res) = try_call_ipc(&self.paths, caller, method, &params).await {
                    return res.map(|v| (v, "desktop-ipc"));
                }
                let ctx = self.ensure_standalone().await?;
                let val = rpc::dispatch(&ctx, caller, method, params).await?;
                Ok((val, "standalone"))
            }
        }
    }

    pub async fn call(&self, caller: &CallerInfo, method: &str, params: Value) -> Result<Value> {
        self.call_with_route(caller, method, params).await.map(|(v, _)| v)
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
        assert!(events.0.lock().unwrap().iter().any(|e| e == "workspace-synced"));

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
}
