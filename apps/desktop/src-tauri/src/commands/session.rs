//! 桌面端网页登录窗口与后台 Cookie 保活（WebView 认证捕获专属宿主能力）。

use std::collections::HashMap;
use std::time::Duration;

use seevon_application::SESSION_EVENT;
use seevon_application::context::confirms_login_required;
use seevon_application::settings_ops::{self, WEB_SERVICES, WebAccess, probe_path};
use seevon_core::secrets::Secret;
use seevon_core::{Error, Result, Service, http};
use tauri::webview::PageLoadEvent;
use tauri::{
    AppHandle, Emitter, Manager, State, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
};

use crate::state::AppState;

const KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(10 * 60);

fn login_path(service: Service) -> Result<&'static str> {
    match service {
        Service::Jira => Ok("/login.jsp?os_destination=%2Fsecure%2FViewProfile.jspa"),
        Service::Confluence => Ok("/login.action?os_destination=%2Fusers%2Fviewmyprofile.action"),
        Service::Gitlab => Err(Error::Other("GitLab 不需要网页登录".into())),
    }
}

#[tauri::command]
pub async fn web_access_status(state: State<'_, AppState>) -> Result<HashMap<Service, WebAccess>> {
    settings_ops::web_access_status(&state.ctx).await
}

#[tauri::command]
pub async fn web_logout(state: State<'_, AppState>, service: Service) -> Result<()> {
    state.delete_secret(service, Secret::Session)
}

#[tauri::command]
pub async fn web_login(app: AppHandle, state: State<'_, AppState>, service: Service) -> Result<()> {
    let login = login_path(service)?;
    let base = state.config().base_url(service)?.to_string();
    let label = format!("login-{}", service.key());
    if let Some(window) = app.get_webview_window(&label) {
        let _ = window.set_focus();
        return Ok(());
    }
    let url: Url = format!("{base}{login}")
        .parse()
        .map_err(|_| Error::InvalidUrl(base.clone()))?;

    let mut builder = WebviewWindowBuilder::new(&app, &label, WebviewUrl::External(url))
        .title(format!(
            "登录 {}（完成认证后窗口会自动关闭）",
            service.label()
        ))
        .inner_size(960.0, 760.0);
    let username = state.secret(service, Secret::WebUsername)?;
    let password = state.secret(service, Secret::WebPassword)?;
    if let (Some(username), Some(password)) = (username, password) {
        builder = builder.initialization_script(autofill_script(&base, &username, &password));
    }

    let handle = app.clone();
    builder
        .on_page_load(move |window, payload| {
            if payload.event() != PageLoadEvent::Finished
                || http::is_login_redirect(payload.url(), &base)
            {
                return;
            }
            let (handle, base) = (handle.clone(), base.clone());
            tauri::async_runtime::spawn(async move {
                if capture_session(&handle, &window, service, &base)
                    .await
                    .unwrap_or(false)
                {
                    let _ = handle.emit(SESSION_EVENT, service);
                    let _ = window.close();
                }
            });
        })
        .build()
        .map_err(|e| Error::Other(format!("无法打开登录窗口：{e}")))?;
    Ok(())
}

fn autofill_script(base: &str, username: &str, password: &str) -> String {
    let origin = Url::parse(base)
        .map(|u| u.origin().ascii_serialization())
        .unwrap_or_default();
    let quote = |s: &str| serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into());
    format!(
        r#"(function () {{
  if (window.location.origin !== {origin}) return;
  function fill() {{
    var user = document.querySelector('input[name="os_username"]');
    var pass = document.querySelector('input[name="os_password"]');
    if (!user || !pass) return;
    var set = function (input, value) {{
      input.value = value;
      input.dispatchEvent(new Event('input', {{ bubbles: true }}));
      input.dispatchEvent(new Event('change', {{ bubbles: true }}));
    }};
    set(user, {username});
    set(pass, {password});
    var remember = document.querySelector('input[name="os_cookie"]');
    if (remember) remember.checked = true;
    var key = 'seevon-autofill-submitted';
    if (window.sessionStorage.getItem(key)) return;
    window.sessionStorage.setItem(key, '1');
    var form = pass.form;
    var submit = form && form.querySelector('[type="submit"]');
    if (submit) submit.click(); else if (form) form.submit();
  }}
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', fill);
  else fill();
}})();"#,
        origin = quote(&origin),
        username = quote(username),
        password = quote(password),
    )
}

pub fn close_login_window(app: &AppHandle, service: Service) {
    let label = format!("login-{}", service.key());
    if let Some(window) = app.get_webview_window(&label) {
        let _ = window.close();
    }
}

