//! Seevon 文档与富文本引擎。
//!
//! 统一承载：
//! - Confluence XHTML Storage 字节级无损扫描、占位编辑与 CDATA 安全转义；
//! - 跨格式段落 Diff 与纯文本 / Jira 问题键 / 页面内联任务提取；
//! - Markdown 纯文本化与类型化引用提取（`ws://doc/`、`ws://task/`、Jira Key、Wiki `pageId=`、GitLab MR）；
//! - GFM Markdown → Jira Wiki Markup 完整转换与中文紧邻安全行内修饰符转义。

pub mod convert;
pub mod diff;
pub mod edit;
pub mod jira_markup;
pub mod markdown;
pub mod storage;
pub mod text;

pub use convert::{
    extract_ws_asset_ids, html_to_markdown, markdown_comment_to_storage, markdown_to_storage,
    strip_ws_asset_placeholders,
};
pub use jira_markup::markdown_to_jira_markup;
