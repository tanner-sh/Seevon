//! Explicit GitLab v4 operations shared by the CLI and MCP.
use std::collections::VecDeque;

use reqwest::{Method, Response};
use seevon_core::{Error, Result, http::check};
use serde_json::{Map, Value, json};

use crate::GitlabClient;

#[derive(Clone, Copy)]
enum Output {
    Json,
    Page,
    LocalPage,
    Text,
    Empty,
}

#[derive(Clone, Copy)]
enum ValueType {
    String,
    Integer,
    Boolean,
    Ids,
    Files,
}

#[derive(Clone, Copy)]
struct Field {
    name: &'static str,
    kind: ValueType,
    required: bool,
}

mod catalog;
use catalog::string;
pub use catalog::{READ_OPERATIONS, WRITE_OPERATIONS};

pub struct Operation {
    pub name: &'static str,
    pub description: &'static str,
    method: Method,
    path: &'static str,
    fields: &'static [Field],
    output: Output,
}

fn bad(message: impl Into<String>) -> Error {
    Error::Other(message.into())
}

pub fn find_operation(name: &str, write: bool) -> Result<&'static Operation> {
    let operations = if write {
        WRITE_OPERATIONS
    } else {
        READ_OPERATIONS
    };
    operations
        .iter()
        .find(|op| op.name == name)
        .ok_or_else(|| bad(format!("未知的 GitLab 操作：{name}")))
}

fn optional_scope(name: &str) -> bool {
    matches!(
        name,
        "merge_requests"
            | "issues"
            | "search"
            | "snippets"
            | "snippet"
            | "snippet_raw"
            | "snippet_file"
            | "snippet_create"
            | "snippet_update"
    )
}

impl Operation {
    fn fields(&self) -> impl Iterator<Item = Field> + '_ {
        let extra = match self.name {
            "issue_update" => Some(string("state_event")),
            _ => None,
        };
        self.fields.iter().copied().chain(extra)
    }

    /// Names the user can pass, including variables expanded as single URL segments.
    pub fn parameters(&self) -> Value {
        let mut properties = Map::new();
        let mut required = Vec::new();
        for part in self
            .path
            .split('/')
            .filter_map(|part| part.strip_prefix(':'))
        {
            let numeric = part == "iid" || (part.ends_with("_id") && part != "label_id");
            properties.insert(part.into(), if numeric { json!({"type":"integer","minimum":1}) } else {
                json!({"anyOf":[{"type":"string","minLength":1},{"type":"integer","minimum":1}]})
            });
            required.push(part);
        }
        if optional_scope(self.name) {
            properties.insert(
                "project".into(),
                json!({"anyOf":[{"type":"string"},{"type":"integer"}]}),
            );
        }
        if self.name == "search" {
            properties.insert(
                "group".into(),
                json!({"anyOf":[{"type":"string"},{"type":"integer"}]}),
            );
        }
        for field in self.fields() {
            let schema = match field.kind {
                ValueType::String
                    if self.name == "snippet_create" && field.name == "visibility" =>
                {
                    json!({"type":"string","enum":["private","internal","public"],"default":"private","description":"Defaults to private"})
                }
                ValueType::String => json!({"type":"string"}),
                ValueType::Integer => json!({"type":"integer","minimum":0}),
                ValueType::Boolean => json!({"type":"boolean"}),
                ValueType::Ids => json!({"type":"array","items":{"type":"integer","minimum":0}}),
                ValueType::Files => {
                    json!({"type":"array","minItems":1,"items":{"type":"object","properties":{
                    "action":{"enum":["create","update","delete","move"]},
                    "file_path":{"type":"string"},"previous_path":{"type":"string"},"content":{"type":"string"}
                },"additionalProperties":false}})
                }
            };
            properties.insert(field.name.into(), schema);
            if field.required || (self.name == "issue_create" && field.name == "title") {
                required.push(field.name);
            }
        }
        match self.output {
            Output::Page | Output::LocalPage => {
                properties.insert(
                    "page".into(),
                    json!({"type":"integer","minimum":1,"default":1}),
                );
                properties.insert(
                    "per_page".into(),
                    json!({"type":"integer","minimum":1,"maximum":100,"default":30}),
                );
            }
            Output::Text => {
                properties.insert(
                    "max_bytes".into(),
                    json!({"type":"integer","minimum":1,"maximum":524288,"default":16384}),
                );
            }
            _ => (),
        }
        json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
    }

    pub fn resource(&self, args: &Value) -> String {
        [
            "project",
            "group",
            "iid",
            "job_id",
            "pipeline_id",
            "label_id",
            "milestone_id",
            "file_path",
            "slug",
            "snippet_id",
        ]
        .iter()
        .filter_map(|key| args.get(key).and_then(|value| segment(value, key).ok()))
        .collect::<Vec<_>>()
        .join("/")
    }
}

