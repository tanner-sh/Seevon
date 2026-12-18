//! DSH 的 desktop 与 acp 各有独立的用户补丁。只传递模型路由，认证仍由 DSH 管理。
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::Path;

use serde_json::{Value, json};
use url::Url;

use crate::adapter::{GatewayError, GatewayResult};

const API: &str = "@deepseek-ai/dsh-llm-deepseek-api-key";
const ACP: &str = "@deepseek-ai/dsh-acp";
const DEFAULT: &str = "@deepseek-ai/dsh-agent-default-model";

fn config_error() -> GatewayError {
    // YAML 解析错误可能包含配置原文。
    GatewayError::Other(
        "无法安全读取 DSH 模型设置，请检查 desktop 和 acp 的 cordis.patch.yml".into(),
    )
}

fn read_entries(path: &Path) -> GatewayResult<Vec<Value>> {
    let data = match fs::read(path) {
        Ok(data) => data,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(vec![]),
        Err(_) => return Err(config_error()),
    };
    serde_yaml_ng::from_slice::<Option<Vec<Value>>>(&data)
        .map(Option::unwrap_or_default)
        .map_err(|_| config_error())
}

fn desktop_patch(entries: &[Value]) -> GatewayResult<Option<Value>> {
    let config = |id: &str, name: &str| {
        entries
            .iter()
            .find(|e| e["id"] == id && e["name"] == name && e["disabled"] != true)
            .and_then(|e| e.get("config"))
    };
    let api = config("llm-deepseek", API).unwrap_or(&Value::Null);
    let base = api["baseURL"].as_str().filter(|s| !s.is_empty());
    let default = config("agent-default-model", DEFAULT);
    if default.is_some_and(|d| d["provider"].is_string() && d["provider"] != "deepseek-official") {
        return Ok(None);
    }
    let mut route = json!({});
    if let Some(base) = base {
        let url = Url::parse(base).map_err(|_| config_error())?;
        if !matches!(url.scheme(), "https" | "http")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(config_error());
        }

        route["baseURL"] = json!(base);
    }
    if let Some(models) = api.get("models") {
        let mut models = models.as_array().ok_or_else(config_error)?.clone();
        for model in &mut models {
            model
                .as_object_mut()
                .ok_or_else(config_error)?
                .retain(|key, value| match key.as_str() {
                    "id" | "name" | "systemPromptUpdate" | "toolUpdate" => value.is_string(),
                    "contextWindow" => value.is_u64(),
                    "inputModalities" => value
                        .as_array()
                        .is_some_and(|items| items.iter().all(Value::is_string)),
                    _ => false,
                });
        }
        route["models"] = Value::Array(models);
    }
    let mut patch = Vec::new();
    if route != json!({}) {
        patch.push(json!({"id":"llm-deepseek", "name":API, "config":route}));
    }
    if let Some(d) = default
        && d["provider"] == "deepseek-official"
        && let Some(model) = d["model"].as_str().filter(|s| !s.trim().is_empty())
    {
        // DSH 0.3 的 ACP 会话优先使用 acp.config.model，通用默认值不会覆盖它。
        let selection = json!({"provider":"deepseek-official", "model":model});
        for (id, name) in [("acp", ACP), ("agent-default-model", DEFAULT)] {
            patch.push(json!({"id":id, "name":name, "config":selection}));
        }
    }
    Ok((!patch.is_empty()).then_some(Value::Array(patch)))
}

