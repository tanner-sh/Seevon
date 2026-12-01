//! Seevon MCP（Model Context Protocol）服务端模块：
//! 提供 Resources、Prompts 与按角色/风险动态裁剪的 Tools，内置不可信内容隔离与写权限审计。

pub mod guard;
pub mod prompts;
pub mod resources;
pub mod server;
pub mod tools;

pub use server::{McpServerOptions, serve_stdio, serve_stream};
pub use tools::ALL_TOOLSETS;
