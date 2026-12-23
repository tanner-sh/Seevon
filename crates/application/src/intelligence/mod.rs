//! 智能工作空间编排层聚合入口（仅在启用 `intelligence` feature 时编译）：
//! 包含受控上下文构建、双轨异步编排引擎、本机守护进程及 D-10 幂等交付引擎。

pub mod context_builder;
pub mod daemon;
pub mod deliverable;
pub mod orchestrator;
#[cfg(test)]
mod tests;

pub use context_builder::{BuiltTaskContext, build_context_snapshot, wrap_untrusted_external};
pub use daemon::{
    DaemonStatus, cleanup_stale_daemon_meta, daemon_status, ensure_daemon_started,
    request_daemon_stop, run_daemon_serve, spawn_daemon_event_bridge,
    try_forward_to_external_daemon,
};
pub use deliverable::{
    LandDeliverablesInput, LandDeliverablesOutput, apply_verified_task_patch, land_deliverables,
    render_validation_markdown,
};
pub use orchestrator::{
    IntelligenceRuntime, IntelligenceSettingsView, ProviderModelsInput, SteerOutcome,
    TaskWorkbenchView,
};