pub(super) fn append_desktop_patch(
    profiles: &Path,
    tmp: &Path,
    args: &mut Vec<String>,
    has_dedicated_key: bool,
) -> GatewayResult<()> {
    // 不向桌面端的自定义地址转发 Seevon 专属密钥，也不改写自定义启动命令。
    if has_dedicated_key || args.as_slice() != ["--profile", "acp"] {
        return Ok(());
    }
    // 用户指定的 ACP 路由作为整体优先，避免混用两个服务的地址、模型和认证。
    for file in ["acp/cordis.yml", "acp/cordis.patch.yml"] {
        if read_entries(&profiles.join(file))?.iter().any(|e| {
            ((e["id"] == "acp" || e["name"] == ACP)
                && (e["config"].get("model").is_some() || e["config"].get("provider").is_some()))
                || e["id"] == "agent-default-model"
                || e["name"] == DEFAULT
                || e["id"].as_str().is_some_and(|id| id.starts_with("llm-"))
                || e["name"]
                    .as_str()
                    .is_some_and(|name| name.starts_with("@deepseek-ai/dsh-llm-"))
        }) {
            return Ok(());
        }
    }
    let entries = read_entries(&profiles.join("desktop/cordis.patch.yml"))?;
    let Some(patch) = desktop_patch(&entries)? else {
        return Ok(());
    };
    // 进程监督器提供每会话独占的目录并负责清理。JSON 是 YAML 的子集。
    let path = tmp.join("dsh-model.patch.yml");
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .open(&path)
        .and_then(|mut f| f.write_all(patch.to_string().as_bytes()))
        .map_err(|_| GatewayError::Other("无法写入 DSH 临时模型配置".into()))?;
    args.extend([
        "--patch".into(),
        path.to_str().ok_or_else(config_error)?.into(),
    ]);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use seevon_execution::ProcessGroupSupervisor;

    const DESKTOP: &str = r#"
- id: llm-deepseek
  name: '@deepseek-ai/dsh-llm-deepseek-api-key'
  config:
    baseURL: https://example.invalid/v1
    apiKey: omit
    models:
      - id: demo
        contextWindow: 8192
        inputModalities: [text, image]
        headers: {Authorization: omit}
- id: agent-default-model
  name: '@deepseek-ai/dsh-agent-default-model'
  config: {provider: deepseek-official, model: demo, other: omit}
- id: unrelated
  config: {enabled: true}
"#;

    #[test]
    fn inherits_only_model_settings_for_session_lifetime() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("desktop")).unwrap();
        fs::create_dir(root.join("acp")).unwrap();
        let desktop = root.join("desktop/cordis.patch.yml");
        fs::write(&desktop, DESKTOP).unwrap();
        fs::write(root.join("acp/cordis.patch.yml"), "# defaults\n[]").unwrap();
        let supervisor = ProcessGroupSupervisor::new(root, "test").unwrap();
        let mut args = vec!["--profile".into(), "acp".into()];
        append_desktop_patch(root, supervisor.external_tmpdir(), &mut args, false).unwrap();
        assert_eq!(args[2], "--patch");
        let path = Path::new(&args[3]);
        assert_eq!(
            read_entries(path).unwrap(),
            vec![
                json!({"id":"llm-deepseek","name":API,"config":{
                "baseURL":"https://example.invalid/v1",
                "models":[{"id":"demo","contextWindow":8192,"inputModalities":["text","image"]}]}}),
                json!({"id":"acp","name":"@deepseek-ai/dsh-acp",
                "config":{"provider":"deepseek-official","model":"demo"}}),
                json!({"id":"agent-default-model","name":DEFAULT,
                "config":{"provider":"deepseek-official","model":"demo"}}),
            ]
        );
        drop(supervisor);
        assert!(!path.exists());
        assert_eq!(fs::read_to_string(desktop).unwrap(), DESKTOP);
    }

    #[test]
    fn respects_explicit_acp_and_missing_desktop() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut args = vec!["--profile".into(), "acp".into()];
        append_desktop_patch(root, root, &mut args, false).unwrap();
        assert_eq!(args, ["--profile", "acp"]);
        fs::create_dir(root.join("desktop")).unwrap();
        fs::create_dir(root.join("acp")).unwrap();
        fs::write(root.join("desktop/cordis.patch.yml"), DESKTOP).unwrap();
        append_desktop_patch(root, root, &mut args, true).unwrap();
        assert_eq!(args, ["--profile", "acp"]);
        let mut custom = vec!["--profile".into(), "custom".into()];
        append_desktop_patch(root, root, &mut custom, false).unwrap();
        assert_eq!(custom, ["--profile", "custom"]);
        for entry in [
            "- id: llm-deepseek",
            "- id: agent-default-model",
            "- id: acp\n  config: {model: custom}",
            "- name: '@deepseek-ai/dsh-acp'\n  config: {provider: custom}",
        ] {
            fs::write(root.join("acp/cordis.patch.yml"), entry).unwrap();
            append_desktop_patch(root, root, &mut args, false).unwrap();
            assert_eq!(args, ["--profile", "acp"]);
        }
    }

    #[test]
    fn acp_inherits_model_even_without_custom_endpoint() {
        let entry = json!({"id":"agent-default-model","name":DEFAULT,
            "config":{"provider":"deepseek-official","model":"demo"}});
        let patch = desktop_patch(&[entry]).unwrap().unwrap();
        assert!(
            patch
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["id"] == "acp" && e["config"]["model"] == "demo")
        );
        assert!(desktop_patch(&[]).unwrap().is_none());
    }

    #[test]
    fn rejects_sensitive_urls_and_redacts_parse_errors() {
        for url in [
            "https://user:omit@example.invalid",
            "https://example.invalid/?key=omit",
        ] {
            let entries: Vec<Value> =
                serde_yaml_ng::from_str(&DESKTOP.replace("https://example.invalid/v1", url))
                    .unwrap();
            assert!(
                !desktop_patch(&entries)
                    .unwrap_err()
                    .to_string()
                    .contains("omit")
            );
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("invalid.yml");
        fs::write(&path, "- [omit").unwrap();
        assert!(
            !read_entries(&path)
                .unwrap_err()
                .to_string()
                .contains("omit")
        );
    }
}