fn segment(value: &Value, name: &str) -> Result<String> {
    if let Some(number) = value.as_u64().filter(|n| *n > 0) {
        return Ok(number.to_string());
    }
    if name != "iid"
        && (!name.ends_with("_id") || name == "label_id")
        && let Some(value) = value.as_str()
        && !value.trim().is_empty()
        && !matches!(value, "." | "..")
        && !value.chars().any(char::is_control)
    {
        return Ok(value.to_string());
    }
    Err(bad(format!("无效的 GitLab 路径参数：{name}")))
}

fn bounded_number(args: &Map<String, Value>, name: &str, default: u64, max: u64) -> Result<u64> {
    match args.get(name) {
        None => Ok(default),
        Some(value) => value
            .as_u64()
            .filter(|n| (1..=max).contains(n))
            .ok_or_else(|| bad(format!("{name} 必须在 1 到 {max} 之间"))),
    }
}

fn valid_value(field: Field, value: &Value) -> bool {
    match field.kind {
        ValueType::String => value
            .as_str()
            .is_some_and(|s| !field.required || field.name == "content" || !s.trim().is_empty()),
        ValueType::Integer => value.is_u64(),
        ValueType::Boolean => value.is_boolean(),
        ValueType::Ids => value.as_array().is_some_and(|ids| {
            ids.as_slice() == [json!(0)]
                || ids.iter().all(|id| id.as_u64().is_some_and(|id| id > 0))
        }),
        ValueType::Files => value.as_array().is_some_and(|files| {
            !files.is_empty()
                && files.iter().all(|f| {
                    f.as_object().is_some_and(|fields| {
                        !fields.is_empty()
                            && fields.iter().all(|(key, value)| {
                                matches!(
                                    key.as_str(),
                                    "file_path" | "previous_path" | "content" | "action"
                                ) && value.is_string()
                            })
                    })
                })
        }),
    }
}

