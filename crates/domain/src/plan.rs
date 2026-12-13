use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::TaskSpec;

/// 多 Agent 协作逻辑角色（PRD §9.1），与具体第三方 Provider 解耦。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleKind {
    Context,
    Planner,
    #[default]
    Developer,
    Qa,
    Reviewer,
    Integrator,
    Validator,
    Delivery,
}

impl RoleKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Context => "context",
            Self::Planner => "planner",
            Self::Developer => "developer",
            Self::Qa => "qa",
            Self::Reviewer => "reviewer",
            Self::Integrator => "integrator",
            Self::Validator => "validator",
            Self::Delivery => "delivery",
        }
    }

    pub fn is_read_only(self) -> bool {
        matches!(
            self,
            Self::Context | Self::Planner | Self::Reviewer | Self::Validator
        )
    }
}

/// Planner 生成或系统合成的计划版本。一经进入执行即冻结，调整需生成新版本。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub version: u32,
    pub summary: String,
    pub nodes: Vec<PlanNode>,
    #[serde(default)]
    pub acceptance_criteria: Vec<String>,
    pub frozen: bool,
}

/// 任务 DAG 中的单个执行节点（PRD §6.2 / §14.1）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanNode {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub objective: String,
    pub role: RoleKind,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub inputs: Vec<String>,
    #[serde(default)]
    pub outputs: Vec<String>,
    #[serde(default)]
    pub allowed_paths: Vec<String>,
    #[serde(default)]
    pub write_paths: Vec<String>,
    #[serde(default = "default_max_attempts")]
    pub max_attempts: u32,
    #[serde(default = "default_timeout_seconds")]
    pub timeout_seconds: u64,
}

fn default_max_attempts() -> u32 {
    2
}

fn default_timeout_seconds() -> u64 {
    1800
}

