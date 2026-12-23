//! Shared host policy for one-shot tool approval. Only protocol fields are trusted
//! for classification. Display titles and free-form explanations grant nothing.
use crate::SessionOpenRequest;
use seevon_domain::{InteractionMode, PermissionMode};
use seevon_execution::SandboxPolicy;
use serde_json::Value;
use std::{
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
};

#[derive(Clone)]
pub(crate) struct ToolGate {
    root: PathBuf,
    read_only: bool,
    approved_commands: Arc<Vec<Vec<String>>>,
    modes: Arc<Mutex<(InteractionMode, PermissionMode)>>,
}

impl ToolGate {
    pub fn new(req: &SessionOpenRequest) -> Self {
        Self {
            root: req.workspace_root.clone(),
            read_only: req.read_only_workspace
                || req.restricted_paths
                || req.interaction_mode == InteractionMode::Plan,
            approved_commands: Arc::new(req.approved_commands.clone()),
            modes: Arc::new(Mutex::new((req.interaction_mode, req.permission_mode))),
        }
    }

    pub fn set_modes(&self, interaction: InteractionMode, permission: PermissionMode) {
        *self.modes.lock().unwrap() = (interaction, permission);
    }

    pub fn modes(&self) -> (InteractionMode, PermissionMode) {
        *self.modes.lock().unwrap()
    }

    pub fn allows(&self, tool: &str, input: &Value) -> bool {
        matches!(
            SandboxPolicy::available_os_sandbox_backend(),
            Some("macos-seatbelt" | "linux-bwrap")
        ) && self.in_scope(tool, input)
    }

    fn in_scope(&self, tool: &str, input: &Value) -> bool {
        let (interaction, mode) = self.modes();
        if mode == PermissionMode::Supervised {
            return false;
        }
        let read_only = self.read_only || interaction == InteractionMode::Plan;
        let raw = if let Some(raw) = input.get("rawInput") {
            if input.as_object().unwrap().keys().any(|key| {
                !matches!(
                    key.as_str(),
                    "toolCallId"
                        | "title"
                        | "kind"
                        | "status"
                        | "locations"
                        | "rawInput"
                        | "content"
                )
            }) {
                return false;
            }
            raw
        } else {
            input
        };
        let Some(args) = raw.as_object() else {
            return false;
        };
        // ACP locations are display hints only. Never infer the target from a title or location.
        if let Some(locations) = input.get("locations")
            && !locations.as_array().is_some_and(|list| {
                list.iter()
                    .all(|item| item["path"].as_str().is_some_and(|p| local(&self.root, p)))
            })
        {
            return false;
        }
        let mut target = false;
        for (key, value) in args {
            match key.as_str() {
                "path" | "filePath" | "file_path" | "directory" | "target_file" | "targetFile" => {
                    if target || !value.as_str().is_some_and(|p| local(&self.root, p)) {
                        return false;
                    }
                    target = true;
                }
                "cwd" | "workdir" => {
                    // Relative arguments are checked against the session root, never a different cwd.
                    if !value
                        .as_str()
                        .is_some_and(|p| p == "." || Path::new(p) == self.root)
                    {
                        return false;
                    }
                }
                "description" | "timeout" | "toolCallId" | "turnId" | "threadId" | "itemId"
                | "approvalId" | "callId" | "reason" => {}
                "kind"
                | "startedAtMs"
                | "environmentId"
                | "commandActions"
                | "proposedExecpolicyAmendment"
                | "availableDecisions"
                    if tool == "command_execution" => {}
                "run_in_background" | "dangerouslyDisableSandbox" | "escalated"
                    if value == false => {}
                "sandbox_permissions" if value == "use_default" => {}
                "command" if matches!(tool, "Bash" | "execute" | "command_execution") => {}
                "offset" | "limit" | "pages" if matches!(tool, "Read" | "read") => {}
                "pattern" | "query" | "glob" | "include"
                    if matches!(tool, "Glob" | "Grep" | "search") =>
                {
                    let Some(pattern) = value.as_str() else {
                        return false;
                    };
                    if pattern.starts_with(['/', '~'])
                        || pattern.contains("..")
                        || pattern.contains('\\')
                        || pattern.to_ascii_lowercase().contains(".env")
                    {
                        return false;
                    }
                }
                "output_mode" | "head_limit" | "-n" | "-i" | "type"
                    if matches!(tool, "Grep" | "search") => {}
                "content" | "old_string" | "new_string" | "replace_all"
                    if matches!(tool, "Write" | "Edit" | "edit") => {}
                _ => return false,
            }
        }
        match tool {
            "Read" | "read" => target,
            "Glob" | "Grep" | "search" => raw["pattern"].is_string() || raw["query"].is_string(),
            "Write" | "Edit" | "edit" => !read_only && target,
            "Bash" | "execute" | "command_execution" => {
                mode == PermissionMode::Auto
                    && !target
                    && safe_command(
                        &self.root,
                        &raw["command"],
                        read_only,
                        &self.approved_commands,
                    )
            }
            _ => false,
        }
    }
}