impl GitlabClient {
    pub async fn management(&self, operation: &Operation, arguments: &Value) -> Result<Value> {
        let args = arguments
            .as_object()
            .ok_or_else(|| bad("GitLab 操作参数必须是 JSON 对象"))?;
        let schema = operation.parameters();
        for name in args.keys() {
            if schema["properties"].get(name).is_none() {
                return Err(bad(format!("{} 不支持参数 {name}", operation.name)));
            }
        }
        let mut path = Vec::new();
        if optional_scope(operation.name) {
            match (args.get("project"), args.get("group")) {
                (Some(_), Some(_)) => return Err(bad("project 和 group 只能指定一个")),
                (Some(project), None) => {
                    path.extend(["projects".into(), segment(project, "project")?])
                }
                (None, Some(group)) => path.extend(["groups".into(), segment(group, "group")?]),
                _ => (),
            }
        }
        for part in operation.path.split('/') {
            path.push(if let Some(name) = part.strip_prefix(':') {
                segment(
                    args.get(name)
                        .ok_or_else(|| bad(format!("缺少必填参数：{name}")))?,
                    name,
                )?
            } else {
                part.into()
            });
        }

        let mut fields = Map::new();
        for mut field in operation.fields() {
            field.required |= operation.name == "issue_create" && field.name == "title";
            match args.get(field.name) {
                Some(value) if valid_value(field, value) => {
                    fields.insert(field.name.into(), value.clone());
                }
                Some(_) => return Err(bad(format!("无效的 GitLab 参数：{}", field.name))),
                None if field.required => return Err(bad(format!("缺少必填参数：{}", field.name))),
                None => (),
            }
        }
        if operation.method == Method::PUT && fields.is_empty() && operation.name != "mr_rebase" {
            return Err(bad("至少需要指定一个要修改的字段"));
        }
        if operation.name == "projects" && !fields.contains_key("membership") {
            fields.insert("membership".into(), json!(true));
        }
        if operation.name == "issues" {
            fields.entry("scope").or_insert(json!("all"));
        }
        if operation.name == "snippet_create" {
            fields.entry("visibility").or_insert(json!("private"));
        }
        if operation.name == "merge_requests" {
            let scope = fields.get("scope").and_then(Value::as_str).unwrap_or(
                if args.contains_key("project") || fields.contains_key("reviewer_id") {
                    "all"
                } else {
                    "reviewer"
                },
            );
            match scope {
                "authored" | "created_by_me" => {
                    fields.insert("scope".into(), json!("created_by_me"))
                }
                "assigned" | "assigned_to_me" => {
                    fields.insert("scope".into(), json!("assigned_to_me"))
                }
                "all" => fields.insert("scope".into(), json!("all")),
                "reviewer" => {
                    let id = self.current_user().await?.id;
                    fields.insert("scope".into(), json!("all"));
                    fields.insert("reviewer_id".into(), json!(id))
                }
                _ => return Err(bad("scope 必须是 reviewer、authored、assigned 或 all")),
            };
            fields.entry("state").or_insert(json!("opened"));
            fields.insert("order_by".into(), json!("updated_at"));
        }
        let page = bounded_number(args, "page", 1, u32::MAX.into())?;
        let per_page = bounded_number(args, "per_page", 30, 100)?;
        let max_bytes = bounded_number(args, "max_bytes", 16384, 524288)? as usize;
        if matches!(operation.output, Output::Page) {
            fields.insert("page".into(), json!(page));
            fields.insert("per_page".into(), json!(per_page));
        }
        let path: Vec<&str> = path.iter().map(String::as_str).collect();
        let mut request = self.request(operation.method.clone(), &path)?;
        if operation.method == Method::GET {
            request = request.query(&fields);
        } else if !fields.is_empty() {
            request = request.json(&fields);
        }
        if matches!(operation.output, Output::Text) {
            let ranged = request
                .try_clone()
                .ok_or_else(|| bad("无法复制日志请求"))?
                .header("Range", format!("bytes=-{max_bytes}"))
                .header("Accept-Encoding", "identity")
                .send()
                .await?;
            match ranged.status().as_u16() {
                206 => {
                    if let Some((start, total)) = ranged
                        .headers()
                        .get("Content-Range")
                        .and_then(|v| v.to_str().ok())
                        .and_then(|v| tail_range(v, max_bytes))
                    {
                        return read_tail(ranged, max_bytes, start, Some(total)).await;
                    }
                }
                400 | 416 => (),
                _ => return read_tail(check(ranged).await?, max_bytes, 0, None).await,
            }
        }
        let response = check(request.send().await?).await?;
        let mut result = match operation.output {
            Output::Page => read_page(response, page, per_page).await,
            Output::LocalPage => {
                let items: Vec<Value> = response.json().await?;
                let total = items.len() as u64;
                let start = ((page - 1) * per_page).min(total);
                let next = (start + per_page < total).then_some(page + 1);
                let items: Vec<_> = items
                    .into_iter()
                    .skip(start as usize)
                    .take(per_page as usize)
                    .collect();
                Ok(
                    json!({"items":items,"page":page,"perPage":per_page,"nextPage":next,"total":total}),
                )
            }
            Output::Text => read_tail(response, max_bytes, 0, None).await,
            Output::Empty => Ok(json!({"ok":true})),
            Output::Json => Ok(response.json().await?),
        }?;
        project_management_result(
            operation.name,
            fields.get("scope").and_then(Value::as_str),
            &mut result,
        );
        Ok(result)
    }
}

