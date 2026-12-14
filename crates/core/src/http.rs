use std::time::Duration;

use reqwest::{Client, RequestBuilder, Response, StatusCode, redirect::Policy};
use serde::{Deserialize, Serialize};

use crate::{Error, Result};

/// 出站 Webhook 请求代理路由策略。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebhookProxyMode {
    /// 默认策略：本机回环地址（`localhost` / `127.0.0.1` / `::1`）强制直连，其余遵循应用或系统代理。
    #[default]
    Auto,
    /// 强制直连，绕过应用代理与系统代理（适合企业内网机器人或局域网接收端）。
    Direct,
    /// 显式使用应用配置代理（未配置应用代理时沿用系统代理；本机回环地址仍默认免代理防死循环）。
    AppProxy,
}

impl WebhookProxyMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Direct => "direct",
            Self::AppProxy => "app_proxy",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "direct" => Self::Direct,
            "app_proxy" | "appproxy" => Self::AppProxy,
            _ => Self::Auto,
        }
    }
}

/// 构建所有连接器共用的安全 HTTP 客户端：
/// - 拦截跨源重定向，避免 `Authorization` / `PRIVATE-TOKEN` / `Cookie` 泄露至外部主机；
/// - 仅对幂等 `GET` 请求执行瞬时网络错误重试；
/// - `proxy` 为空时沿用系统代理。
fn parse_proxy(raw: &str) -> Result<reqwest::Proxy> {
    let parsed = url::Url::parse(raw).map_err(|_| Error::InvalidUrl(raw.to_string()))?;
    if !matches!(parsed.scheme(), "http" | "https" | "socks5" | "socks5h")
        || parsed.host_str().filter(|h| !h.is_empty()).is_none()
    {
        return Err(Error::InvalidUrl(raw.to_string()));
    }
    reqwest::Proxy::all(raw).map_err(|_| Error::InvalidUrl(raw.to_string()))
}

pub fn build_client(proxy: Option<&str>) -> Result<Client> {
    let mut builder = Client::builder()
        .user_agent(concat!("Seevon/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(60))
        .pool_idle_timeout(Duration::from_secs(90))
        .tcp_keepalive(Duration::from_secs(30))
        .http2_keep_alive_interval(Some(Duration::from_secs(30)))
        .http2_keep_alive_timeout(Duration::from_secs(10))
        .http2_keep_alive_while_idle(true)
        .redirect(same_origin_redirect_policy())
        .retry(retry_policy());
    if let Some(proxy) = proxy.map(str::trim).filter(|p| !p.is_empty()) {
        builder = builder.proxy(parse_proxy(proxy)?);
    }
    Ok(builder.build()?)
}

/// 专用于附件上传与下载的长超时 HTTP 客户端（最长 1 小时），避免大文件触发常规 60 秒超时。
/// 显式关闭自动 Gzip 解压，保持原始字节流长度、ETag 与 `Range` 断点续传偏移完全一致。
pub fn build_transfer_client(proxy: Option<&str>) -> Result<Client> {
    let mut builder = Client::builder()
        .user_agent(concat!("Seevon/", env!("CARGO_PKG_VERSION")))
        .no_gzip()
        .connect_timeout(Duration::from_secs(30))
        .timeout(Duration::from_secs(3600))
        .pool_idle_timeout(Duration::from_secs(60))
        .tcp_keepalive(Duration::from_secs(30))
        .redirect(same_origin_redirect_policy());
    if let Some(proxy) = proxy.map(str::trim).filter(|p| !p.is_empty()) {
        builder = builder.proxy(parse_proxy(proxy)?);
    }
    Ok(builder.build()?)
}

/// 判断目标 URL 是否指向本机回环地址（`localhost` / `127.0.0.0/8` / `::1`）。
pub fn is_loopback_url(url: &reqwest::Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(d)) => {
            d.eq_ignore_ascii_case("localhost") || d.ends_with(".localhost")
        }
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// 校验并规范化出站 Webhook URL：仅允许 `http` / `https`，禁止空主机名、换行控制字符或内嵌账号密码。
pub fn validate_webhook_url(raw: &str) -> Result<reqwest::Url> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains(['\r', '\n', '\0']) {
        return Err(Error::InvalidUrl(raw.to_string()));
    }
    let parsed =
        reqwest::Url::parse(trimmed).map_err(|_| Error::InvalidUrl(trimmed.to_string()))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(Error::InvalidUrl(trimmed.to_string()));
    }
    if parsed.host_str().filter(|h| !h.is_empty()).is_none() {
        return Err(Error::InvalidUrl(trimmed.to_string()));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(Error::Other(
            "Webhook URL 中禁止内嵌用户名或密码，请改用安全请求头配置鉴权凭据".into(),
        ));
    }
    Ok(parsed)
}

