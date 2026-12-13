//! `seevon webhook` 命令行子命令：出站 Webhook 端点管理、连通性测试、立即增量检查与失败投递重放。

use std::collections::BTreeMap;

use clap::Subcommand;
use seevon_application::{CallerInfo, HybridBackend};
use seevon_core::{Error, Result};
use serde_json::{Value, json};

use crate::output::{b, print_json, s, u};

#[derive(clap::Args, Debug)]
pub struct AddWebhook {
    /// 可选固定端点 ID（留空则自动生成 UUID）
    #[arg(long)]
    id: Option<String>,
    #[arg(short, long)]
    name: String,
    #[arg(short, long)]
    url: String,
    /// 输出格式：json | feishu | dingtalk | wecom | slack | custom_template
    #[arg(short, long, default_value = "json")]
    format: String,
    /// 订阅事件类型（支持逗号分隔或重复传参，支持通配符如 `jira.*,gitlab.mr.review_requested`）
    #[arg(
        short,
        long,
        value_delimiter = ',',
        default_value = "jira.issue.assigned,jira.issue.mentioned,gitlab.mr.review_requested"
    )]
    events: Vec<String>,
    /// 项目过滤（如 Jira 项目 Key `AUTH` 或 GitLab 路径前缀 `team/`，逗号分隔）
    #[arg(long, value_delimiter = ',')]
    projects: Vec<String>,
    /// 关键词过滤（标题或摘要需包含任一关键词，逗号分隔）
    #[arg(long, value_delimiter = ',')]
    keywords: Vec<String>,
    /// 包含当前登录用户本人触发的动作（默认自动忽略本人操作防刷屏）
    #[arg(long)]
    include_self: bool,
    /// HMAC / 飞书 / 钉钉签名密钥（安全写入系统钥匙串，不落明文配置）
    #[arg(long)]
    secret: Option<String>,
    /// 自定义鉴权请求头，形如 `Authorization:Bearer xxx`（可多次传入，安全写入系统钥匙串）
    #[arg(long = "header")]
    headers: Vec<String>,
    /// 自定义 JSON 模板字符串（当 `--format custom_template` 时使用）
    #[arg(long)]
    template: Option<String>,
    /// 从文件读取自定义 JSON 模板
    #[arg(long)]
    template_file: Option<String>,
    /// 代理路由策略：auto | direct | app_proxy
    #[arg(long, default_value = "auto")]
    proxy: String,
    /// 请求超时毫秒数（2000~60000，默认 10000）
    #[arg(long)]
    timeout_ms: Option<u64>,
    /// 失败最大重试次数（0~8，默认 4）
    #[arg(long)]
    max_retries: Option<u32>,
    /// 命中事件时同时自动在 Seevon 中创建去重待办
    #[arg(long)]
    auto_todo: bool,
    /// 命中事件时同时自动创建受控任务（默认 plan 只读规划且强制人工确认交付）
    #[cfg(feature = "intelligence")]
    #[arg(long)]
    auto_task: bool,
    /// 自动创建任务的模式：plan | draft | review
    #[cfg(feature = "intelligence")]
    #[arg(long, default_value = "plan")]
    auto_task_mode: String,
    /// 自动创建任务绑定的本地代码工作区目录
    #[cfg(feature = "intelligence")]
    #[arg(long)]
    auto_task_workspace: Option<String>,
    /// 创建后先保持禁用状态
    #[arg(long)]
    disabled: bool,
}

