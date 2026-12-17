use serde::{Deserialize, Serialize};

use crate::{DeliverableKind, ExecutionTrack, Plan, PlanNode, RoleKind};

/// 业务工作流模板中的阶段定义。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowStepTemplate {
    pub id: String,
    pub title: String,
    pub role: RoleKind,
    pub description: String,
    #[serde(default)]
    pub depends_on: Vec<String>,
    pub requires_approval: bool,
}

/// 内置固定工作流模板（PRD §4.2 / §5.2 / §9.2：覆盖 `FastThread` 快轨与 `GovernedWorkflow` 多角色治理轨）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowTemplate {
    pub id: String,
    pub name: String,
    pub version: u32,
    #[serde(default)]
    pub track: ExecutionTrack,
    pub description: String,
    pub default_deliverables: Vec<DeliverableKind>,
    pub steps: Vec<WorkflowStepTemplate>,
}

impl WorkflowTemplate {
    /// 将工作流模板实例化为确定性多节点 DAG `Plan`（供治理工作流或预览调用）。
    pub fn instantiate_plan(&self, objective: &str, criteria: &[String], version: u32) -> Plan {
        let mut nodes = Vec::with_capacity(self.steps.len());
        for (idx, step) in self.steps.iter().enumerate() {
            let deps = if !step.depends_on.is_empty() {
                step.depends_on.clone()
            } else if idx > 0 {
                vec![self.steps[idx - 1].id.clone()]
            } else {
                Vec::new()
            };
            nodes.push(PlanNode {
                id: step.id.clone(),
                title: step.title.clone(),
                objective: format!("{}（任务目标：{}）", step.description, objective),
                role: step.role,
                depends_on: deps,
                inputs: Vec::new(),
                outputs: Vec::new(),
                allowed_paths: Vec::new(),
                write_paths: Vec::new(),
                max_attempts: 2,
                timeout_seconds: 1800,
            });
        }
        Plan {
            version: version.max(1),
            summary: format!("[{}] {}", self.name, objective),
            nodes,
            acceptance_criteria: criteria.to_vec(),
            frozen: false,
        }
    }
}

