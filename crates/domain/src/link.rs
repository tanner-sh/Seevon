use serde::{Deserialize, Serialize};

/// 统一工作对象类型，用于跨待办、文档、自主任务、交付物与企业系统的类型化关联。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectKind {
    Todo,
    #[serde(alias = "note", alias = "page", alias = "knowledge")]
    Doc,
    Jira,
    #[serde(alias = "confluence")]
    Wiki,
    Gitlab,
    #[serde(alias = "repository")]
    Repo,
    Task,
    Artifact,
}

impl ObjectKind {
    pub const ALL: [ObjectKind; 8] = [
        Self::Todo,
        Self::Doc,
        Self::Jira,
        Self::Wiki,
        Self::Gitlab,
        Self::Repo,
        Self::Task,
        Self::Artifact,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Todo => "todo",
            Self::Doc => "doc",
            Self::Jira => "jira",
            Self::Wiki => "wiki",
            Self::Gitlab => "gitlab",
            Self::Repo => "repo",
            Self::Task => "task",
            Self::Artifact => "artifact",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "todo" => Some(Self::Todo),
            "doc" | "note" | "page" | "knowledge" => Some(Self::Doc),
            "jira" => Some(Self::Jira),
            "wiki" | "confluence" => Some(Self::Wiki),
            "gitlab" => Some(Self::Gitlab),
            "repo" | "repository" => Some(Self::Repo),
            "task" => Some(Self::Task),
            "artifact" => Some(Self::Artifact),
            _ => None,
        }
    }
}

/// 关联关系语义。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LinkRelation {
    #[default]
    Reference,
    DelegatedTo,
    ProducedBy,
    ContextFor,
}

impl LinkRelation {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Reference => "reference",
            Self::DelegatedTo => "delegated_to",
            Self::ProducedBy => "produced_by",
            Self::ContextFor => "context_for",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "reference" => Some(Self::Reference),
            "delegated_to" => Some(Self::DelegatedTo),
            "produced_by" => Some(Self::ProducedBy),
            "context_for" => Some(Self::ContextFor),
            _ => None,
        }
    }
}

/// 双向类型化对象链接（PRD §10.1 / §14.1）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectLink {
    pub source_type: String,
    pub source_id: String,
    pub target_type: String,
    pub target_id: String,
    pub relation: String,
    pub created_at: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aligns_object_kind_storage_keys_and_compat_aliases() {
        let keys: Vec<&str> = ObjectKind::ALL.iter().map(|k| k.as_str()).collect();
        assert_eq!(
            keys,
            vec![
                "todo", "doc", "jira", "wiki", "gitlab", "repo", "task", "artifact"
            ]
        );
        for kind in ObjectKind::ALL {
            assert_eq!(ObjectKind::parse(kind.as_str()), Some(kind));
        }
        assert_eq!(ObjectKind::parse("note"), Some(ObjectKind::Doc));
        assert_eq!(ObjectKind::parse("page"), Some(ObjectKind::Doc));
        assert_eq!(ObjectKind::parse("knowledge"), Some(ObjectKind::Doc));
        assert_eq!(ObjectKind::parse("confluence"), Some(ObjectKind::Wiki));
        assert_eq!(ObjectKind::parse("repository"), Some(ObjectKind::Repo));
        assert_eq!(ObjectKind::parse("journal"), None);
        assert_eq!(ObjectKind::parse("unknown"), None);
    }
}
