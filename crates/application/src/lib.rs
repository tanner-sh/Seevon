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
