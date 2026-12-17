//! Events needed to resume individual workflow attempts. Provider request ids are session-local.
use crate::{LineAnnotation, NodeAttempt, RoleKind, TaskAggregate, UserQuestion};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NodeRequest {
    pub id: String,
    pub attempt_id: String,
    pub node_id: String,
    pub provider_id: String,
    pub questions: Vec<UserQuestion>,
    pub permission: Option<String>,
    pub created_at: i64,
    pub status: String,
    pub answers: HashMap<String, String>,
    pub approved: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum WorkflowChange {
    Attempt {
        record: Box<NodeAttempt>,
    },
    Request {
        request: Box<NodeRequest>,
    },
    Review {
        candidate: String,
        version: u32,
        attempt_id: String,
        approved: bool,
        summary: String,
    },
    Source {
        node_id: String,
        run_id: String,
        base: String,
        dependencies: Vec<String>,
    },
    Output {
        node_id: String,
        attempt_id: String,
        version: u32,
        base: String,
        commit: String,
        files: Vec<String>,
        fingerprint: String,
    },
    Integrated {
        candidate: String,
        attempts: Vec<String>,
    },
    Usage {
        attempt_id: String,
        input: u64,
        output: u64,
        cost: Option<u64>,
    },
    Feedback {
        id: String,
        node_id: String,
        candidate: String,
        message: String,
        annotations: Vec<LineAnnotation>,
    },
    Resolved {
        id: String,
        candidate: String,
    },
    Notice {
        node_id: String,
        message: String,
    },
    PlanRequest {
        instruction: String,
        #[serde(default)]
        allowed_paths: Option<Vec<String>>,
        #[serde(default)]
        criteria: Option<Vec<String>>,
        #[serde(default)]
        previous_paths: Vec<String>,
        dynamic: bool,
        version: u32,
        previous: Option<Box<crate::Plan>>,
        #[serde(default)]
        custom_nodes: Option<Vec<crate::PlanNode>>,
        #[serde(default)]
        summary: Option<String>,
    },
    Retry {
        node_id: String,
        id: String,
        fresh: bool,
    },
    Message {
        node_id: String,
        from: String,
        message: String,
    },
    Invalidated {
        reason: String,
    },
    Released {
        attempt_id: String,
    },
    Hibernated {
        attempt_id: String,
        node_id: String,
        reason: String,
        external_session_id: Option<String>,
        hibernated_at: i64,
    },
    Resumed {
        attempt_id: String,
        node_id: String,
        mode: String,
        from_attempt_id: String,
    },
    CandidateEvaluated {
        node_id: String,
        attempt_id: String,
        commit: String,
        tree_hash: String,
        files: Vec<String>,
        validation_passed: bool,
        validation_summary: String,
        diff_summary: String,
    },
    CandidateSelected {
        node_id: String,
        attempt_id: String,
        commit: String,
        tree_hash: String,
    },
}

/// 多仓库任务组中的单个仓库成员视图。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TaskGroupMember {
    pub task_id: String,
    pub title: String,
    pub repository_label: String,
    pub workspace_path: Option<String>,
    pub target_branch: Option<String>,
    pub status: crate::TaskStatus,
    pub validation_passed: Option<bool>,
    pub delivery_ready: bool,
    pub mr_url: Option<String>,
    pub latest_error: Option<String>,
    pub updated_at: i64,
}

/// 多仓库任务组聚合视图（逐仓展示 CI/验收、MR 与失败恢复）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TaskGroupView {
    pub group_id: String,
    pub group_title: String,
    pub total: usize,
    pub delivered: usize,
    pub failed: usize,
    pub running: usize,
    pub needs_attention: usize,
    pub updated_at: i64,
    pub members: Vec<TaskGroupMember>,
}

impl TaskAggregate {
    pub fn is_comparison_task(&self) -> bool {
        self.task
            .as_ref()
            .is_some_and(|t| t.spec.workflow_id == "compare-candidates-v1")
    }
    pub fn requires_review(&self) -> bool {
        self.task.as_ref().is_some_and(|t| {
            matches!(
                t.spec.workflow_id.as_str(),
                "parallel-fullstack-v1" | "dynamic-v1" | "compare-candidates-v1"
            ) || (t.spec.track == crate::ExecutionTrack::GovernedWorkflow
                && t.plan
                    .as_ref()
                    .is_some_and(|plan| plan.nodes.iter().any(|n| n.role == RoleKind::Reviewer)))
        })
    }
    pub fn selected_candidate(&self) -> Option<(&str, &str, &str)> {
        for change in self.workflow.iter().rev() {
            match change {
                WorkflowChange::CandidateSelected {
                    node_id,
                    attempt_id,
                    commit,
                    ..
                } => return Some((node_id.as_str(), attempt_id.as_str(), commit.as_str())),
                WorkflowChange::PlanRequest { .. } | WorkflowChange::Invalidated { .. } => {
                    return None;
                }
                _ => {}
            }
        }
        None
    }
    pub fn is_attempt_hibernated(&self, attempt_id: &str) -> bool {
        self.workflow
            .iter()
            .rev()
            .find_map(|change| match change {
                WorkflowChange::Hibernated { attempt_id: id, .. } if id == attempt_id => Some(true),
                WorkflowChange::Resumed {
                    from_attempt_id,
                    attempt_id: id,
                    ..
                } if from_attempt_id == attempt_id || id == attempt_id => Some(false),
                WorkflowChange::Released { attempt_id: id } if id == attempt_id => Some(false),
                _ => None,
            })
            .unwrap_or(false)
    }
    pub fn review_passes(&self, hash: &str) -> bool {
        if !self.requires_review() {
            return true;
        }
        let Some(plan) = self.task.as_ref().and_then(|t| t.plan.as_ref()) else {
            return false;
        };
        if self.is_comparison_task() && self.selected_candidate().is_none() {
            return false;
        }
        plan.frozen
            && self
                .workflow
                .iter()
                .rev()
                .find_map(|change| match change {
                    WorkflowChange::Review {
                        candidate,
                        version,
                        approved,
                        ..
                    } => Some(*approved && candidate == hash && *version == plan.version),
                    WorkflowChange::Invalidated { .. } => Some(false),
                    WorkflowChange::Feedback { .. } | WorkflowChange::PlanRequest { .. } => {
                        Some(false)
                    }
                    WorkflowChange::Attempt { record } if record.role == "reviewer" => Some(false),
                    WorkflowChange::Retry { .. }
                    | WorkflowChange::Integrated { .. }
                    | WorkflowChange::Source { .. }
                    | WorkflowChange::CandidateSelected { .. } => Some(false),
                    _ => None,
                })
                .unwrap_or(false)
    }
    pub fn requests(&self) -> impl Iterator<Item = &NodeRequest> {
        self.workflow.iter().filter_map(|event| {
            if let WorkflowChange::Request { request } = event {
                Some(request.as_ref())
            } else {
                None
            }
        })
    }
    pub fn has_open_feedback(&self) -> bool {
        self.workflow.iter().any(|e| matches!(e,WorkflowChange::Feedback{id,..} if !self.workflow.iter().any(|r|matches!(r,WorkflowChange::Resolved{id:done,..} if done==id))))
    }
}
