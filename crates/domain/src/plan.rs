use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// 多 Agent 协作逻辑角色（PRD §9.1），与具体第三方 Provider 解耦。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleKind {
    Context,
    Planner,
    Developer,
    Qa,
    Reviewer,
    Integrator,
    Validator,
    Delivery,
}

/// Planner 生成的计划版本。一经执行即冻结，调整需生成新版本。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub version: u32,
    pub summary: String,
    pub nodes: Vec<PlanNode>,
    pub acceptance_criteria: Vec<String>,
    pub frozen: bool,
}

/// 任务 DAG 中的单个执行节点。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanNode {
    pub id: String,
    pub title: String,
    pub role: RoleKind,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub allowed_paths: Vec<String>,
    pub max_attempts: u32,
    pub timeout_seconds: u64,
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
}

pub const DEFAULT_MAX_NODES: usize = 64;
pub const DEFAULT_MAX_DEPTH: usize = 16;

/// 校验计划 DAG 无环、依赖存在且满足节点数和最大深度约束（PRD §6.2 / WF-02）。
pub fn validate_dag(nodes: &[PlanNode], max_nodes: usize, max_depth: usize) -> Result<Vec<String>, DagValidationError> {
    if nodes.is_empty() {
        return Err(DagValidationError::EmptyPlan);
    }
    if nodes.len() > max_nodes {
        return Err(DagValidationError::TooManyNodes { max: max_nodes, actual: nodes.len() });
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
            dependents.get_mut(dep.as_str()).unwrap().push(n.id.as_str());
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
            let next_depth = depth_map.get(next).copied().unwrap_or(1).max(curr_depth + 1);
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
    Ok(order)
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
            allowed_paths: vec![],
            max_attempts: 2,
            timeout_seconds: 600,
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
    fn rejects_cycle_and_missing_dependency() {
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