const GROUP_FIELDS: &[&str] = &[
    "id",
    "name",
    "path",
    "full_name",
    "full_path",
    "description",
    "visibility",
    "web_url",
    "avatar_url",
    "parent_id",
    "created_at",
];
const PROJECT_FIELDS: &[&str] = &[
    "id",
    "name",
    "name_with_namespace",
    "path",
    "path_with_namespace",
    "description",
    "visibility",
    "web_url",
    "avatar_url",
    "default_branch",
    "created_at",
    "last_activity_at",
    "archived",
    "ssh_url_to_repo",
    "http_url_to_repo",
    "tag_list",
    "topics",
];

fn retain_fields(value: &mut Value, fields: &[&str]) {
    if let Some(object) = value.as_object_mut() {
        object.retain(|key, _| fields.contains(&key.as_str()));
    } else {
        *value = Value::Null;
    }
}

fn project_management_result(operation: &str, search_scope: Option<&str>, result: &mut Value) {
    let fields = match (operation, search_scope) {
        ("group", _) => {
            if let Some(group) = result.as_object_mut() {
                group.retain(|key, value| {
                    if matches!(key.as_str(), "projects" | "shared_projects")
                        && let Some(projects) = value.as_array_mut()
                    {
                        for project in projects {
                            retain_fields(project, PROJECT_FIELDS);
                        }
                        return true;
                    }
                    GROUP_FIELDS.contains(&key.as_str())
                });
            } else {
                *result = Value::Null;
            }
            return;
        }
        ("groups", _) | ("search", Some("groups")) => GROUP_FIELDS,
        ("projects", _) | ("search", Some("projects")) => PROJECT_FIELDS,
        _ => return,
    };
    if let Some(items) = result.get_mut("items").and_then(Value::as_array_mut) {
        for item in items {
            retain_fields(item, fields);
        }
    }
}

async fn read_page(response: Response, page: u64, per_page: u64) -> Result<Value> {
    let headers = response.headers();
    let total = headers
        .get("x-total")
        .and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
    let next_header = headers.get("x-next-page").and_then(|v| v.to_str().ok());
    let next_link = headers
        .get("link")
        .and_then(|v| v.to_str().ok())
        .map(|links| {
            links
                .split(',')
                .find(|link| link.split(';').any(|part| part.trim() == "rel=\"next\""))
                .and_then(|link| link.split_once('<')?.1.split_once('>'))
                .and_then(|(url, _)| response.url().join(url).ok())
                .and_then(|url| {
                    url.query_pairs()
                        .find(|(key, _)| key == "page")?
                        .1
                        .parse::<u64>()
                        .ok()
                })
        });
    let reported_next = next_header.map(|v| v.parse::<u64>().ok()).or(next_link);
    let items: Vec<Value> = response.json().await?;
    let next =
        reported_next.unwrap_or_else(|| (items.len() as u64 == per_page).then_some(page + 1));
    Ok(
        json!({"items":items,"page":page,"perPage":per_page,"nextPage":next.filter(|n| *n > page),"total":total}),
    )
}

fn tail_range(header: &str, limit: usize) -> Option<(usize, usize)> {
    let (bounds, total) = header.strip_prefix("bytes ")?.split_once('/')?;
    let (start, end) = bounds.split_once('-')?;
    let total = total.parse::<usize>().ok()?;
    let start = start.parse::<usize>().ok()?;
    (end.parse::<usize>().ok()?.checked_add(1)? == total && start == total.saturating_sub(limit))
        .then_some((start, total))
}

