//! Seevon 统一应用服务层（`One Core, Multiple Runtimes`）：
//! 聚合工作空间、连接器、全文索引、周报/日报生成、代码关联、安全策略审计与本机混合 IPC，不依赖 Tauri 或 Web 框架。

pub mod activity;
pub mod attention;
pub mod code_refs;
pub mod context;
pub mod gitlab_ops;
#[cfg(feature = "intelligence")]
pub mod intelligence;
pub mod ipc;
pub mod jira_ops;
pub mod policy;
pub mod rpc;
pub mod search;
pub mod settings_ops;
pub mod webhook;
pub mod weekly;
pub mod wiki_ops;
pub mod worklog;
pub mod workspace_ops;

pub use context::{
    ACTIVITY_CHANGED_EVENT, ATTENTION_EVENT, AppContext, EventSink, JIRA_INDEX_EVENT,
    JIRA_ISSUE_CHANGED_EVENT, NoopEventSink, SESSION_EVENT, SETTINGS_CHANGED_EVENT,
    TASK_STREAM_EVENT, TASKS_EVENT, TRANSFER_PROGRESS_EVENT, WEBHOOKS_CHANGED_EVENT,
    WIKI_INDEX_EVENT, WIKI_PAGE_CHANGED_EVENT, WORKSPACE_SYNCED_EVENT,
};
pub use ipc::{
    ExecutionMode, HybridBackend, IpcServerHandle, probe_desktop_ipc, probe_ipc_alive,
    start_ipc_server,
};
pub use policy::{CallerInfo, Channel, RiskLevel, record_denied_audit};

#[cfg(test)]
async fn read_full_http_request(stream: &mut tokio::net::TcpStream) -> (String, String) {
    use tokio::io::AsyncReadExt;
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut tmp).await.unwrap_or(0);
        if n == 0 {
            return (String::new(), String::new());
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let headers = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let content_len: usize = headers
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim()
                .eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse().ok())
                .flatten()
        })
        .unwrap_or(0);
    while buf.len() < header_end + content_len {
        let n = stream.read(&mut tmp).await.unwrap_or(0);
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let body = String::from_utf8_lossy(&buf[header_end..]).into_owned();
    (headers, body)
}
