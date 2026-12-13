//! 流式事件与日志敏感凭据自动脱敏器（PRD §7.4 / §15）。

use std::sync::RwLock;

#[derive(Default)]
pub struct SecretRedactor {
    known_secrets: RwLock<Vec<String>>,
}

impl SecretRedactor {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_secret(secret: Option<&str>) -> Self {
        let r = Self::new();
        if let Some(s) = secret {
            r.register(s);
        }
        r
    }

    pub fn register(&self, secret: &str) {
        let trimmed = secret.trim();
        if trimmed.len() >= 8 {
            let mut guard = self.known_secrets.write().unwrap();
            if !guard.iter().any(|x| x == trimmed) {
                guard.push(trimmed.to_string());
            }
        }
    }

    pub fn redact(&self, input: &str) -> String {
        if input.is_empty() {
            return String::new();
        }
        let mut out = input.to_string();
        for secret in self.known_secrets.read().unwrap().iter() {
            if out.contains(secret) {
                out = out.replace(secret, "[REDACTED]");
            }
        }
        redact_common_token_patterns(&out)
    }
}

pub fn redact_common_token_patterns(input: &str) -> String {
    const PREFIXES: &[&str] = &[
        "sk-ant-", "sk-proj-", "sk-", "AIza", "glpat-", "ghp_", "xoxb-",
    ];
    let mut result = input.to_string();
    for prefix in PREFIXES {
        let mut start_search = 0;
        while let Some(rel_idx) = result[start_search..].find(prefix) {
            let abs_idx = start_search + rel_idx;
            let rest = &result[abs_idx + prefix.len()..];
            let token_tail_len = rest
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_')
                .count();
            if token_tail_len >= 12 {
                let end_idx = abs_idx + prefix.len() + token_tail_len;
                let replacement = format!("{prefix}[REDACTED]");
                result.replace_range(abs_idx..end_idx, &replacement);
                start_search = abs_idx + replacement.len();
            } else {
                start_search = abs_idx + prefix.len();
            }
        }
    }
    result
}