/// 构建专用于单次出站 Webhook 投递的 HTTP 客户端：
/// - 严格禁止自动跟随任何 `3xx` 重定向（`Policy::none()`），防止 POST 降级或签名/鉴权头跨源泄露；
/// - 针对本机回环地址（如 `http://127.0.0.1:18789`）或 `WebhookProxyMode::Direct` 显式关闭代理。
pub fn build_webhook_client_for_url(
    target_url: &reqwest::Url,
    app_proxy: Option<&str>,
    proxy_mode: WebhookProxyMode,
    timeout: Duration,
) -> Result<Client> {
    let clamped_timeout = timeout.clamp(Duration::from_secs(2), Duration::from_secs(60));
    let mut builder = Client::builder()
        .user_agent(concat!("Seevon-Webhook/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(8).min(clamped_timeout))
        .timeout(clamped_timeout)
        .pool_idle_timeout(Duration::from_secs(10))
        .redirect(Policy::none());

    let bypass_proxy = proxy_mode == WebhookProxyMode::Direct
        || (proxy_mode == WebhookProxyMode::Auto && is_loopback_url(target_url));
    if bypass_proxy {
        builder = builder.no_proxy();
    } else if let Some(proxy) = app_proxy.map(str::trim).filter(|p| !p.is_empty()) {
        let mut p = parse_proxy(proxy)?;
        if is_loopback_url(target_url) {
            p = p.no_proxy(reqwest::NoProxy::from_string("localhost,127.0.0.1,::1"));
        }
        builder = builder.proxy(p);
    }
    Ok(builder.build()?)
}

/// 仅允许同源（scheme + host + port 一致）重定向，跨源重定向立即停止并返回原 3xx 响应，
/// 既防止凭据随重定向外泄，也让上层能准确识别 SSO 跳转。
fn same_origin_redirect_policy() -> Policy {
    Policy::custom(|attempt| {
        if attempt.previous().len() >= 10 {
            return attempt.error("重定向次数过多");
        }
        let Some(prev) = attempt.previous().last() else {
            return attempt.follow();
        };
        if is_same_origin(prev, attempt.url()) {
            attempt.follow()
        } else {
            attempt.stop()
        }
    })
}

pub fn is_same_origin(a: &reqwest::Url, b: &reqwest::Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}

fn retry_policy() -> reqwest::retry::Builder {
    reqwest::retry::for_host(AnyHost)
        .max_retries_per_request(2)
        .classify_fn(|req_rep| {
            if req_rep.method() == reqwest::Method::GET && req_rep.error().is_some() {
                req_rep.retryable()
            } else {
                req_rep.success()
            }
        })
}

struct AnyHost;

impl PartialEq<&str> for AnyHost {
    fn eq(&self, _host: &&str) -> bool {
        true
    }
}

/// 校验上传附件文件名，拒绝 CR/LF/NUL 防止 multipart header 注入。
pub fn validate_multipart_filename(name: &str) -> Result<()> {
    if name.is_empty() || name.contains(['\r', '\n', '\0']) {
        return Err(Error::Other("无效的文件名：不能包含换行或空字符".into()));
    }
    Ok(())
}

/// 检测 Jira / Confluence 在启用 2FA 插件时返回的匿名会话头 `X-AUSERNAME: anonymous`。
pub fn is_anonymous_session(response: &Response) -> bool {
    response
        .headers()
        .get("x-ausername")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("anonymous"))
}

pub async fn check(response: Response) -> Result<Response> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    if status == StatusCode::UNAUTHORIZED {
        return Err(Error::Unauthorized {
            status: status.as_u16(),
        });
    }
    let body = error_text(&response.text().await.unwrap_or_default());
    if status == StatusCode::FORBIDDEN {
        return Err(Error::Forbidden { body });
    }
    Err(Error::Http {
        status: status.as_u16(),
        body,
    })
}

fn error_text(body: &str) -> String {
    let Ok(json) = serde_json::from_str::<serde_json::Value>(body) else {
        // 网关、代理返回的 HTML 错误页对用户没有意义，只保留状态码
        let trimmed = body.trim();
        if trimmed.starts_with('<') {
            return String::new();
        }
        return truncate(trimmed, 300);
    };
    let mut messages: Vec<String> = Vec::new();
    for item in json["errorMessages"].as_array().into_iter().flatten() {
        messages.extend(item.as_str().map(str::to_string));
    }
    for (field, message) in json["errors"].as_object().into_iter().flatten() {
        messages.push(format!("{field}：{}", message.as_str().unwrap_or_default()));
    }
    for key in ["message", "error"] {
        match &json[key] {
            serde_json::Value::String(s) => messages.push(s.clone()),
            serde_json::Value::Null => {}
            other => messages.push(other.to_string()),
        }
    }
    if messages.is_empty() {
        truncate(body.trim(), 300)
    } else {
        messages.join("；")
    }
}