#[derive(Subcommand, Debug)]
pub enum WebhookCmd {
    /// 列出已配置的出站 Webhook 端点与当前健康状态
    List,
    /// 查看或修改后台轮询开关与检查间隔（60~1800 秒）
    Settings {
        #[arg(long, conflicts_with = "disable")]
        enable: bool,
        #[arg(long)]
        disable: bool,
        /// 后台增量轮询间隔（秒，范围 60..=1800）
        #[arg(long)]
        interval: Option<u32>,
    },
    /// 新增或覆盖一个出站 Webhook 端点
    Add(Box<AddWebhook>),
    /// 启用指定 Webhook 端点
    Enable { id: String },
    /// 暂停指定 Webhook 端点
    Disable { id: String },
    /// 删除指定 Webhook 端点及其钥匙串密钥
    #[command(visible_alias = "delete")]
    Remove { id: String },
    /// 立即向指定端点发送一条连通性测试消息（可选模拟事件如 `jira.issue.assigned` 或 `gitlab.mr.review_requested`）
    Test {
        id: String,
        #[arg(long)]
        event: Option<String>,
    },
    /// 立即执行一次 Jira / GitLab MR / Wiki 增量检查并投递待发队列
    Poll,
    /// 查看最近出站投递日志与失败原因
    Deliveries {
        #[arg(long)]
        endpoint: Option<String>,
        #[arg(short, long, default_value_t = 20)]
        limit: u64,
    },
    /// 手动重放某条历史投递记录
    Retry { delivery_id: String },
}

fn parse_headers(raw_headers: &[String]) -> Result<BTreeMap<String, String>> {
    let mut map = BTreeMap::new();
    for item in raw_headers {
        let Some((k, v)) = item.split_once(':') else {
            return Err(Error::Other(format!(
                "无效的请求头格式 `{item}`，请使用 `Header-Name: value` 格式"
            )));
        };
        let key = k.trim();
        let val = v.trim();
        if key.is_empty() || val.is_empty() {
            return Err(Error::Other(format!("请求头名称与值均不能为空：`{item}`")));
        }
        map.insert(key.to_string(), val.to_string());
    }
    Ok(map)
}