impl Default for PlanNode {
    fn default() -> Self {
        Self {
            id: "main".into(),
            title: "主执行节点".into(),
            objective: String::new(),
            role: RoleKind::Developer,
            depends_on: Vec::new(),
            inputs: Vec::new(),
            outputs: Vec::new(),
            allowed_paths: Vec::new(),
            write_paths: Vec::new(),
            max_attempts: default_max_attempts(),
            timeout_seconds: default_timeout_seconds(),
        }
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum DagValidationError {
    #[error("计划节点不能为空")]
    EmptyPlan,
    #[error("计划节点数量超过上限（最大 {max} 个，当前 {actual} 个）")]
    TooManyNodes { max: usize, actual: usize },
    #[error("节点 ID 重复：{0}")]
    DuplicateNodeId(String),
    #[error("节点 {node} 引用了不存在的依赖：{dependency}")]
    MissingDependency { node: String, dependency: String },
    #[error("节点 {0} 不能依赖自身")]
    SelfDependency(String),
    #[error("计划 DAG 存在循环依赖")]
    CycleDetected,
    #[error("计划 DAG 深度超过上限（最大 {max} 层，当前 {actual} 层）")]
    MaxDepthExceeded { max: usize, actual: usize },
    #[error("并行节点 {node_a} 与 {node_b} 存在重叠的写路径声明：{path}")]
    ParallelWritePathConflict {
        node_a: String,
        node_b: String,
        path: String,
    },
}

pub const DEFAULT_MAX_NODES: usize = 64;
pub const DEFAULT_MAX_DEPTH: usize = 16;

/// 校验计划 DAG 无环、依赖存在、满足节点数/深度约束且并行节点写路径不冲突（PRD §6.2 / WF-02）。
pub fn validate_dag(
    nodes: &[PlanNode],
    max_nodes: usize,
    max_depth: usize,
) -> Result<Vec<String>, DagValidationError> {
    if nodes.is_empty() {
        return Err(DagValidationError::EmptyPlan);
    }
    if nodes.len() > max_nodes {
        return Err(DagValidationError::TooManyNodes {
            max: max_nodes,
            actual: nodes.len(),
        });
    }

    let mut id_set = HashSet::with_capacity(nodes.len());
    for n in nodes {
        if !id_set.insert(n.id.as_str()) {
            return Err(DagValidationError::DuplicateNodeId(n.id.clone()));
        }
    }

    let mut in_degree: HashMap<&str, usize> = HashMap::with_capacity(nodes.len());
    let mut dependents: HashMap<&str, Vec<&str>> = HashMap::with_capacity(nodes.len());
    for n in nodes {
        in_degree.insert(n.id.as_str(), 0);
        dependents.insert(n.id.as_str(), Vec::new());
    }

    for n in nodes {
        for dep in &n.depends_on {
            if dep == &n.id {
                return Err(DagValidationError::SelfDependency(n.id.clone()));
            }
            if !id_set.contains(dep.as_str()) {
                return Err(DagValidationError::MissingDependency {
                    node: n.id.clone(),
                    dependency: dep.clone(),
                });
            }
            *in_degree.get_mut(n.id.as_str()).unwrap() += 1;
            dependents
                .get_mut(dep.as_str())
                .unwrap()
                .push(n.id.as_str());
        }
    }

    // Kahn 拓扑排序并同步计算最大链路深度
    let mut queue: Vec<(&str, usize)> = nodes
        .iter()
        .filter(|n| in_degree[n.id.as_str()] == 0)
        .map(|n| (n.id.as_str(), 1usize))
        .collect();
    let mut depth_map: HashMap<&str, usize> = queue.iter().copied().collect();
    let mut order = Vec::with_capacity(nodes.len());
    let mut cursor = 0;

    while cursor < queue.len() {
        let (curr, _) = queue[cursor];
        cursor += 1;
        let curr_depth = depth_map[curr];
        if curr_depth > max_depth {
            return Err(DagValidationError::MaxDepthExceeded {
                max: max_depth,
                actual: curr_depth,
            });
        }
        order.push(curr.to_string());
        for &next in &dependents[curr] {
            let next_depth = depth_map
                .get(next)
                .copied()
                .unwrap_or(1)
                .max(curr_depth + 1);
            depth_map.insert(next, next_depth);
            let deg = in_degree.get_mut(next).unwrap();
            *deg -= 1;
            if *deg == 0 {
                queue.push((next, next_depth));
            }
        }
    }

    if order.len() != nodes.len() {
        return Err(DagValidationError::CycleDetected);
    }

    validate_parallel_write_paths(nodes, &order, &dependents)?;
    Ok(order)
}

fn validate_parallel_write_paths(
    nodes: &[PlanNode],
    topo_order: &[String],
    dependents: &HashMap<&str, Vec<&str>>,
) -> Result<(), DagValidationError> {
    let mut reachable: HashMap<&str, HashSet<&str>> = HashMap::with_capacity(nodes.len());
    for id in topo_order.iter().rev() {
        let mut set = HashSet::new();
        if let Some(children) = dependents.get(id.as_str()) {
            for &child in children {
                set.insert(child);
                if let Some(sub) = reachable.get(child) {
                    set.extend(sub.iter().copied());
                }
            }
        }
        reachable.insert(id.as_str(), set);
    }

    for i in 0..nodes.len() {
        if nodes[i].write_paths.is_empty() {
            continue;
        }
        for j in (i + 1)..nodes.len() {
            if nodes[j].write_paths.is_empty() {
                continue;
            }
            let a = nodes[i].id.as_str();
            let b = nodes[j].id.as_str();
            let ordered = reachable.get(a).is_some_and(|s| s.contains(b))
                || reachable.get(b).is_some_and(|s| s.contains(a));
            if ordered {
                continue;
            }
            for pa in &nodes[i].write_paths {
                for pb in &nodes[j].write_paths {
                    if paths_overlap(pa, pb) {
                        return Err(DagValidationError::ParallelWritePathConflict {
                            node_a: nodes[i].id.clone(),
                            node_b: nodes[j].id.clone(),
                            path: format!("{pa} <-> {pb}"),
                        });
                    }
                }
            }
        }
    }
    Ok(())
}

fn normalize_prefix(pattern: &str) -> String {
    let trimmed = pattern
        .trim()
        .trim_start_matches("./")
        .trim_start_matches('/');
    let cut = trimmed
        .find(['*', '?', '['])
        .map(|idx| &trimmed[..idx])
        .unwrap_or(trimmed);
    cut.trim_end_matches('/').to_string()
}

fn paths_overlap(a: &str, b: &str) -> bool {
    let pa = normalize_prefix(a);
    let pb = normalize_prefix(b);
    if pa.is_empty() || pb.is_empty() || pa == pb {
        return true;
    }
    pa.starts_with(&format!("{pb}/")) || pb.starts_with(&format!("{pa}/"))
}

/// 为 `FastThread` 快轨或无独立 `Planner` 角色的审查模板自动合成确定性单节点计划（PRD §6.1 / §6.2）。
pub fn synthesize_fast_thread_plan(spec: &TaskSpec, version: u32) -> Plan {
    let role = if spec.workflow_id == "code-review-v1" {
        RoleKind::Reviewer
    } else {
        RoleKind::Developer
    };
    let node_title = if role == RoleKind::Reviewer {
        "独立只读审查会话"
    } else {
        "多轮交互执行会话"
    };
    Plan {
        version: version.max(1),
        summary: spec.objective.clone(),
        nodes: vec![PlanNode {
            id: "fast-thread-main".into(),
            title: node_title.into(),
            objective: spec.objective.clone(),
            role,
            depends_on: Vec::new(),
            inputs: spec.context_refs.clone(),
            outputs: spec
                .deliverables
                .iter()
                .filter_map(|d| {
                    serde_json::to_string(d)
                        .ok()
                        .map(|s| s.trim_matches('"').to_string())
                })
                .collect(),
            allowed_paths: spec.execution.allowed_paths.clone(),
            write_paths: Vec::new(),
            max_attempts: spec.execution.max_repair_attempts.saturating_add(1),
            timeout_seconds: spec.execution.max_duration_seconds.max(60),
        }],
        acceptance_criteria: spec.acceptance_criteria.clone(),
        frozen: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, deps: &[&str]) -> PlanNode {
        PlanNode {
            id: id.into(),
            title: id.into(),
            role: RoleKind::Developer,
            depends_on: deps.iter().map(|s| (*s).into()).collect(),
            max_attempts: 2,
            timeout_seconds: 600,
            ..Default::default()
        }
    }

    #[test]
    fn validates_linear_and_parallel_dag() {
        let nodes = vec![
            node("plan", &[]),
            node("backend", &["plan"]),
            node("frontend", &["plan"]),
            node("integrate", &["backend", "frontend"]),
            node("verify", &["integrate"]),
        ];
        let order = validate_dag(&nodes, DEFAULT_MAX_NODES, DEFAULT_MAX_DEPTH).unwrap();
        assert_eq!(order.len(), 5);
        assert_eq!(order[0], "plan");
        assert_eq!(order[4], "verify");
    }

    #[test]
    fn rejects_cycle_missing_dependency_and_parallel_write_conflict() {
        let cyclic = vec![node("a", &["b"]), node("b", &["a"])];
        assert_eq!(
            validate_dag(&cyclic, DEFAULT_MAX_NODES, DEFAULT_MAX_DEPTH),
            Err(DagValidationError::CycleDetected)
        );

        let missing = vec![node("a", &["ghost"])];
        assert_eq!(
            validate_dag(&missing, DEFAULT_MAX_NODES, DEFAULT_MAX_DEPTH),
            Err(DagValidationError::MissingDependency {
                node: "a".into(),
                dependency: "ghost".into(),
            })
        );

        let mut p1 = node("backend", &[]);
        p1.write_paths = vec!["crates/api/**".into()];
        let mut p2 = node("worker", &[]);
        p2.write_paths = vec!["crates/api/src/lib.rs".into()];
        assert!(matches!(
            validate_dag(&[p1, p2], DEFAULT_MAX_NODES, DEFAULT_MAX_DEPTH),
            Err(DagValidationError::ParallelWritePathConflict { .. })
        ));
    }

    #[test]
    fn enforces_max_depth() {
        let chain = vec![node("n1", &[]), node("n2", &["n1"]), node("n3", &["n2"])];
        assert_eq!(
            validate_dag(&chain, DEFAULT_MAX_NODES, 2),
            Err(DagValidationError::MaxDepthExceeded { max: 2, actual: 3 })
        );
    }
}
