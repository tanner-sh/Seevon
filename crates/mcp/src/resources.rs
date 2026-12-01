//! MCP Resources 与 ResourceTemplates：将工作空间、连接器与任务映射为可寻址的只读上下文 URI（`seevon://...`）。

use seevon_application::{CallerInfo, HybridBackend};
use seevon_core::{Error, Result};
use serde_json::{Value, json};

use crate::guard::{DEFAULT_MAX_CHARS, format_json_result, truncate_output, wrap_untrusted};

pub fn list_resources() -> Value {
    json!({
        "resources": [
            {
                "uri": "seevon://today/attention",
                "name": "今天需要关注",
                "description": "实时聚合的待介入自主任务、逾期待办、未读动态、Jira 到期提醒与待审 GitLab MR",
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
                "description": "本机数据库规模、全文索引状态与连接器配置概览",
                "mimeType": "application/json"
            }
        ]
    })
}

pub fn list_resource_templates() -> Value {
    json!({
        "resourceTemplates": [
            {
                "uriTemplate": "seevon://workspace/doc/{id}",
                "name": "工作空间笔记或知识库文档",
                "description": "按文档 ID 读取 Markdown 正文与元数据",
                "mimeType": "text/markdown"
            },
            {
                "uriTemplate": "seevon://workspace/daily/{day}",
                "name": "指定日期日记",
                "description": "按 YYYY-MM-DD 读取当日日记内容",
                "mimeType": "text/markdown"
            },
            {
                "uriTemplate": "seevon://jira/issue/{key}",
                "name": "Jira 问题全链路上下文",
                "description": "读取指定单号（如 PROJ-123）的 Markdown 详情、相似历史问题、关联 Wiki 与代码",
                "mimeType": "application/json"
            },
            {
                "uriTemplate": "seevon://wiki/page/{id}",
                "name": "Confluence 页面 Markdown",
                "description": "按页面 ID 读取清洗后的 Confluence 页面 Markdown 内容",
                "mimeType": "text/markdown"
            },
            {
                "uriTemplate": "seevon://gitlab/mr/{project}/{iid}",
                "name": "GitLab 合并请求审查上下文",
                "description": "读取指定项目与 MR 编号（iid）的详情、变更 Diff 与关联 Jira 问题",
                "mimeType": "application/json"
            },
            {
                "uriTemplate": "seevon://tasks/{id}",
                "name": "自主任务详情",
                "description": "按任务 ID 读取 TaskSpec、状态与修订版本",
                "mimeType": "application/json"
            }
        ]
    })
}

pub async fn read_resource(backend: &HybridBackend, caller: &CallerInfo, uri: &str) -> Result<Value> {
    let rest = uri
        .strip_prefix("seevon://")
        .ok_or_else(|| Error::InvalidUrl(format!("不支持的 Resource URI：{uri}")))?;

    let (mime, text) = match rest {
        "today/attention" => {
            let v = backend.call(caller, "today_attention", json!({})).await?;
            ("application/json", format_json_result(&v, None, DEFAULT_MAX_CHARS))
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
            ("application/json", format_json_result(&Value::Array(active), None, DEFAULT_MAX_CHARS))
        }
        "system/status" => {
            let v = backend.call(caller, "doctor", json!({ "probeNetwork": false })).await?;
            ("application/json", format_json_result(&v, None, DEFAULT_MAX_CHARS))
        }
        _ if rest.starts_with("workspace/doc/") => {
            let id = &rest["workspace/doc/".len()..];
            let doc = backend.call(caller, "ws_doc", json!({ "id": id })).await?;
            if doc.is_null() {
                return Err(Error::Other(format!("文档不存在：{id}")));
            }
            let title = doc.get("title").and_then(Value::as_str).unwrap_or("");
            let content = doc.get("content").and_then(Value::as_str).unwrap_or("");
            ("text/markdown", truncate_output(format!("# {title}\n\n{content}"), DEFAULT_MAX_CHARS))
        }
        _ if rest.starts_with("workspace/daily/") => {
            let day = &rest["workspace/daily/".len()..];
            let doc = backend.call(caller, "ws_daily", json!({ "day": day })).await?;
            let content = doc.get("content").and_then(Value::as_str).unwrap_or("");
            ("text/markdown", truncate_output(format!("# 日记 {day}\n\n{content}"), DEFAULT_MAX_CHARS))
        }
        _ if rest.starts_with("jira/issue/") => {
            let key = &rest["jira/issue/".len()..];
            let v = backend.call(caller, "jira_issue_context", json!({ "key": key })).await?;
            ("application/json", format_json_result(&v, Some(&format!("jira:{key}")), DEFAULT_MAX_CHARS))
        }
        _ if rest.starts_with("wiki/page/") => {
            let page = &rest["wiki/page/".len()..];
            let v = backend
                .call(caller, "wiki_page", json!({ "page": page, "format": "markdown" }))
                .await?;
            let title = v.get("title").and_then(Value::as_str).unwrap_or("");
            let ver = v.get("version").and_then(Value::as_u64).unwrap_or(0);
            let md = v.get("markdown").and_then(Value::as_str).unwrap_or("");
            let body = truncate_output(format!("# {title} (v{ver})\n\n{md}"), DEFAULT_MAX_CHARS);
            ("text/markdown", wrap_untrusted(&format!("wiki:{page}"), &body))
        }
        _ if rest.starts_with("gitlab/mr/") => {
            let tail = &rest["gitlab/mr/".len()..];
            let (project, iid_str) = tail
                .rsplit_once('/')
                .ok_or_else(|| Error::InvalidUrl(format!("MR URI 格式应为 seevon://gitlab/mr/<project>/<iid>：{uri}")))?;
            let iid: u64 = iid_str
                .parse()
                .map_err(|_| Error::InvalidUrl(format!("非法的 MR iid：{iid_str}")))?;
            let v = backend
                .call(caller, "gl_mr_context", json!({ "project": project, "iid": iid }))
                .await?;
            (
                "application/json",
                format_json_result(&v, Some(&format!("gitlab:{project}!{iid}")), DEFAULT_MAX_CHARS),
            )
        }
        _ if rest.starts_with("tasks/") => {
            let id = &rest["tasks/".len()..];
            let v = backend.call(caller, "task_get", json!({ "id": id })).await?;
            ("application/json", format_json_result(&v, None, DEFAULT_MAX_CHARS))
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
