use serde::{Deserialize, Serialize};

/// 统一工作对象类型，用于跨待办、文档、自主任务、交付物与企业系统的类型化关联。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectKind {
    Todo,
    Note,
    Journal,
    Knowledge,
    Task,
    Artifact,
    Jira,
    Confluence,
    Gitlab,
    Repository,
}

impl ObjectKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Todo => "todo",
            Self::Note => "note",
            Self::Journal => "journal",
            Self::Knowledge => "knowledge",
            Self::Task => "task",
            Self::Artifact => "artifact",
            Self::Jira => "jira",
            Self::Confluence => "confluence",
            Self::Gitlab => "gitlab",
            Self::Repository => "repository",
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