// Check each existing component, including symlinks in parents of new files.
// Hidden files and credential-like paths are never eligible for auto-approval.
fn local(root: &Path, value: &str) -> bool {
    if value.trim().is_empty() || value.contains(['\0', '\\', '\n', '\r']) {
        return false;
    }
    let path = Path::new(value);
    let Ok(base) = root.canonicalize() else {
        return false;
    };
    let rel = if path.is_absolute() {
        let Ok(p) = path
            .strip_prefix(root)
            .or_else(|_| path.strip_prefix(&base))
        else {
            return false;
        };
        p
    } else {
        path
    };
    let mut cursor = base;
    for part in rel.components() {
        let name = match part {
            Component::CurDir => continue,
            Component::Normal(n) => n,
            _ => return false,
        };
        let lower = name.to_string_lossy().to_ascii_lowercase();
        if lower.contains(['*', '?', '[', ']', '{', '}'])
            || lower.starts_with('.')
            || lower.starts_with('~')
            || lower.contains("credential")
            || lower.contains("secret")
            || lower.starts_with("id_rsa")
            || lower.starts_with("id_ed25519")
            || lower.ends_with(".pem")
            || lower.ends_with(".key")
            || lower.ends_with(".p12")
            || lower.ends_with(".pfx")
        {
            return false;
        }
        cursor.push(name);
        match cursor.symlink_metadata() {
            Ok(meta) if meta.is_symlink() => return false,
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return false,
            _ => {}
        }
    }
    true
}