#[test]
fn range_must_cover_the_requested_tail() {
    assert_eq!(tail_range("bytes 92-99/100", 8), Some((92, 100)));
    assert_eq!(tail_range("bytes 0-7/100", 8), None);
    assert_eq!(tail_range("bytes 99-99/100", 8), None);
}

async fn read_tail(
    mut response: Response,
    limit: usize,
    offset: usize,
    expected: Option<usize>,
) -> Result<Value> {
    let mut tail = VecDeque::new();
    let mut total = offset;
    while let Some(chunk) = response.chunk().await? {
        total = total
            .checked_add(chunk.len())
            .ok_or_else(|| bad("日志长度异常"))?;
        if chunk.len() >= limit {
            tail.clear();
            tail.extend(&chunk[chunk.len() - limit..]);
        } else {
            let discard = (tail.len() + chunk.len()).saturating_sub(limit);
            tail.drain(..discard);
            tail.extend(&chunk);
        }
    }
    if expected.is_some_and(|n| n != total) {
        return Err(bad("日志响应长度不匹配"));
    }
    let bytes = tail.make_contiguous();
    let bytes = if total > limit {
        let start = bytes
            .iter()
            .position(|byte| byte & 0b1100_0000 != 0b1000_0000)
            .unwrap_or(bytes.len());
        &bytes[start..]
    } else {
        bytes
    };
    Ok(json!({"text":String::from_utf8_lossy(bytes),"truncated":total > limit,"bytes":total}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn group_projects_and_project_lists_only_return_selected_fields() {
        let (client, server) = fixture(
            r#"{"id":7,"name":"Group","runners_token":"fixture-group","projects":[{"id":3,"name":"Repo","runners_token":"fixture-project","import_url":"fixture-url"}]}"#, ""
        ).await;
        let group = client
            .management(find_operation("group", false).unwrap(), &json!({"group":7}))
            .await
            .unwrap();
        assert_eq!(
            group,
            json!({"id":7,"name":"Group","projects":[{"id":3,"name":"Repo"}]})
        );
        server.await.unwrap();

        let (client, server) =
            fixture(r#"[{"id":3,"name":"Repo","import_url":"fixture-url"}]"#, "").await;
        let projects = client
            .management(find_operation("projects", false).unwrap(), &json!({}))
            .await
            .unwrap();
        assert_eq!(projects["items"], json!([{"id":3,"name":"Repo"}]));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn project_snippets_default_to_private() {
        let (client, server) = fixture(r#"{"id":3}"#, "").await;
        client.management(find_operation("snippet_create", true).unwrap(), &json!({
            "project":7,"title":"Example","files":[{"file_path":"example.txt","content":"example"}]
        })).await.unwrap();
        let (request, body) = server.await.unwrap();
        assert!(request.starts_with("POST /api/v4/projects/7/snippets "));
        assert_eq!(
            serde_json::from_str::<Value>(&body).unwrap()["visibility"],
            "private"
        );
    }

    async fn fixture(
        body: &'static str,
        headers: &'static str,
    ) -> (GitlabClient, tokio::task::JoinHandle<(String, String)>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = GitlabClient::new(
            reqwest::Client::new(),
            format!("http://{}", listener.local_addr().unwrap()),
            "test-token",
        );
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(socket);
            let mut head = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                head.push_str(&line);
            }
            let mut request_body = vec![0; length];
            stream.read_exact(&mut request_body).await.unwrap();
            let status = if headers.contains("Content-Range:") {
                "206 Partial Content"
            } else {
                "200 OK"
            };
            let response = format!(
                "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len(),
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            (head, String::from_utf8(request_body).unwrap())
        });
        (client, server)
    }

    #[tokio::test]
    async fn issue_pages_use_server_continuation_and_encode_project_path() {
        let (client, server) = fixture(r#"[{"iid":9}]"#, "X-Next-Page: 4\r\nX-Total: 14\r\n").await;
        let operation = find_operation("issues", false).unwrap();
        let page = client
            .management(
                operation,
                &json!({"project":"group/sub/repo","state":"opened","page":3,"per_page":5}),
            )
            .await
            .unwrap();

        let (head, _) = server.await.unwrap();
        let request = head.lines().next().unwrap();
        assert!(request.starts_with("GET /api/v4/projects/group%2Fsub%2Frepo/issues?"));
        assert!(request.contains("state=opened"));
        assert!(request.contains("page=3"));
        assert!(request.contains("per_page=5"));
        assert!(
            head.to_ascii_lowercase()
                .contains("private-token: test-token")
        );
        assert_eq!(
            page,
            json!({"items":[{"iid":9}],"page":3,"perPage":5,"nextPage":4,"total":14})
        );
    }

    #[tokio::test]
    async fn file_update_preserves_the_commit_guard_and_never_accepts_arbitrary_routes() {
        let (client, server) = fixture(r#"{"file_path":"a/b.rs"}"#, "").await;
        let operation = find_operation("file_update", true).unwrap();
        assert!(find_operation("file_update", false).is_err());
        assert!(find_operation("mr_merge", true).is_err());
        assert!(
            client
                .management(operation, &json!({"project":"..","file_path":"a/b.rs"}))
                .await
                .is_err()
        );
        let result = client
            .management(
                operation,
                &json!({
                    "project":"group/repo","file_path":"a/b.rs","branch":"feature/a",
                    "content":"","commit_message":"empty file","last_commit_id":"abc",
                }),
            )
            .await
            .unwrap();
        assert_eq!(result["file_path"], "a/b.rs");

        let (head, sent) = server.await.unwrap();
        assert!(head.starts_with("PUT /api/v4/projects/group%2Frepo/repository/files/a%2Fb.rs "));
        assert_eq!(
            serde_json::from_str::<Value>(&sent).unwrap(),
            json!({
                "branch":"feature/a","content":"","commit_message":"empty file","last_commit_id":"abc"
            })
        );
    }

    #[tokio::test]
    async fn trace_range_preserves_total_bytes() {
        let (client, server) = fixture("tail", "Content-Range: bytes 96-99/100\r\n").await;
        let result = client
            .management(
                find_operation("job_trace", false).unwrap(),
                &json!({"project":7,"job_id":2,"max_bytes":4}),
            )
            .await
            .unwrap();
        let (head, _) = server.await.unwrap();
        assert!(head.to_lowercase().contains("range: bytes=-4"));
        assert_eq!(result, json!({"text":"tail","truncated":true,"bytes":100}));
    }

    #[tokio::test]
    async fn job_trace_returns_a_utf8_tail() {
        let (client, server) = fixture("start\n中\nerror\n", "Content-Type: text/plain\r\n").await;
        let result = client
            .management(
                find_operation("job_trace", false).unwrap(),
                &json!({"project":7,"job_id":2,"max_bytes":8}),
            )
            .await
            .unwrap();
        let (head, _) = server.await.unwrap();
        assert!(head.starts_with("GET /api/v4/projects/7/jobs/2/trace "));
        assert_eq!(
            result,
            json!({"text":"\nerror\n","truncated":true,"bytes":16})
        );
    }

    #[tokio::test]
    async fn wiki_pages_are_sliced_when_the_server_lists_every_page_at_once() {
        let (client, server) = fixture(r#"[{"slug":"a"},{"slug":"b"},{"slug":"c"}]"#, "").await;
        let operation = find_operation("wikis", false).unwrap();
        let page = client
            .management(operation, &json!({"project":7,"page":2,"per_page":1}))
            .await
            .unwrap();
        let (head, _) = server.await.unwrap();
        assert!(head.starts_with("GET /api/v4/projects/7/wikis "));
        assert_eq!(
            page,
            json!({"items":[{"slug":"b"}],"page":2,"perPage":1,"nextPage":3,"total":3})
        );
    }
}
