//! MCP Resources 与 ResourceTemplates：将工作空间、连接器与任务映射为可寻址的只读上下文 URI（`seevon://...`）。

use seevon_application::{CallerInfo, HybridBackend};
use seevon_core::{Error, Result};
use serde_json::{Value, json};

use crate::guard::{DEFAULT_MAX_CHARS, format_json_result, truncate_output, wrap_untrusted};

pub fn list_resources(intelligence_enabled: bool) -> Value {
    let attention_desc = if intelligence_enabled {
        "实时聚合的待介入自主任务、逾期待办、未读动态、Jira 到期提醒与待审 GitLab MR"
    } else {
        "实时聚合的逾期待办、未读动态、Jira 到期提醒与待审 GitLab MR"
    };

    json!({
        "resources": [
            {
                "uri": "seevon://today/attention",
                "name": "今天需要关注",
                "description": attention_desc,
                "mimeType": "application/json"
            },
            {
                "uri": "seevon://workspace/todos",
                "name": "活跃待办列表",
                "description": "当前未完成的个人待办事项（含截止日、优先级与外部关联）",
                "mimeType": "application/json"
            },
            {
                "uri": "seevon://system/status",
                "name": "Seevon 系统与连接器状态",
                "description": "本机存储就绪状态、版本、连接器就绪度与安全策略概览（已脱敏宿主机路径）",
                "mimeType": "application/json"
            }
        ]
    })
}

