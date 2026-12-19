//! Seevon 公共基础层：服务标识、配置、同源安全 HTTP 客户端、凭据存储、响应缓存与统一错误类型。
//! 各业务模块（workspace / jira / confluence / gitlab）仅依赖本 crate，不依赖 Tauri 或 Axum。

pub mod cache;
pub mod config;
pub mod error;
pub mod http;
pub mod paths;
pub mod secrets;
pub mod service;

pub use config::{
    AppConfig, Endpoint, IntelligenceConfig, McpAccessConfig, McpPolicyOverride, UpdateConfig,
    WebhookSettingsConfig,
};
pub use error::{Error, Result};
pub use paths::AppPaths;
pub use service::{ConnectionInfo, Service};