fn safe_command(root: &Path, cmd: &Value, read_only: bool, approved: &[Vec<String>]) -> bool {
    let words: Vec<&str> = match cmd {
        Value::String(s) if s.len() <= 2048 && !s.contains(['\n', '\r']) => {
            s.split_ascii_whitespace().collect()
        }
        Value::Array(args) => match args.iter().map(Value::as_str).collect::<Option<Vec<_>>>() {
            Some(v) => v,
            None => return false,
        },
        _ => return false,
    };
    if words.len() > 32
        || words
            .iter()
            .any(|s| s.is_empty() || !s.chars().all(|c| c.is_alphanumeric() || "_-./".contains(c)))
    {
        return false;
    }
    let approved_build = !read_only
        && approved
            .iter()
            .any(|argv| argv.as_slice() == words.as_slice());
    match words.as_slice() {
        ["pwd"]
        | ["git", "status"]
        | ["git", "status", "--short"]
        | ["git", "rev-parse", "HEAD"] => true,
        ["ls", args @ ..] => args
            .iter()
            .all(|s| matches!(*s, "-l" | "-1") || (!s.starts_with('-') && local(root, s))),
        ["cat" | "head" | "tail", args @ ..] => {
            !args.is_empty() && args.iter().all(|s| !s.starts_with('-') && local(root, s))
        }
        ["rg" | "grep", args @ ..] => {
            !args.is_empty()
                && args.iter().all(|s| {
                    matches!(*s, "-n" | "-i" | "-l" | "--files" | "-F" | "-r")
                        || (!s.starts_with('-') && local(root, s))
                })
        }
        ["cargo", "build" | "check" | "test", opts @ ..] => {
            approved_build
                && opts.iter().all(|s| {
                    matches!(
                        *s,
                        "--locked"
                            | "--offline"
                            | "--quiet"
                            | "-q"
                            | "--workspace"
                            | "--all-targets"
                    )
                })
        }
        ["npm", "test"]
        | ["npm", "run", "build" | "test" | "typecheck" | "lint"]
        | ["go", "test", "./..."]
        | ["pytest"] => approved_build,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn make_gate(root: &Path, read_only: bool) -> ToolGate {
        ToolGate {
            root: root.to_owned(),
            read_only,
            approved_commands: Arc::new(vec![
                vec!["npm".into(), "run".into(), "typecheck".into()],
                vec!["cargo".into(), "test".into(), "--locked".into()],
            ]),
            modes: Arc::new(Mutex::new((InteractionMode::Build, PermissionMode::Auto))),
        }
    }

    #[test]
    fn isolated_actions_follow_live_mode_and_read_only_ceiling() {
        let tmp = tempfile::tempdir().unwrap();
        let gate = make_gate(tmp.path(), false);
        let reader = gate.clone();
        let edit = json!({"file_path":"src/lib.rs"});
        assert!(!gate.in_scope("Bash", &json!({"command":"npm test"})));
        assert!(!gate.in_scope(
            "execute",
            &json!({"rawInput":{"command":"cargo test --locked","cwd":"sub"}})
        ));
        assert!(!gate.in_scope("edit", &json!({"locations":[{"path":"src/lib.rs"}]})));
        assert!(!gate.in_scope(
            "edit",
            &json!({"rawInput":{"file_path":"src/lib.rs","changes":[]}})
        ));
        let search = json!({"rawInput":{"pattern":"lookup","path":"src"}});
        assert!(reader.in_scope("search", &search));
        assert!(reader.in_scope("Edit", &edit));
        assert!(reader.in_scope(
            "execute",
            &json!({"rawInput":{"command":"npm run typecheck"}})
        ));
        assert!(reader.in_scope(
            "command_execution",
            &json!({
                "kind": "command",
                "startedAtMs": 1700000000000_i64,
                "environmentId": "local",
                "command": ["cargo", "test", "--locked"],
                "commandActions": [{"type": "unknown"}],
                "proposedExecpolicyAmendment": ["cargo"],
                "availableDecisions": ["accept", "cancel"]
            })
        ));
        assert!(reader.in_scope(
            "command_execution",
            &json!({"command":["cargo","test","--locked"]})
        ));
        gate.set_modes(InteractionMode::Build, PermissionMode::AutoEdit);
        assert!(!reader.in_scope("Bash", &json!({"command":"npm test"})));
        assert!(reader.in_scope("Write", &edit));
        gate.set_modes(InteractionMode::Plan, PermissionMode::Auto);
        assert!(!reader.in_scope("Write", &edit));
        assert!(!reader.in_scope("execute", &json!({"command":"cargo build"})));
        assert!(reader.in_scope("execute", &json!({"command":"cat src/lib.rs"})));
        gate.set_modes(InteractionMode::Build, PermissionMode::Supervised);
        assert!(!reader.in_scope("Read", &edit));
        assert!(!reader.in_scope("search", &search));
        assert!(!reader.in_scope("edit", &edit));
        let research = make_gate(tmp.path(), true);
        research.set_modes(InteractionMode::Build, PermissionMode::Auto);
        assert!(!research.in_scope("edit", &edit));
        assert!(research.in_scope("Read", &edit));
        assert!(!research.in_scope("Bash", &json!({"command":"cargo test"})));
    }

    #[test]
    fn never_grant_unknown_external_destructive_or_escalated_actions() {
        let tmp = tempfile::tempdir().unwrap();
        let gate = make_gate(tmp.path(), false);
        for command in [
            "git push",
            "npm publish",
            "npm run release",
            "git reset --hard",
            "rm src/lib.rs",
            "npm test; pwd",
            "cargo test\nls",
            "npm test && pwd",
            "cat ../other",
            "cat .env",
            "rg -n q /",
            "cat ~/.ssh/id_rsa",
            "curl example.invalid",
            "npm test > output",
            "bash -c pwd",
            "git status --upload-pack=x",
            "ls -la",
            "ls *",
        ] {
            assert!(
                !gate.in_scope("execute", &json!({"command":command})),
                "{command}"
            );
        }
        for input in [
            json!({"command":"npm test","cwd":"../outside"}),
            json!({"command":"npm test","additionalPermissions":{"network":true}}),
            json!({"command":"npm test","sandbox_permissions":"require_escalated"}),
            json!({"title":"pwd"}),
            json!({"command":["cargo","test",42]}),
        ] {
            assert!(!gate.in_scope("command_execution", &input));
        }
        assert!(!gate.in_scope("delete", &json!({"path":"src/lib.rs"})));
        assert!(!gate.in_scope("fetch", &json!({"url":"https://example.invalid"})));
        assert!(!gate.in_scope(
            "edit",
            &json!({"locations":[{"path":"src/lib.rs"},{"path":"../outside"}]})
        ));
        assert!(!gate.in_scope(
            "read",
            &json!({"rawInput":{"file_path":"credentials.json"}})
        ));
        assert!(!gate.in_scope("edit", &json!({"file_path":".git/config"})));
        assert!(!gate.in_scope(
            "edit",
            &json!({"file_path":"src/lib.rs","command":"publish"})
        ));
        #[cfg(unix)]
        {
            let other = tempfile::tempdir().unwrap();
            std::os::unix::fs::symlink(other.path(), tmp.path().join("linked")).unwrap();
            assert!(!gate.in_scope("Write", &json!({"file_path":"linked/nested/new"})));
        }
    }
}