pub async fn fetch_bytes(request: RequestBuilder) -> Result<(Vec<u8>, Option<String>)> {
    let response = check(request.send().await?).await?;
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    Ok((response.bytes().await?.to_vec(), content_type))
}

const LOGIN_PATH_MARKERS: &[&str] = &[
    "login", "signin", "sign_in", "/sso", "/saml", "/cas/", "/oauth",
];

pub fn is_login_redirect(url: &reqwest::Url, base: &str) -> bool {
    let other_origin = reqwest::Url::parse(base).is_ok_and(|b| !is_same_origin(&b, url));
    let path = url.path().to_ascii_lowercase();
    other_origin || LOGIN_PATH_MARKERS.iter().any(|m| path.contains(m))
}

/// 结合响应状态、最终地址、Location 头及 `X-AUSERNAME: anonymous` 判断是否需要网页登录。
pub fn response_requires_login(response: &Response, base: &str) -> bool {
    if is_anonymous_session(response) {
        return true;
    }
    if response.status().is_redirection()
        && let Some(loc) = response
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
        && let Ok(target) = response.url().join(loc)
        && is_login_redirect(&target, base)
    {
        return true;
    }
    is_login_redirect(response.url(), base)
}

pub fn merge_set_cookies(header: &str, response: &Response) -> Option<String> {
    let mut cookies: Vec<(String, String)> = header
        .split(';')
        .filter_map(|pair| pair.trim().split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .filter(|(k, _)| !k.is_empty())
        .collect();
    let mut changed = false;
    for raw_header in response.headers().get_all(reqwest::header::SET_COOKIE) {
        let Ok(raw) = raw_header.to_str() else {
            continue;
        };
        let mut segments = raw.split(';');
        let Some((raw_name, raw_val)) = segments.next().and_then(|p| p.trim().split_once('='))
        else {
            continue;
        };
        let name = raw_name.trim();
        if name.is_empty() {
            continue;
        }
        let value = raw_val.trim();
        let should_clear = is_cookie_cleared(value, segments);
        if should_clear {
            let before = cookies.len();
            cookies.retain(|(k, _)| k != name);
            if cookies.len() != before {
                changed = true;
            }
            continue;
        }
        match cookies.iter_mut().find(|(k, _)| k == name) {
            Some((_, old)) if old == value => {}
            Some((_, old)) => {
                *old = value.to_string();
                changed = true;
            }
            None => {
                cookies.push((name.to_string(), value.to_string()));
                changed = true;
            }
        }
    }
    changed.then(|| {
        cookies
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ")
    })
}

fn is_cookie_cleared<'a>(value: &str, attrs: impl Iterator<Item = &'a str>) -> bool {
    if value.is_empty() || value == "\"\"" {
        return true;
    }
    for attr in attrs {
        let Some((k, v)) = attr.trim().split_once('=') else {
            continue;
        };
        let k = k.trim();
        let v = v.trim().trim_matches('"');
        if k.eq_ignore_ascii_case("max-age") {
            if v.starts_with('-') || v.parse::<i64>().is_ok_and(|age| age <= 0) {
                return true;
            }
        } else if k.eq_ignore_ascii_case("expires") && is_expired_cookie_date(v) {
            return true;
        }
    }
    false
}

fn is_expired_cookie_date(raw: &str) -> bool {
    let parse = |s: &str| chrono::DateTime::parse_from_rfc2822(s).ok();
    let parsed = parse(raw).or_else(|| {
        let mut parts: Vec<String> = raw.split_whitespace().map(str::to_string).collect();
        if parts.len() >= 2 && parts[1].contains('-') {
            parts[1] = parts[1].replace('-', " ");
            parse(&parts.join(" "))
        } else {
            None
        }
    });
    parsed.is_some_and(|dt| dt.with_timezone(&chrono::Utc) <= chrono::Utc::now())
}