pub async fn run_webhook(
    backend: &HybridBackend,
    caller: &CallerInfo,
    cmd: Option<WebhookCmd>,
    json_mode: bool,
) -> Result<()> {
    match cmd.unwrap_or(WebhookCmd::List) {
        WebhookCmd::List => {
            let v = backend
                .call(caller, "webhook_endpoints_list", json!({}))
                .await?;
            if json_mode {
                return {
                    print_json(&v);
                    Ok(())
                };
            }
            let Some(items) = v.as_array() else {
                return {
                    print_json(&v);
                    Ok(())
                };
            };
            if items.is_empty() {
                println!("尚未配置出站 Webhook。可使用 `seevon webhook add --help` 查看创建示例。");
                return Ok(());
            }
            for ep in items {
                let state = if b(ep, "enabled") { "启用" } else { "暂停" };
                let fails = u(ep, "consecutiveFailures");
                let health = if fails > 0 {
                    format!(" · 连续失败 {fails} 次")
                } else {
                    String::new()
                };
                let events_cnt = ep
                    .get("events")
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len);
                println!(
                    "[{}] {} ({}) · 格式={} · 订阅 {} 类事件{} · {}",
                    state,
                    s(ep, "name"),
                    s(ep, "id"),
                    s(ep, "payloadFormat"),
                    events_cnt,
                    health,
                    s(ep, "url")
                );
            }
            Ok(())
        }

        WebhookCmd::Settings {
            enable,
            disable,
            interval,
        } => {
            let current = backend
                .call(caller, "webhook_settings_get", json!({}))
                .await?;
            if !enable && !disable && interval.is_none() {
                if json_mode {
                    print_json(&current);
                } else {
                    let st = &current["settings"];
                    println!(
                        "后台轮询：{} · 检查间隔：{} 秒 · 支持事件类型：{} 种",
                        if b(st, "enabled") {
                            "已开启"
                        } else {
                            "已关闭"
                        },
                        u(st, "pollIntervalSeconds"),
                        current["catalog"].as_array().map_or(0, Vec::len)
                    );
                }
                return Ok(());
            }
            let cur_enabled = b(&current["settings"], "enabled");
            let cur_interval = u(&current["settings"], "pollIntervalSeconds") as u32;
            let next_enabled = if enable {
                true
            } else if disable {
                false
            } else {
                cur_enabled
            };
            let next_interval = interval.unwrap_or(cur_interval.max(60));
            let saved = backend
                .call(
                    caller,
                    "webhook_settings_save",
                    json!({
                        "settings": {
                            "enabled": next_enabled,
                            "pollIntervalSeconds": next_interval,
                        }
                    }),
                )
                .await?;
            if json_mode {
                print_json(&saved);
            } else {
                println!(
                    "✓ 已更新 Webhook 全局设置：后台轮询={}，间隔={} 秒",
                    if b(&saved["settings"], "enabled") {
                        "已开启"
                    } else {
                        "已关闭"
                    },
                    u(&saved["settings"], "pollIntervalSeconds")
                );
            }
            Ok(())
        }

        WebhookCmd::Add(input) => {
            let AddWebhook {
                id,
                name,
                url,
                format,
                events,
                projects,
                keywords,
                include_self,
                secret,
                headers,
                template,
                template_file,
                proxy,
                timeout_ms,
                max_retries,
                auto_todo,
                #[cfg(feature = "intelligence")]
                auto_task,
                #[cfg(feature = "intelligence")]
                auto_task_mode,
                #[cfg(feature = "intelligence")]
                auto_task_workspace,
                disabled,
            } = *input;
            let custom_template = match (template, template_file) {
                (Some(t), _) => Some(t),
                (None, Some(path)) => Some(
                    std::fs::read_to_string(&path)
                        .map_err(|e| Error::Other(format!("无法读取模板文件 `{path}`：{e}")))?,
                ),
                (None, None) => None,
            };
            let secret_headers = if headers.is_empty() {
                None
            } else {
                Some(parse_headers(&headers)?)
            };

            #[cfg(feature = "intelligence")]
            let local_action = json!({
                "autoCreateTodo": auto_todo,
                "autoCreateTask": auto_task,
                "autoTaskMode": auto_task_mode,
                "autoTaskWorkspacePath": auto_task_workspace,
            });
            #[cfg(not(feature = "intelligence"))]
            let local_action = json!({
                "autoCreateTodo": auto_todo,
            });

            let saved = backend
                .call(
                    caller,
                    "webhook_endpoint_save",
                    json!({
                        "input": {
                            "id": id,
                            "name": name,
                            "url": url,
                            "enabled": !disabled,
                            "payloadFormat": format,
                            "customTemplate": custom_template,
                            "events": events,
                            "filters": {
                                "projects": projects,
                                "keywords": keywords,
                                "ignoreSelfActions": !include_self,
                            },
                            "localAction": local_action,
                            "proxyMode": proxy,
                            "timeoutMs": timeout_ms,
                            "maxRetries": max_retries,
                            "signingSecret": secret,
                            "secretHeaders": secret_headers,
                        }
                    }),
                )
                .await?;
            if json_mode {
                print_json(&saved);
            } else {
                println!(
                    "✓ 已保存出站 Webhook「{}」（ID: {} · 格式: {} · 地址: {}）",
                    s(&saved, "name"),
                    s(&saved, "id"),
                    s(&saved, "payloadFormat"),
                    s(&saved, "url")
                );
            }
            Ok(())
        }

        WebhookCmd::Enable { id } => toggle_endpoint(backend, caller, &id, true, json_mode).await,
        WebhookCmd::Disable { id } => toggle_endpoint(backend, caller, &id, false, json_mode).await,

        WebhookCmd::Remove { id } => {
            let v = backend
                .call(caller, "webhook_endpoint_delete", json!({ "id": id }))
                .await?;
            if json_mode {
                print_json(&v);
            } else if b(&v, "deleted") {
                println!("✓ 已删除 Webhook 端点 {id}");
            } else {
                println!("未找到 Webhook 端点 {id}");
            }
            Ok(())
        }

        WebhookCmd::Test { id, event } => {
            let v = backend
                .call(
                    caller,
                    "webhook_endpoint_test",
                    json!({ "id": id, "eventType": event }),
                )
                .await?;
            if json_mode {
                print_json(&v);
            } else if b(&v, "ok") {
                println!(
                    "✓ 测试发送成功（HTTP {} · {} ms · 事件 {}）",
                    u(&v, "httpStatus"),
                    u(&v, "durationMs"),
                    s(&v, "eventType")
                );
            } else {
                println!(
                    "✗ 测试发送失败（{} ms）：{}",
                    u(&v, "durationMs"),
                    s(&v, "error")
                );
            }
            Ok(())
        }

        WebhookCmd::Poll => {
            let v = backend.call(caller, "webhook_poll_now", json!({})).await?;
            if json_mode {
                print_json(&v);
            } else {
                println!(
                    "✓ 增量检查完成：新事件 {} · 入队 {} · 投递成功 {} · 投递失败 {} · 新建待办 {}",
                    u(&v, "eventsDetected"),
                    u(&v, "deliveriesEnqueued"),
                    u(&v, "deliveriesSucceeded"),
                    u(&v, "deliveriesFailed"),
                    u(&v, "todosCreated")
                );
            }
            Ok(())
        }

        WebhookCmd::Deliveries { endpoint, limit } => {
            let v = backend
                .call(
                    caller,
                    "webhook_deliveries_list",
                    json!({ "endpointId": endpoint, "limit": limit }),
                )
                .await?;
            if json_mode {
                return {
                    print_json(&v);
                    Ok(())
                };
            }
            let Some(items) = v.as_array() else {
                return {
                    print_json(&v);
                    Ok(())
                };
            };
            if items.is_empty() {
                println!("暂无 Webhook 投递记录。");
                return Ok(());
            }
            for d in items {
                let code = d
                    .get("httpStatus")
                    .and_then(Value::as_u64)
                    .map_or_else(|| "-".into(), |c| c.to_string());
                let err_suffix = match s(d, "error") {
                    "" => String::new(),
                    e => format!(" · 错误：{e}"),
                };
                println!(
                    "[{}] {} · {} · {} {} · HTTP {} ({} ms) · id={}{}",
                    s(d, "status"),
                    s(d, "endpointName"),
                    s(d, "eventType"),
                    s(d, "objectKey"),
                    s(d, "title"),
                    code,
                    u(d, "durationMs"),
                    s(d, "id"),
                    err_suffix
                );
            }
            Ok(())
        }

        WebhookCmd::Retry { delivery_id } => {
            let v = backend
                .call(
                    caller,
                    "webhook_delivery_retry",
                    json!({ "id": delivery_id }),
                )
                .await?;
            if json_mode {
                print_json(&v);
            } else {
                println!(
                    "✓ 已重放投递 {} -> 当前状态：{}（尝试 {}/{}）",
                    s(&v, "id"),
                    s(&v, "status"),
                    u(&v, "attempt"),
                    u(&v, "maxAttempts")
                );
            }
            Ok(())
        }
    }
}