pub fn builtin_workflow_templates() -> Vec<WorkflowTemplate> {
    let mut templates=vec![
        WorkflowTemplate {
            id: "fast-thread-v1".into(),
            name: "交互快轨（Fast Thread）".into(),
            version: 1,
            track: ExecutionTrack::FastThread,
            description: "面向日常编码与文档任务：零前置审批阻塞，秒级拉起隔离 Worktree 长会话，支持实时 Steer、每轮检查点回退与 D-10 独立测试后一键交付。".into(),
            default_deliverables: vec![DeliverableKind::Patch, DeliverableKind::TestReport],
            steps: vec![
                WorkflowStepTemplate {
                    id: "develop".into(),
                    title: "多轮有状态会话与每轮检查点".into(),
                    role: RoleKind::Developer,
                    description: "在隔离工作区内多轮对话执行，支持运行中 Steer、排队追问与检查点一键回退。".into(),
                    depends_on: Vec::new(),
                    requires_approval: false,
                },
                WorkflowStepTemplate {
                    id: "verify".into(),
                    title: "D-10 独立验收检查".into(),
                    role: RoleKind::Validator,
                    description: "平台在 Agent 会话外独立执行编译、单测与路径边界检查。".into(),
                    depends_on: vec!["develop".into()],
                    requires_approval: false,
                },
                WorkflowStepTemplate {
                    id: "deliver".into(),
                    title: "一键确认交付".into(),
                    role: RoleKind::Delivery,
                    description: "验收通过后一键输出本地补丁、知识库文档或幂等 GitLab MR。".into(),
                    depends_on: vec!["verify".into()],
                    requires_approval: true,
                },
            ],
        },
        WorkflowTemplate {
            id: "software-delivery-v1".into(),
            name: "研发变更与独立验收交付".into(),
            version: 1,
            track: ExecutionTrack::GovernedWorkflow,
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
                    depends_on: Vec::new(),
                    requires_approval: false,
                },
                WorkflowStepTemplate {
                    id: "plan".into(),
                    title: "生成技术方案与验收合同".into(),
                    role: RoleKind::Planner,
                    description: "只读分析并产出结构化计划、路径白名单及验收检查项。".into(),
                    depends_on: vec!["context".into()],
                    requires_approval: true,
                },
                WorkflowStepTemplate {
                    id: "develop".into(),
                    title: "隔离工作区执行改造".into(),
                    role: RoleKind::Developer,
                    description: "在独立 Worktree / 隔离环境内实施代码与测试修改。".into(),
                    depends_on: vec!["plan".into()],
                    requires_approval: false,
                },
                WorkflowStepTemplate {
                    id: "verify".into(),
                    title: "独立编译测试与代码审查".into(),
                    role: RoleKind::Validator,
                    description: "按项目批准的验证命令与路径策略产出客观证据，不得由执行 Agent 单方改写。".into(),
                    depends_on: vec!["develop".into()],
                    requires_approval: false,
                },
                WorkflowStepTemplate {
                    id: "deliver".into(),
                    title: "审批并交付成果".into(),
                    role: RoleKind::Delivery,
                    description: "展示 Diff 与测试报告，经人工确认后应用补丁或创建 GitLab MR。".into(),
                    depends_on: vec!["verify".into()],
                    requires_approval: true,
                },
            ],
        },
        WorkflowTemplate {
            id: "parallel-fullstack-v1".into(),
            name: "多角色并行研发与集成重验".into(),
            version: 1,
            track: ExecutionTrack::GovernedWorkflow,
            description: "适用于前后端或跨模块复杂需求：方案审批后拉起多个独立 Worktree 并行编码，由 Integrator 合并候选分支并强制重新执行独立审查与 D-10 验收。".into(),
            default_deliverables: vec![
                DeliverableKind::Patch,
                DeliverableKind::TestReport,
                DeliverableKind::MergeRequest,
                DeliverableKind::Summary,
            ],
            steps: vec![
                WorkflowStepTemplate {
                    id: "plan".into(),
                    title: "只读规划与并行边界拆分".into(),
                    role: RoleKind::Planner,
                    description: "拆分互不重叠的模块写路径与验收合同。".into(),
                    depends_on: Vec::new(),
                    requires_approval: true,
                },
                WorkflowStepTemplate {
                    id: "backend".into(),
                    title: "核心/后端模块开发（独立 Worktree）".into(),
                    role: RoleKind::Developer,
                    description: "在后端隔离分支实施接口与领域层改造。".into(),
                    depends_on: vec!["plan".into()],
                    requires_approval: false,
                },
                WorkflowStepTemplate {
                    id: "frontend".into(),
                    title: "界面/调用侧开发（独立 Worktree）".into(),
                    role: RoleKind::Developer,
                    description: "在前端隔离分支并行实施交互与类型适配。".into(),
                    depends_on: vec!["plan".into()],
                    requires_approval: false,
                },
                WorkflowStepTemplate {
                    id: "integrate".into(),
                    title: "候选分支集成（Integrator）".into(),
                    role: RoleKind::Integrator,
                    description: "在集成工作区合并并行节点提交，冲突超策略时转人工接管。".into(),
                    depends_on: vec!["backend".into(), "frontend".into()],
                    requires_approval: false,
                },
                WorkflowStepTemplate {
                    id: "review".into(),
                    title: "独立只读语义审查".into(),
                    role: RoleKind::Reviewer,
                    description: "独立会话对集成候选版本执行只读安全与可维护性评审。".into(),
                    depends_on: vec!["integrate".into()],
                    requires_approval: false,
                },
                WorkflowStepTemplate {
                    id: "verify".into(),
                    title: "集成后强制 D-10 独立验收".into(),
                    role: RoleKind::Validator,
                    description: "针对集成候选哈希重新运行全部编译与回归测试门禁。".into(),
                    depends_on: vec!["integrate".into(), "review".into()],
                    requires_approval: false,
                },
                WorkflowStepTemplate {
                    id: "deliver".into(),
                    title: "幂等创建 MR 与回写".into(),
                    role: RoleKind::Delivery,
                    description: "经确认后受控推送分支、幂等创建 MR 并关联来源问题。".into(),
                    depends_on: vec!["verify".into()],
                    requires_approval: true,
                },
            ],
        },
        WorkflowTemplate {
            id: "research-doc-v1".into(),
            name: "技术调研与知识沉淀".into(),
            version: 1,
            track: ExecutionTrack::GovernedWorkflow,
            description: "汇总本地知识库、代码库与授权企业文档，输出结构化调研报告并沉淀至知识库。".into(),
            default_deliverables: vec![DeliverableKind::Document, DeliverableKind::Summary],
            steps: vec![
                WorkflowStepTemplate {
                    id: "context".into(),
                    title: "收集来源文档与引用".into(),
                    role: RoleKind::Context,
                    description: "读取显式勾选的知识库、笔记或外部页面快照。".into(),
                    depends_on: Vec::new(),
                    requires_approval: false,
                },
                WorkflowStepTemplate {
                    id: "plan".into(),
                    title: "确定调研提纲与结论结构".into(),
                    role: RoleKind::Planner,
                    description: "生成带引用核对要求的文档大纲。".into(),
                    depends_on: vec!["context".into()],
                    requires_approval: true,
                },
                WorkflowStepTemplate {
                    id: "review".into(),
                    title: "撰写与交叉核验事实引用".into(),
                    role: RoleKind::Developer,
                    description: "撰写调研文档并校验代码路径、引用来源与版本一致性。".into(),
                    depends_on: vec!["plan".into()],
                    requires_approval: false,
                },
                WorkflowStepTemplate {
                    id: "verify".into(),
                    title: "文档完整性与产物哈希核验".into(),
                    role: RoleKind::Validator,
                    description: "校验文档结构非空、引用格式合法并固定输出 SHA-256。".into(),
                    depends_on: vec!["review".into()],
                    requires_approval: false,
                },
                WorkflowStepTemplate {
                    id: "deliver".into(),
                    title: "写入知识库并生成摘要".into(),
                    role: RoleKind::Delivery,
                    description: "经确认后保存为知识库页面并关联原任务。".into(),
                    depends_on: vec!["verify".into()],
                    requires_approval: true,
                },
            ],
        },
        WorkflowTemplate {
            id: "code-review-v1".into(),
            name: "只读代码与 MR 深度审查".into(),
            version: 1,
            track: ExecutionTrack::FastThread,
            description: "基于冻结的 Commit 或 GitLab MR 差异执行只读安全、边界与可维护性审查，不产生代码写副作用。".into(),
            default_deliverables: vec![DeliverableKind::Summary],
            steps: vec![
                WorkflowStepTemplate {
                    id: "context".into(),
                    title: "锁定候选版本与 Diff".into(),
                    role: RoleKind::Context,
                    description: "获取 MR 改动、关联 Issue 与上下文文件快照。".into(),
                    depends_on: Vec::new(),
                    requires_approval: false,
                },
                WorkflowStepTemplate {
                    id: "review".into(),
                    title: "独立只读审查".into(),
                    role: RoleKind::Reviewer,
                    description: "输出按严重度分级的缺陷、安全风险及改进建议。".into(),
                    depends_on: vec!["context".into()],
                    requires_approval: false,
                },
                WorkflowStepTemplate {
                    id: "verify".into(),
                    title: "只读零改动与报告核验".into(),
                    role: RoleKind::Validator,
                    description: "核验工作区零写副作用且审查报告完整。".into(),
                    depends_on: vec!["review".into()],
                    requires_approval: false,
                },
                WorkflowStepTemplate {
                    id: "deliver".into(),
                    title: "确认后输出审查报告".into(),
                    role: RoleKind::Delivery,
                    description: "生成审查摘要，可选经人工确认后回写 MR 评论。".into(),
                    depends_on: vec!["verify".into()],
                    requires_approval: true,
                },
            ],
        },
    ];
    let mut dynamic = templates
        .iter()
        .find(|t| t.id == "parallel-fullstack-v1")
        .unwrap()
        .clone();
    dynamic.id = "dynamic-v1".into();
    dynamic.name = "按需分工 · 同仓库试点".into();
    dynamic.description =
        "先由只读规划师建议开发与测试节点，确认范围和依赖后再调度。需要隔离 Git 工作区。".into();
    dynamic.steps.retain(|s| s.role != RoleKind::Developer);
    dynamic
        .steps
        .iter_mut()
        .find(|s| s.role == RoleKind::Integrator)
        .unwrap()
        .depends_on = vec!["plan".into()];
    templates.push(dynamic);
    templates.push(WorkflowTemplate {
        id: "compare-candidates-v1".into(),
        name: "同题多方案比较".into(),
        version: 1,
        track: ExecutionTrack::GovernedWorkflow,
        description: "从同一基线和相同验收标准并行实现两个互斥候选方案（A / B），分别独立验收并对比差异后由人工手选其一进入审查与交付。".into(),
        default_deliverables: vec![
            DeliverableKind::Patch,
            DeliverableKind::TestReport,
            DeliverableKind::MergeRequest,
            DeliverableKind::Summary,
        ],
        steps: vec![
            WorkflowStepTemplate {
                id: "plan".into(),
                title: "统一约束与双方案设计".into(),
                role: RoleKind::Planner,
                description: "明确共同基线、接口约束与两个候选方案的差异化设计思路。".into(),
                depends_on: Vec::new(),
                requires_approval: true,
            },
            WorkflowStepTemplate {
                id: "candidate-a".into(),
                title: "候选方案 A（独立 Worktree）".into(),
                role: RoleKind::Developer,
                description: "优先简洁稳健的实现路径，在独立隔离工作区完成编码与自测。".into(),
                depends_on: vec!["plan".into()],
                requires_approval: false,
            },
            WorkflowStepTemplate {
                id: "candidate-b".into(),
                title: "候选方案 B（独立 Worktree）".into(),
                role: RoleKind::Developer,
                description: "探索更具扩展性或性能优势的替代实现，在独立隔离工作区完成编码与自测。".into(),
                depends_on: vec!["plan".into()],
                requires_approval: false,
            },
            WorkflowStepTemplate {
                id: "integrate".into(),
                title: "人工择优并合入主候选".into(),
                role: RoleKind::Integrator,
                description: "对两套候选分别运行独立验证并对比差异，等待人工手选其一后合入主候选。".into(),
                depends_on: vec!["candidate-a".into(), "candidate-b".into()],
                requires_approval: true,
            },
            WorkflowStepTemplate {
                id: "review".into(),
                title: "独立只读语义审查".into(),
                role: RoleKind::Reviewer,
                description: "对人工选定的胜出候选执行只读审查并出具结构化结论。".into(),
                depends_on: vec!["integrate".into()],
                requires_approval: false,
            },
            WorkflowStepTemplate {
                id: "verify".into(),
                title: "胜出方案 D-10 独立验收".into(),
                role: RoleKind::Validator,
                description: "针对胜出候选哈希重新执行全部独立验收门禁。".into(),
                depends_on: vec!["integrate".into(), "review".into()],
                requires_approval: false,
            },
            WorkflowStepTemplate {
                id: "deliver".into(),
                title: "确认并交付胜出方案".into(),
                role: RoleKind::Delivery,
                description: "经人工确认后输出补丁或创建 MR，未入选候选保留用于对比或清理。".into(),
                depends_on: vec!["verify".into()],
                requires_approval: true,
            },
        ],
    });
    templates
}
