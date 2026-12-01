use serde::{Deserialize, Serialize};

use crate::{DeliverableKind, RoleKind};

/// 业务工作流模板中的阶段定义。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowStepTemplate {
    pub id: String,
    pub title: String,
    pub role: RoleKind,
    pub description: String,
    pub requires_approval: bool,
}

/// 内置固定工作流模板（PRD §4.2：P0 固定模板，P1 可视化编辑）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowTemplate {
    pub id: String,
    pub name: String,
    pub version: u32,
    pub description: String,
    pub default_deliverables: Vec<DeliverableKind>,
    pub steps: Vec<WorkflowStepTemplate>,
}

pub fn builtin_workflow_templates() -> Vec<WorkflowTemplate> {
    vec![
        WorkflowTemplate {
            id: "software-delivery-v1".into(),
            name: "研发变更与独立验收交付".into(),
            version: 1,
            description: "适用于代码改造、缺陷修复与测试补充：规划审批 -> 隔离区编码 -> 独立验证 -> 输出补丁或 MR。".into(),
            default_deliverables: vec![
                DeliverableKind::Patch,
                DeliverableKind::TestReport,
                DeliverableKind::MergeRequest,
            ],
            steps: vec![
                WorkflowStepTemplate {
                    id: "context".into(),
                    title: "收集授权上下文与基线".into(),
                    role: RoleKind::Context,
                    description: "固定代码基线 Commit 并收集选定的文档、待办或 Issue 引用。".into(),
                    requires_approval: false,
                },
                WorkflowStepTemplate {
                    id: "plan".into(),
                    title: "生成技术方案与验收合同".into(),
                    role: RoleKind::Planner,
                    description: "只读分析并产出结构化计划、路径白名单及验收检查项。".into(),
                    requires_approval: true,
                },
                WorkflowStepTemplate {
                    id: "develop".into(),
                    title: "隔离工作区执行改造".into(),
                    role: RoleKind::Developer,
                    description: "在独立 Worktree / 隔离环境内实施代码与测试修改。".into(),
                    requires_approval: false,
                },
                WorkflowStepTemplate {
                    id: "verify".into(),
                    title: "独立编译测试与代码审查".into(),
                    role: RoleKind::Validator,
                    description: "按项目批准的验证命令与路径策略产出客观证据，不得由执行 Agent 单方改写。".into(),
                    requires_approval: false,
                },
                WorkflowStepTemplate {
                    id: "deliver".into(),
                    title: "审批并交付成果".into(),
                    role: RoleKind::Delivery,
                    description: "展示 Diff 与测试报告，经人工确认后应用补丁或创建 GitLab MR。".into(),
                    requires_approval: true,
                },
            ],
        },
        WorkflowTemplate {
            id: "research-doc-v1".into(),
            name: "技术调研与知识沉淀".into(),
            version: 1,
            description: "汇总本地知识库、代码库与授权企业文档，输出结构化调研报告并沉淀至知识库。".into(),
            default_deliverables: vec![DeliverableKind::Document, DeliverableKind::Summary],
            steps: vec![
                WorkflowStepTemplate {
                    id: "context".into(),
                    title: "收集来源文档与引用".into(),
                    role: RoleKind::Context,
                    description: "读取显式勾选的知识库、笔记或外部页面快照。".into(),
                    requires_approval: false,
                },
                WorkflowStepTemplate {
                    id: "plan".into(),
                    title: "确定调研提纲与结论结构".into(),
                    role: RoleKind::Planner,
                    description: "生成带引用核对要求的文档大纲。".into(),
                    requires_approval: true,
                },
                WorkflowStepTemplate {
                    id: "review".into(),
                    title: "交叉核验事实与引用".into(),
                    role: RoleKind::Reviewer,
                    description: "校验文档中的代码路径、引用来源与版本一致性。".into(),
                    requires_approval: false,
                },
                WorkflowStepTemplate {
                    id: "deliver".into(),
                    title: "写入知识库并生成摘要".into(),
                    role: RoleKind::Delivery,
                    description: "经确认后保存为知识库页面并关联原任务。".into(),
                    requires_approval: true,
                },
            ],
        },
        WorkflowTemplate {
            id: "code-review-v1".into(),
            name: "只读代码与 MR 深度审查".into(),
            version: 1,
            description: "基于冻结的 Commit 或 GitLab MR 差异执行只读安全、边界与可维护性审查，不产生代码写副作用。".into(),
            default_deliverables: vec![DeliverableKind::Summary],
            steps: vec![
                WorkflowStepTemplate {
                    id: "context".into(),
                    title: "锁定候选版本与 Diff".into(),
                    role: RoleKind::Context,
                    description: "获取 MR 改动、关联 Issue 与上下文文件快照。".into(),
                    requires_approval: false,
                },
                WorkflowStepTemplate {
                    id: "review".into(),
                    title: "独立只读审查".into(),
                    role: RoleKind::Reviewer,
                    description: "输出按严重度分级的缺陷、安全风险及改进建议。".into(),
                    requires_approval: false,
                },
                WorkflowStepTemplate {
                    id: "deliver".into(),
                    title: "确认后输出审查报告".into(),
                    role: RoleKind::Delivery,
                    description: "生成审查摘要，可选经人工确认后回写 MR 评论。".into(),
                    requires_approval: true,
                },
            ],
        },
    ]
}