async fn capture_session(
    app: &AppHandle,
    window: &WebviewWindow,
    service: Service,
    base: &str,
) -> Result<bool> {
    let state = app.state::<AppState>();
    // 旧登录窗口若已被新实例地址取代，在发起任何探测请求之前立即终止并关闭窗口
    if state.config().endpoint(service).base_url != base {
        let _ = window.close();
        return Ok(false);
    }

    let base_url: Url = base
        .parse()
        .map_err(|_| Error::InvalidUrl(base.to_string()))?;
    let cookies = window
        .cookies_for_url(base_url)
        .map_err(|e| Error::Other(e.to_string()))?;
    if cookies.is_empty() {
        return Ok(false);
    }
    let header = cookies
        .iter()
        .map(|c| format!("{}={}", c.name(), c.value()))
        .collect::<Vec<_>>()
        .join("; ");

    if state.config().endpoint(service).base_url != base {
        let _ = window.close();
        return Ok(false);
    }
    match probe_url(&state.http(), service, base, &header).await? {
        SessionProbe::Active(updated) => state.set_web_session_for_base(service, base, &updated),
        SessionProbe::Expired | SessionProbe::Unavailable => Ok(false),
    }
}

enum SessionProbe {
    Active(String),
    Expired,
    Unavailable,
}

async fn probe_url(
    client: &reqwest::Client,
    service: Service,
    base: &str,
    cookie: &str,
) -> Result<SessionProbe> {
    let response = client
        .get(format!("{base}{}", probe_path(service)))
        .header(reqwest::header::COOKIE, cookie)
        .send()
        .await?;
    if confirms_login_required(&response, base) {
        return Ok(SessionProbe::Expired);
    }
    if !response.status().is_success() {
        return Ok(SessionProbe::Unavailable);
    }
    Ok(SessionProbe::Active(
        http::merge_set_cookies(cookie, &response).unwrap_or_else(|| cookie.to_string()),
    ))
}

pub async fn keep_alive_loop(app: AppHandle) {
    let mut interval = tokio::time::interval(KEEP_ALIVE_INTERVAL);
    interval.tick().await;
    loop {
        interval.tick().await;
        let state = app.state::<AppState>();
        for service in WEB_SERVICES {
            let Ok(Some((client, base, cookie))) = state.session_probe_snapshot(service) else {
                continue;
            };
            match probe_url(&client, service, &base, &cookie).await {
                Ok(SessionProbe::Active(updated)) if updated != cookie => {
                    let _ =
                        state.replace_web_session_for_base(service, &base, &cookie, Some(&updated));
                }
                Ok(SessionProbe::Expired) => {
                    let _ = state.replace_web_session_for_base(service, &base, &cookie, None);
                }
                Ok(SessionProbe::Active(_) | SessionProbe::Unavailable) | Err(_) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use reqwest::ResponseBuilderExt;

    use super::{autofill_script, confirms_login_required};

    #[test]
    fn autofill_script_escapes_credentials() {
        let script = autofill_script(
            "https://jira.example.com",
            "zhang\"san",
            "p'a\"ss</script>\\n",
        );
        assert!(script.contains(r#"window.location.origin !== "https://jira.example.com""#));
        assert!(script.contains(r#"set(user, "zhang\"san");"#));
        assert!(script.contains(r#"set(pass, "p'a\"ss</script>\\n");"#));
    }

    #[test]
    fn only_confirmed_authentication_failures_require_login() {
        let base = "https://jira.example.com";
        for (status, path, header, expected) in [
            (200, "/secure/ViewProfile.jspa", None, false),
            (200, "/login.jsp", None, true),
            (
                302,
                "/secure/ViewProfile.jspa",
                Some(("location", "https://sso.example.com/start")),
                true,
            ),
            (401, "/secure/ViewProfile.jspa", None, true),
            (403, "/secure/ViewProfile.jspa", None, false),
            (
                403,
                "/secure/ViewProfile.jspa",
                Some(("x-ausername", "anonymous")),
                true,
            ),
            (429, "/login.jsp", None, false),
            (503, "/login.jsp", Some(("x-ausername", "anonymous")), false),
        ] {
            let mut builder = tauri::http::Response::builder()
                .status(status)
                .url(format!("{base}{path}").parse().unwrap());
            if let Some((name, value)) = header {
                builder = builder.header(name, value);
            }
            let response = builder.body("").unwrap().into();
            assert_eq!(
                confirms_login_required(&response, base),
                expected,
                "HTTP {status} at {path}"
            );
        }
    }
}
