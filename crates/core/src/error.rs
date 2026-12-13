use serde::{Serialize, Serializer};

use crate::Service;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("尚未配置 {} 的地址", .0.label())]
    NotConfigured(Service),

    #[error("尚未设置 {} 的 Token", .0.label())]
    MissingToken(Service),

    #[error("需要先网页登录 {}，才能访问附件和图片", .0.label())]
    SessionRequired(Service),

    #[error("无效的地址：{0}")]
    InvalidUrl(String),

    #[error("认证失败（HTTP {status}），请检查 Token 是否有效或已过期")]
    Unauthorized { status: u16 },

    #[error("没有权限执行此操作：{body}")]
    Forbidden { body: String },

    #[error("{}", http_message(*.status, .body))]
    Http { status: u16, body: String },

    #[error("内容已被他人修改：{0}")]
    Conflict(String),

    #[error("策略拒绝：{0}")]
    PolicyDenied(String),

    #[error("{0}")]
    Other(String),

    /// 界面只显示简短原因；完整的底层错误链见 [`Error::diagnostic`]。
    #[error("{}", network_message(.0))]
    Network(#[from] reqwest::Error),

    #[error("钥匙串访问失败：{0}")]
    Keyring(#[from] keyring::Error),

    #[error("文件读写失败：{0}")]
    Io(#[from] std::io::Error),

    #[error("数据格式错误：{0}")]
    Json(#[from] serde_json::Error),
}

/// 网络类错误的界面提示统一以此开头，前端据此改用不打扰的样式并在网络恢复后自动重试。
pub const NETWORK_ERROR_PREFIX: &str = "暂时无法连接";

impl Error {
    /// 供命令行 `--verbose`、日志等排查使用的完整错误信息；界面不展示。
    pub fn diagnostic(&self) -> String {
        match self {
            Error::Network(e) => error_chain(e),
            Error::Http { status, body } => format!("HTTP {status}：{body}"),
            other => other.to_string(),
        }
    }

    /// 是否为连接、超时、TLS 等网络层失败（不含服务器返回的 HTTP 错误）。
    pub fn is_network(&self) -> bool {
        matches!(self, Error::Network(_))
    }
}

/// 把 reqwest 的底层错误归类成一句用户能看懂的话，不暴露请求地址和参数。
fn network_message(error: &reqwest::Error) -> String {
    let host = error
        .url()
        .and_then(|u| u.host_str())
        .map(|h| format!(" {h}"))
        .unwrap_or_default();
    let chain = error_chain(error).to_ascii_lowercase();
    let reason = if error.is_timeout() || chain.contains("timed out") {
        "响应超时，请稍后重试"
    } else if chain.contains("dns")
        || chain.contains("failed to lookup")
        || chain.contains("nodename nor servname")
    {
        "找不到服务器地址，请检查网络或 VPN"
    } else if chain.contains("proxy") {
        "代理连接失败，请检查设置中的代理地址"
    } else if error.is_connect()
        || chain.contains("tls")
        || chain.contains("certificate")
        || chain.contains("refused")
        || chain.contains("reset")
    {
        "请检查网络、VPN 或代理"
    } else if error.is_body() || error.is_decode() {
        "连接中断，请重试"
    } else {
        "请稍后重试"
    };
    format!("{NETWORK_ERROR_PREFIX}{host}，{reason}")
}

fn http_message(status: u16, body: &str) -> String {
    match status {
        502..=504 => format!("服务器暂时不可用（HTTP {status}），请稍后重试"),
        500..=599 if body.is_empty() => format!("服务器内部错误（HTTP {status}），请稍后重试"),
        _ if body.is_empty() => format!("请求失败（HTTP {status}）"),
        _ => format!("请求失败（HTTP {status}）：{body}"),
    }
}

fn error_chain(error: &reqwest::Error) -> String {
    let mut text = error.to_string();
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        text.push('：');
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

impl Serialize for Error {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gateway_errors_hide_body() {
        assert_eq!(
            Error::Http {
                status: 502,
                body: String::new()
            }
            .to_string(),
            "服务器暂时不可用（HTTP 502），请稍后重试"
        );
        assert_eq!(
            Error::Http {
                status: 404,
                body: "页面不存在".into()
            }
            .to_string(),
            "请求失败（HTTP 404）：页面不存在"
        );
        assert_eq!(
            Error::Http {
                status: 400,
                body: String::new()
            }
            .to_string(),
            "请求失败（HTTP 400）"
        );
    }

    #[tokio::test]
    async fn connection_failures_are_short_and_hide_url() {
        // 本机未监听的端口：连接被拒绝
        let err: Error = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get("http://127.0.0.1:9/rest/api/content/1?expand=body.view")
            .send()
            .await
            .unwrap_err()
            .into();
        let text = err.to_string();
        assert!(text.starts_with(NETWORK_ERROR_PREFIX), "{text}");
        assert!(!text.contains("expand="), "{text}");
        assert!(err.is_network());
        assert!(err.diagnostic().contains("127.0.0.1"));
    }
}