async fn toggle_endpoint(
    backend: &HybridBackend,
    caller: &CallerInfo,
    id: &str,
    enabled: bool,
    json_mode: bool,
) -> Result<()> {
    let list = backend
        .call(caller, "webhook_endpoints_list", json!({}))
        .await?;
    let existing = list
        .as_array()
        .and_then(|arr| arr.iter().find(|item| s(item, "id") == id))
        .ok_or_else(|| Error::Other(format!("Webhook 端点不存在：{id}")))?;

    let saved = backend
        .call(
            caller,
            "webhook_endpoint_save",
            json!({
                "input": {
                    "id": existing["id"],
                    "name": existing["name"],
                    "url": existing["url"],
                    "enabled": enabled,
                    "payloadFormat": existing["payloadFormat"],
                    "customTemplate": existing["customTemplate"],
                    "events": existing["events"],
                    "filters": existing["filters"],
                    "localAction": existing["localAction"],
                    "proxyMode": existing["proxyMode"],
                    "timeoutMs": existing["timeoutMs"],
                    "maxRetries": existing["maxRetries"],
                }
            }),
        )
        .await?;
    if json_mode {
        print_json(&saved);
    } else {
        println!(
            "✓ 已{} Webhook「{}」（{}）",
            if enabled { "启用" } else { "暂停" },
            s(&saved, "name"),
            s(&saved, "id")
        );
    }
    Ok(())
}