pub fn list_resource_templates(intelligence_enabled: bool) -> Value {
    let mut templates = vec![
        json!({
            "uriTemplate": "seevon://workspace/doc/{id}",
            "name": "工作空间笔记或知识库文档",
            "description": "按文档 ID 读取 Markdown 正文与元数据",
            "mimeType": "text/markdown"
        }),
        json!({
            "uriTemplate": "seevon://jira/issue/{key}",
            "name": "Jira 问题全链路上下文",
            "description": "读取指定单号（如 PROJ-123）的 Markdown 详情、相似历史问题、关联 Wiki 与代码",
            "mimeType": "application/json"
        }),
        json!({
            "uriTemplate": "seevon://wiki/page/{id}",
            "name": "Confluence 页面 Markdown",
            "description": "按页面 ID 读取清洗后的 Confluence 页面 Markdown 内容",
            "mimeType": "text/markdown"
        }),
        json!({
            "uriTemplate": "seevon://gitlab/mr/{project}/{iid}",
            "name": "GitLab 合并请求审查上下文",
            "description": "读取指定项目与 MR 编号（iid）的详情、变更 Diff 与关联 Jira 问题",
            "mimeType": "application/json"
        }),
    ];
    if intelligence_enabled {
        templates.push(json!({
            "uriTemplate": "seevon://tasks/{id}",
            "name": "自主任务详情",
            "description": "按任务 ID 读取 TaskSpec、状态与修订版本",
            "mimeType": "application/json"
        }));
    }
    json!({
        "resourceTemplates": templates
    })
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// 将 URI 路径片段中的 `%XX` 百分比编码（如 GitLab 项目路径中的 `%2F`）还原为原始 UTF-8 字符串，避免下游二次编码失败。
pub(crate) fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn sanitize_system_status(v: &Value) -> Value {
    let config_ready = v
        .get("configDir")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    let data_ready = v
        .get("dataDir")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    let cache_ready = v
        .get("cacheDir")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    let services: Vec<Value> = v
        .get("services")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|svc| {
                    let configured = svc
                        .get("configured")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let has_token = svc
                        .get("hasToken")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    json!({
                        "service": svc.get("service").cloned().unwrap_or(Value::Null),
                        "label": svc.get("label").cloned().unwrap_or(Value::Null),
                        "configured": configured,
                        "hasToken": has_token,
                        "ready": configured && has_token,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    json!({
        "ready": config_ready && data_ready,
        "version": env!("CARGO_PKG_VERSION"),
        "storageReady": {
            "configReady": config_ready,
            "dataReady": data_ready,
            "cacheReady": cache_ready,
        },
        "counts": {
            "activeTodos": v.get("activeTodos").cloned().unwrap_or_else(|| json!(0)),
            "activeTasks": v.get("activeTasks").cloned().unwrap_or_else(|| json!(0)),
            "jiraIndexedIssues": v.get("jiraIndexedIssues").cloned().unwrap_or_else(|| json!(0)),
            "wikiIndexedPages": v.get("wikiIndexedPages").cloned().unwrap_or_else(|| json!(0)),
        },
        "mcpPolicy": v.get("mcpPolicy").cloned().unwrap_or_else(|| json!({})),
        "services": services,
    })
}

fn has_non_empty_str(obj: &Value, key: &str) -> bool {
    obj.get(key)
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
}

fn todos_contain_external(items: &[Value]) -> bool {
    items.iter().any(|t| {
        has_non_empty_str(t, "source")
            || has_non_empty_str(t, "sourceTitle")
            || has_non_empty_str(t, "refTitle")
    })
}

pub async fn read_resource(
    backend: &HybridBackend,
    caller: &CallerInfo,
    uri: &str,
) -> Result<Value> {
    let rest = uri
        .strip_prefix("seevon://")
        .ok_or_else(|| Error::InvalidUrl(format!("不支持的 Resource URI：{uri}")))?;

    let (mime, text) = match rest {
        "today/attention" => {
            let v = backend.call(caller, "today_attention", json!({})).await?;
            (
                "application/json",
                format_json_result(&v, Some("external:today-attention"), DEFAULT_MAX_CHARS),
            )
        }
        "workspace/todos" => {
            let v = backend.call(caller, "ws_todos", json!({})).await?;
            let active: Vec<Value> = v
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|t| !t.get("done").and_then(Value::as_bool).unwrap_or(false))
                .collect();
            let src = todos_contain_external(&active).then_some("external_mixed");
            (
                "application/json",
                format_json_result(&Value::Array(active), src, DEFAULT_MAX_CHARS),
            )
        }
        "system/status" => {
            let v = backend
                .call(caller, "doctor", json!({ "probeNetwork": false }))
                .await?;
            let sanitized = sanitize_system_status(&v);
            (
                "application/json",
                format_json_result(&sanitized, None, DEFAULT_MAX_CHARS),
            )
        }
        _ if rest.starts_with("workspace/doc/") => {
            let id = &rest["workspace/doc/".len()..];
            let doc = backend.call(caller, "ws_doc", json!({ "id": id })).await?;
            if doc.is_null() {
                return Err(Error::Other(format!("文档不存在：{id}")));
            }
            let title = doc.get("title").and_then(Value::as_str).unwrap_or("");
            let content = doc.get("content").and_then(Value::as_str).unwrap_or("");
            let body = truncate_output(format!("# {title}\n\n{content}"), DEFAULT_MAX_CHARS);
            let is_clipped =
                has_non_empty_str(&doc, "sourceSystem") || has_non_empty_str(&doc, "sourceUrl");
            let out_text = if is_clipped {
                wrap_untrusted("external_mixed", &body)
            } else {
                body
            };
            ("text/markdown", out_text)
        }
        _ if rest.starts_with("jira/issue/") => {
            let key = &rest["jira/issue/".len()..];
            let v = backend
                .call(caller, "jira_issue_context", json!({ "key": key }))
                .await?;
            (
                "application/json",
                format_json_result(&v, Some(&format!("jira:{key}")), DEFAULT_MAX_CHARS),
            )
        }
        _ if rest.starts_with("wiki/page/") => {
            let page = &rest["wiki/page/".len()..];
            let v = backend
                .call(
                    caller,
                    "wiki_page",
                    json!({ "page": page, "format": "markdown" }),
                )
                .await?;
            let title = v.get("title").and_then(Value::as_str).unwrap_or("");
            let ver = v.get("version").and_then(Value::as_u64).unwrap_or(0);
            let md = v.get("markdown").and_then(Value::as_str).unwrap_or("");
            let body = truncate_output(format!("# {title} (v{ver})\n\n{md}"), DEFAULT_MAX_CHARS);
            (
                "text/markdown",
                wrap_untrusted(&format!("wiki:{page}"), &body),
            )
        }
        _ if rest.starts_with("gitlab/mr/") => {
            let tail = &rest["gitlab/mr/".len()..];
            let (project_raw, iid_str) = tail.rsplit_once('/').ok_or_else(|| {
                Error::InvalidUrl(format!(
                    "MR URI 格式应为 seevon://gitlab/mr/<project>/<iid>：{uri}"
                ))
            })?;
            let project = percent_decode(project_raw);
            if project.trim().is_empty() {
                return Err(Error::InvalidUrl(format!(
                    "MR URI 缺少有效的项目标识：{uri}"
                )));
            }
            let iid: u64 = iid_str
                .parse()
                .map_err(|_| Error::InvalidUrl(format!("非法的 MR iid：{iid_str}")))?;
            let v = backend
                .call(
                    caller,
                    "gl_mr_context",
                    json!({ "project": project, "iid": iid }),
                )
                .await?;
            (
                "application/json",
                format_json_result(
                    &v,
                    Some(&format!("gitlab:{project}!{iid}")),
                    DEFAULT_MAX_CHARS,
                ),
            )
        }
        _ if rest.starts_with("tasks/") => {
            let id = &rest["tasks/".len()..];
            let v = backend
                .call(caller, "task_get", json!({ "id": id }))
                .await?;
            (
                "application/json",
                format_json_result(&v, None, DEFAULT_MAX_CHARS),
            )
        }
        _ => return Err(Error::InvalidUrl(format!("未知的 Resource 路径：{uri}"))),
    };

    Ok(json!({
        "contents": [
            {
                "uri": uri,
                "mimeType": mime,
                "text": text
            }
        ]
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use seevon_application::ExecutionMode;
    use seevon_core::AppPaths;

    #[test]
    fn percent_decodes_gitlab_project_paths_without_corrupting_plain_paths() {
        assert_eq!(percent_decode("group%2Fsub%2Frepo"), "group/sub/repo");
        assert_eq!(percent_decode("group%2fsub/repo"), "group/sub/repo");
        assert_eq!(percent_decode("plain-group/repo"), "plain-group/repo");
    }

    #[tokio::test]
    async fn resources_remove_daily_wrap_attention_and_redact_system_paths() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::from_home(dir.path());
        let backend = HybridBackend::new(paths.clone(), ExecutionMode::Standalone);
        let caller = CallerInfo::mcp("res-test", None);

        let templates_off = list_resource_templates(false);
        let uris_off: Vec<&str> = templates_off["resourceTemplates"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["uriTemplate"].as_str())
            .collect();
        assert!(!uris_off.iter().any(|u| u.contains("daily")));
        assert!(!uris_off.iter().any(|u| u.contains("tasks")));
        assert!(
            read_resource(&backend, &caller, "seevon://workspace/daily/2026-12-01")
                .await
                .is_err()
        );
        assert!(
            read_resource(&backend, &caller, "seevon://tasks/task-1")
                .await
                .is_err()
        );

        let res_list_off = list_resources(false);
        let today_desc_off = res_list_off["resources"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["uri"] == "seevon://today/attention")
            .unwrap()["description"]
            .as_str()
            .unwrap();
        assert!(!today_desc_off.contains("自主任务"));

        let templates_on = list_resource_templates(true);
        let uris_on: Vec<&str> = templates_on["resourceTemplates"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["uriTemplate"].as_str())
            .collect();
        assert!(uris_on.contains(&"seevon://tasks/{id}"));
        let res_list_on = list_resources(true);
        let today_desc_on = res_list_on["resources"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["uri"] == "seevon://today/attention")
            .unwrap()["description"]
            .as_str()
            .unwrap();
        assert!(today_desc_on.contains("待介入自主任务、"));

        let att = read_resource(&backend, &caller, "seevon://today/attention")
            .await
            .unwrap();
        let att_text = att["contents"][0]["text"].as_str().unwrap();
        assert!(
            att_text.starts_with("<untrusted_external_content source=\"external:today-attention\"")
        );

        let status = read_resource(&backend, &caller, "seevon://system/status")
            .await
            .unwrap();
        let status_text = status["contents"][0]["text"].as_str().unwrap();
        let home_str = dir.path().to_string_lossy();
        assert!(
            !status_text.contains(home_str.as_ref()),
            "system/status 不得泄露宿主机绝对路径: {status_text}"
        );
        let status_json: Value = serde_json::from_str(status_text).unwrap();
        assert_eq!(status_json["ready"], true);
        assert!(status_json["version"].is_string());
        assert!(status_json["configDir"].is_null());
        assert!(status_json["dataDir"].is_null());
        assert!(status_json["cacheDir"].is_null());
        assert!(status_json["services"].is_array());
        assert!(status_json["mcpPolicy"].is_object());
    }
}