fn truncate(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((idx, _)) => format!("{}…", &text[..idx]),
        None => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_login_redirects_and_cross_origin() {
        let base = "https://jira.example.com";
        let url = |s: &str| reqwest::Url::parse(s).unwrap();
        assert!(is_login_redirect(
            &url("https://jira.example.com/login.jsp?x=1"),
            base
        ));
        assert!(is_login_redirect(
            &url("https://jira.example.com/plugins/servlet/mfa/authlogin"),
            base
        ));
        assert!(is_login_redirect(
            &url("https://sso.example.com/idp/start"),
            base
        ));
        assert!(is_login_redirect(
            &url("https://jira.example.com:8443/secure/attachment/1/a.png"),
            base
        ));
        assert!(!is_login_redirect(
            &url("https://jira.example.com/secure/attachment/1/a.png"),
            base
        ));
        assert!(is_same_origin(
            &url("https://jira.example.com:443/a"),
            &url("https://jira.example.com/b")
        ));
        assert!(!is_same_origin(
            &url("https://jira.example.com/a"),
            &url("https://evil.example.com/a")
        ));
    }

    #[test]
    fn rejects_crlf_in_multipart_filename() {
        assert!(validate_multipart_filename("report.pdf").is_ok());
        assert!(validate_multipart_filename("bad\r\nname.txt").is_err());
        assert!(validate_multipart_filename("").is_err());
    }

    #[test]
    fn detects_anonymous_2fa_header() {
        let anon = reqwest::Response::from(
            http::Response::builder()
                .header("X-AUSERNAME", "anonymous")
                .body(Vec::<u8>::new())
                .unwrap(),
        );
        let user = reqwest::Response::from(
            http::Response::builder()
                .header("X-AUSERNAME", "alice")
                .body(Vec::<u8>::new())
                .unwrap(),
        );
        assert!(is_anonymous_session(&anon));
        assert!(!is_anonymous_session(&user));
    }

    fn response(set_cookies: &[&str]) -> reqwest::Response {
        let mut builder = http::Response::builder();
        for c in set_cookies {
            builder = builder.header("set-cookie", *c);
        }
        reqwest::Response::from(builder.body(Vec::<u8>::new()).unwrap())
    }

    #[test]
    fn merges_rotated_cookies() {
        let header = "JSESSIONID=old; token=a";
        let merged = merge_set_cookies(
            header,
            &response(&["JSESSIONID=new; Path=/; HttpOnly", "extra=1; Path=/"]),
        );
        assert_eq!(merged.as_deref(), Some("JSESSIONID=new; token=a; extra=1"));
        assert_eq!(
            merge_set_cookies(header, &response(&["token=a; Path=/"])),
            None
        );
        assert_eq!(merge_set_cookies(header, &response(&[])), None);
    }

    #[test]
    fn removes_cleared_or_expired_cookies() {
        let header = "JSESSIONID=old; remember=xyz; sso=active";
        // Max-Age=0、负数 Max-Age、空值清除均应移除键，不保留 `name=`
        let merged = merge_set_cookies(
            header,
            &response(&[
                "JSESSIONID=deleted; Path=/; Max-Age=0; HttpOnly",
                "remember=xyz; Path=/; Max-Age=-3600",
            ]),
        );
        assert_eq!(merged.as_deref(), Some("sso=active"));

        let cleared_empty = merge_set_cookies(
            header,
            &response(&[
                "JSESSIONID=; Path=/; Expires=Thu, 01 Jan 1970 00:00:00 GMT",
                "remember=; Path=/",
                "sso=deleted; Expires=Thu, 01-Jan-1970 00:00:01 GMT",
            ]),
        );
        assert_eq!(cleared_empty.as_deref(), Some(""));

        // 清除本不存在的键时不触发无意义更新
        assert_eq!(
            merge_set_cookies("token=a", &response(&["nonexistent=; Max-Age=0"])),
            None
        );
    }

    #[test]
    fn validates_webhook_urls_and_detects_loopback() {
        let local = validate_webhook_url("http://127.0.0.1:18789/hooks/seevon").unwrap();
        assert!(is_loopback_url(&local));
        let local_v6 = validate_webhook_url("http://[::1]:8080/hook").unwrap();
        assert!(is_loopback_url(&local_v6));
        let localhost = validate_webhook_url("http://localhost:3000/webhook").unwrap();
        assert!(is_loopback_url(&localhost));

        let remote =
            validate_webhook_url("https://open.feishu.cn/open-apis/bot/v2/hook/abc").unwrap();
        assert!(!is_loopback_url(&remote));

        assert!(validate_webhook_url("file:///etc/passwd").is_err());
        assert!(validate_webhook_url("ftp://example.com/hook").is_err());
        assert!(validate_webhook_url("https://user:pass@example.com/hook").is_err());
        assert!(validate_webhook_url("").is_err());
        assert!(
            build_webhook_client_for_url(
                &local,
                Some("http://127.0.0.1:65530"),
                WebhookProxyMode::Auto,
                Duration::from_secs(5),
            )
            .is_ok()
        );
    }
}
