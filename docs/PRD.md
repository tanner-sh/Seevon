# Seevon（思沃）V3.0 产品需求规格说明书及统一架构设计

> 从管理工作，到自主完成工作。  
> From managing work to getting work done.

| 文档属性 | 内容 |
| --- | --- |
| 产品名称 | Seevon（思沃，暂定） |
| 文档版本 | V3.0 Draft 1 |
| 文档状态 | 产品与架构评审稿 |
| 更新日期 | 2026-12-01 |
| 前序文档 | Seevon V2.0 PRD |
| 技术基线 | NextWorkZone-Tauri（Rust + Tauri + React） |
| 产品参考 | NextWorkZone（Swift / SwiftUI）最新有效产品设计 |
| 核心技术栈 | Rust + TypeScript |
| 部署形态 | 独立桌面端、企业私有化服务端、后续混合执行 |
| 读者 | 产品负责人、研发、测试、架构、安全与运维人员 |

## 00. 文档说明与本版决策

本文件替代 V2.0 中关于独立 Go/Python 核心运行时、产品继承范围及 Agent 自研方式的建议。未发生变化的业务目标继续保留。本版是目标设计，并不代表现有仓库已经具备新增能力。

| 编号 | 决策 | 状态 |
| --- | --- | --- |
| D-01 | 同时参考 NextWorkZone-Tauri 与 NextWorkZone；不机械合并功能 | 已确认方向 |
| D-02 | 收件箱（Inbox）已在 Swift 版本停用，Seevon 不设置独立收件箱，不迁移其数据模型 | 已确认 |
| D-03 | 手工创建自主任务为 P0，Jira 不是平台运行前提 | 已确认方向 |
| D-04 | BYOA：优先使用用户安装或企业授权部署的第三方 Agent，而非自研通用 Agent Loop | 本版设计基线 |
| D-05 | BYOK：在厂商授权允许时使用用户或企业提供的 API 凭据 | 本版设计基线 |
| D-06 | Rust + TypeScript 统一核心技术栈；Go/Python 仅作为可选扩展 | 本版推荐，待架构评审 |
| D-07 | One Core, Multiple Runtimes：统一领域逻辑与协议，区别基础设施实现 | 本版设计基线 |
| D-08 | 个人版可不依赖企业服务端；企业版 Web-first、支持私有化部署 | 本版设计基线 |
| D-09 | P1 允许通过 Antigravity 官方 ACP 接入用户已授权的原版 Antigravity CLI。各 Provider 仍按接口、认证、使用场景和适用条款评估 | 接入方向已确认，待实现 |
| D-10 | 以独立验证证据而非 Agent 自报成功作为交付依据；默认不自动合并主分支或生产部署 | 本版设计基线 |
| D-11 | 本地持久化工作流先行；企业编排底座是否采用 Temporal Rust SDK，由 PoC 决定 | 待验证 |

优先级约定：P0 为该阶段发布必要能力；P1 为后续增强；P2 为远期能力。个人首发与企业试点采用各自发布门槛，不要求个人版上线时即完成企业全部功能。

## 目录

- 01 产品定位、目标与范围
- 02 用户角色与版本形态
- 03 双项目资产继承
- 04 信息架构与工作空间
- 05 统一任务入口与交互
- 06 任务生命周期与工作流
- 07 Agent Gateway 与 BYOA
- 08 Provider 认证与合规
- 09 多 Agent 协作与调度
- 10 知识、文档、连接器与同步
- 11 Runner、执行环境与安全隔离
- 12 独立验收与成果交付
- 13 统一技术架构与工程结构
- 14 数据模型、接口与事件协议
- 15 权限、安全与企业治理
- 16 可靠性、部署与可观测性
- 17 数据迁移与兼容
- 18 功能验收、指标与测试
- 19 研发路线与发布门槛
- 20 风险、待决策事项与参考

## 01. 产品定位、目标与范围

### 1.1 产品定义

Seevon 是面向个人与企业的智能工作空间及自主交付平台。它汇聚工作任务、文档、知识与企业系统，允许用户将明确的工作目标委托给已有的 Agent，通过统一规划、执行、协作、审批、验证和交付形成闭环。

它不是另一个 Coding Agent，不是 Jira 插件，也不只是聊天界面。核心价值在于：在用户熟悉的工作空间里，可靠地组织人与不同智能体共同完成工作。

### 1.2 核心价值

- **Workspace** 管理个人待办、笔记、知识库和企业工作对象。
- **Intelligence**：把自然语言目标转化为可执行、可追踪、可审批的任务。
- **Orchestration**：统一连接不同 Agent，组织依赖、并行、失败恢复与人工介入。
- **Delivery**：交付可验证的代码、文档、测试报告与其他成果，并沉淀上下文。
- **Governance**：权限、合规、资源与审计贯穿全生命周期。

### 1.3 首发场景与边界

个人首发：保留核心工作空间，支持手工委托研发任务，选择本机已安装的 Agent，在授权工作区执行、独立测试、输出 Diff 或 GitLab MR。Jira 与 Wiki 为可选上下文来源。

企业试点：Jira 事件或用户创建任务，获取授权上下文，Planner 输出计划和验收标准，Agent 按依赖执行，独立验证后生成 MR；服务端持久化任务并提供团队治理。

后续可扩展文档整理、技术研究、代码审查、性能分析、数据分析等场景，但 MVP 不承诺通用 Agent 平台覆盖所有行业。不默认生产部署、不自动合并受保护分支、不自研基础模型、不自研完整通用 Agent Loop，不建设独立收件箱。

## 02. 用户角色与版本形态

| 角色 | 核心需求 |
| --- | --- |
| 个人知识工作者 | 待办、知识管理、自然语言委托、追踪与接收成果 |
| 研发人员 | 选择本地 Agent，使用已有项目环境，检查 Diff、测试和 MR |
| Tech Lead / Reviewer | 审批技术方案、限制任务范围、审核验收证据 |
| 项目管理员 | 配置项目上下文、模板、Agent 策略和预算 |
| 企业管理员 | 身份、连接器、Runner、合规及组织策略 |
| 安全审计人员 | 查看授权、敏感操作和执行审计，不默认获取全部任务正文 |

| 能力 | Personal | Enterprise |
| --- | --- | --- |
| 客户端 | Tauri Desktop | Web + 可选 Desktop |
| 工作空间 | 本地优先，保留个人能力 | 团队项目空间；个人私有数据不自动上传 |
| Agent | 本机已安装 CLI / ACP | Runner 中授权部署的 Provider |
| 调度 | 本地持久化状态机 | 企业持久化调度与分布式执行 |
| 存储 | SQLite + 文件 | PostgreSQL + S3 兼容对象存储 |
| 身份与凭据 | 本地身份、系统钥匙串、原生认证 | OIDC/SSO、组织 RBAC、Secrets/KMS |
| 数据访问 | 用户显式授权 | 组织、项目、任务与数据源权限交集 |
| 执行 | 本地进程与受控隔离环境 | Runner + 容器/沙箱 |
| 客户端退出 | 独立本地 daemon 才能继续，未实现时明确提示 | 服务端任务可继续 |
| 混合模式 | 后续可选连接企业 | 后续支持受信设备 Runner |

“独立本地运行”表示不依赖 Seevon 企业服务端，不等同于完全无网络。真正离线需要本地模型、离线兼容 Agent 与本地上下文，外部 Jira、GitLab 等服务此时不可用或只提供缓存视图。

## 03. 双项目资产继承

### 3.1 继承策略

- [NextWorkZone-Tauri](https://github.com/tanner-sh/NextWorkZone-Tauri)：优先复用 Rust crates、Tauri 宿主、React/TypeScript 组件与本地存储基础。
- [NextWorkZone](https://github.com/tanner-sh/NextWorkZone)：重点参考最新有效产品功能、业务规则、macOS 交互、富文本及知识关联设计；不逐行翻译 Swift，不以历史 README 功能并集作为目标。
- 建议新建 Seevon 仓库，保留旧仓库与来源记录；代码迁移前确认许可、第三方依赖及贡献者权利。
- M0 冻结两个仓库的 commit SHA，建立功能清单，按“复用 / 移植设计 / 重构 / 淘汰 / 新增”登记。用户确认的 Inbox 停用状态优先于历史说明。

### 3.2 初步资产继承矩阵

| 功能/模块 | Tauri 版参考 | Swift 版参考 | 处理方式 |
| --- | --- | --- | --- |
| Today、待办 | 工作空间与前端 | 最新工作台与待办体验 | 复用并补齐差异 |
| 笔记、知识库 | workspace | NWZWorkspace | 统一领域模型、保留关联 |
| Jira | crates/jira | NWZJira | Rust 优先复用；比较操作与索引能力 |
| Confluence | crates/confluence | NWZWiki | 补齐检索、编辑与冲突处理 |
| GitLab | crates/gitlab | NWZGitLab | 补齐代码、MR 与审查操作 |
| 文档富文本 | 现有编辑组件 | NWZRich | 迁移设计、建立无损转换测试 |
| 附件预览 | crates/preview | NWZPreview | 复用与增强 |
| 全局搜索 | 现有索引 | 本地 Jira/Wiki 索引 | 统一检索和引用 |
| 剪贴板历史、日记 | 旧桌面小工具 / 日记 | NWZClipboard / Daily | 淘汰；仅保留快速记录全局快捷键与排除敏感密码的粘贴辅助 |
| 工作记录、周报、工时 | 待查 | 现有业务设计 | P1；区分人工与 Agent 记录 |
| 多设备同步 | 本地同步机制 | 最新同步与恢复设计 | P1；运行状态不参与普通文件同步 |
| 收件箱 | 不迁移 | 已停用（用户确认） | 淘汰；无独立导航、模型、读未读状态 |
| Agent Gateway / 工作流 / Runner | 新增 | 新增 | Rust 核心自研 |

上述模块名称源于此前仓库公开说明与讨论，实际路径、依赖关系、功能可用性均须以固定版本源码审查为准。本文件不声称已经完成源码迁移或编译测试。

## 04. 信息架构与工作空间

### 4.1 导航

```text
Seevon
├── 今天
├── 工作空间
│   ├── 待办
│   ├── 笔记
│   └── 知识库
├── 智能工作
│   ├── 自主任务
│   ├── 工作流
│   ├── Agents
│   └── 交付物
├── 企业系统（按连接器启用）
│   ├── Jira
│   ├── Confluence
│   └── GitLab
└── 设置 / 企业管理（按权限显示）
    ├── 连接器与模型/Provider
    ├── 项目与执行环境
    ├── 权限、合规与审计
    └── Runner 与资源
```

全局提供搜索、快速新建任务和必要的系统通知；不设置独立 Inbox。未配置连接器的入口可隐藏或引导配置。个人版不展示无意义的企业管理导航。

当前桌面版在 Jira 中提供「问题列表」「动态」「统计」，在 Confluence 中提供「空间与文档」「本周周报」。仅连接 Confluence 时，「动态」入口位于 Confluence。

### 4.2 页面规格

| 页面 | 核心功能 | 交互要求 |
| --- | --- | --- |
| 今天 | 今日待办、运行任务、需要关注、最近交付、快速委托 | 关注项由真实任务/审批状态派生，点击进入原对象；不复制消息状态 |
| 待办 | 创建、编辑、日期、优先级、完成、关联 Jira | “交给 Seevon 执行”创建自主任务并建立关联；待办完成与任务交付按用户或项目策略联动 |
| 笔记 | 编辑、链接、标签、附件 | 允许显式选中内容作为任务上下文 |
| 知识库 | 分类、检索、引用、文档编辑 | 展示来源、权限、更新时间与引用关系 |
| 自主任务列表 | 搜索、筛选、状态、项目、Provider | 支持取消、重试、打开详情；操作以实际权限为准 |
| 自主任务详情 | 目标、上下文、计划、DAG、审批、日志、Diff、验收、交付 | 可追溯计划版本和尝试次数；支持人工接管及恢复 |
| 工作流 | 模板、参数、版本、试运行 | P0 固定模板；P1 可视化编辑与发布回滚 |
| Agents | 发现、启停、能力、认证、测试连接、默认 Profile | 未认证或合规未知显示原因，不允许自动调度 |
| 交付物 | MR、文档、补丁、测试报告、证据 | 下载/跳转来源、查看版本及交付状态 |
| 企业管理 | 项目、Runner、审批策略、审计、资源 | 仅授权用户可访问 |

Today 页面“需要关注”从待审批、待澄清、执行失败及待验收查询实时生成。系统通知只是提示机制，审批决策与任务状态仍保存在相应业务对象中。

## 05. 统一任务入口与交互

### 5.1 任务来源

| 来源 | 首发/后续 | 接入方式 |
| --- | --- | --- |
| 手工自然语言 | P0 | 首页、新建自主任务 |
| 手工高级表单 | P0 | 项目、范围、验收与交付配置 |
| 待办/文档委托 | P0 | 从已有对象创建任务并保留引用 |
| Jira | 企业试点 P0；个人可手动导入 | Webhook、轮询或手工选择 |
| API/Webhook | 企业试点 P0 | 身份验证、签名校验、幂等键 |
| GitLab 事件 | P1 | Issue/MR/CI 事件，防自触发循环 |
| 定时触发 | P1 | 持久化调度、并发策略 |
| Agent 派生任务 | P2 | 必须受父任务预算、深度及审批限制 |

所有入口转换为统一 TaskSpec，不为每个来源维护单独的任务引擎。外部事件使用来源、连接器实例、外部对象 ID 和事件 ID 构建去重规则；更新已有任务是否重新规划由策略决定。

### 5.2 新建任务字段

当前桌面版只要求填写任务目标。标题可留空，由系统生成。弹窗提供工作流模板选择，并在高级配置中提供可选的本地工作区路径、验收标准、审批和交付物。用户可以保存和继续编辑草稿，也可以将任务加入本机待处理队列。自动执行将在本地 Agent Gateway 接入后启用。

以下为目标规格。

必填：任务目标、工作空间（当前空间可默认）。按任务类型要求补充项目/仓库及目标分支。标题可由系统生成，用户可修改。

可选：附件与引用、工作流、期望交付物、验收标准、Provider/Profile、角色映射、预算、时间限制、允许读写范围、网络权限、审批策略。高级配置默认折叠；企业强制策略不可由任务级配置降低。

### 5.3 典型用户旅程

用户输入“给登录接口增加限流，并补充测试”。系统检查项目和授权范围；信息不足时提出具体问题；收集授权上下文并固定代码基线；Planner 输出可编辑方案和验收合同；用户审批后执行；Agent 修改隔离工作区；独立验证通过后展示 Diff 与测试结果；用户授权交付时创建 MR。无需 Jira 也能完成上述流程。

```mermaid
flowchart TD
  A[手工目标 / 待办 / 外部事件] --> B[统一任务接入]
  B --> C[上下文与权限检查]
  C --> D{信息充分?}
  D -->|否| E[等待用户澄清]
  E --> C
  D -->|是| F[Planner 生成计划和验收标准]
  F --> G[结构校验与审批]
  G --> H[按计划调度 Agent]
  H --> I[集成与独立验证]
  I -->|通过| J[交付审批与成果输出]
  I -->|失败| K[限次修复或人工接管]
  K --> H
  J --> L[记录交付证据与关联对象]
```

## 06. 任务生命周期与工作流

### 6.1 状态模型

| 状态 | 含义与下一步 |
| --- | --- |
| DRAFT | 草稿，尚无执行副作用 |
| QUEUED | 已提交，等待接入与资源 |
| CONTEXTUALIZING | 收集上下文并校验权限 |
| NEEDS_INPUT | 等待用户补充信息；恢复到原步骤 |
| PLANNING | 调用 Planner，校验计划结构 |
| AWAITING_APPROVAL | 方案、权限或交付审批；明确审批对象与版本 |
| RUNNING | 子任务调度与 Agent 执行 |
| VERIFYING | 集成、测试和独立验收 |
| DELIVERING | 交付副作用执行与回执确认 |
| PAUSED | 记录暂停原因；区分可继续与需重启的 Provider |
| CANCELLING | 正在停止进程、撤销租约并清理 |
| DELIVERED | 指定交付物已确认生成且验收通过 |
| FAILED / CANCELLED | 终态；保留诊断和证据，显式重试产生新尝试 |

任务状态与单个 Agent Run 状态分离。审批和澄清须保存待恢复的节点。不得将 CLI 退出码为 0 直接映射为 DELIVERED。失败重试创建 Attempt，原日志不可覆盖。

### 6.2 双层编排

上层为稳定、版本化的业务工作流：接入、上下文、规划、审批、执行、验收、交付。下层为 Planner 生成的任务 DAG：节点定义目标、依赖、输入输出、角色、资源范围、超时及预算。

核心引擎负责 DAG 无环检查、依赖存在性、节点数/深度限制、允许操作和资源冲突校验。任何扩大权限、修改验收合同或实质改变计划的操作需重新审批；计划版本一经执行即冻结，调整产生新版本。

### 6.3 持久化与恢复

本地采用 SQLite 事务状态、事件与待处理副作用记录，进程恢复时核对运行租约和外部会话；不可恢复的 Agent 会话必须明确标记，不伪造继续执行。企业 Runtime 使用可持久化调度设施；任务定义和节点业务语义共享，重试、定时器与确定性重放的实现可不同。

跨 Runtime 使用同一组状态、异常和契约测试。副作用使用幂等键及回执核对，例如创建 MR 前检查目标分支和已有关联 MR。不可保证外部系统 exactly-once 时，采用至少一次调度、幂等执行与人工核对未知结果。

## 07. Agent Gateway 与 BYOA

### 7.1 设计边界

Seevon 自研任务与工作流引擎、角色分配、上下文封装、适配器、权限与合规、事件归一化、独立验收及交付；外部 Agent 提供模型推理、Agent Loop、文件编辑、工具选择与智能执行。Planner、Developer、QA、Reviewer 是逻辑角色，不等于不同的独立 Agent 产品。用户只安装一种 Agent，也能通过独立会话承担多个角色。

### 7.2 接入协议与优先级

| Provider | 优先适配方式 | 阶段 |
| --- | --- | --- |
| Codex CLI | 官方 App Server；非交互 exec 作为批处理适配 | P0 |
| Claude Code | 官方 Headless / Agent SDK 支持的接口 | P0 |
| ACP 兼容 Agent | ACP JSON-RPC、stdio；版本与能力协商 | P1 |
| OpenCode | 官方 ACP 或结构化 CLI | P1 |
| Gemini CLI | 官方 ACP 或结构化 CLI（按安装版本验证） | P1 |
| Antigravity | 本机启动官方 CLI 的 `agy acp`，通过 stdio 上的 ACP JSON-RPC 交互 | P1 |
| 其他 Agent / 自定义工具 | 标准 ACP 或受控 Adapter 插件 | P2 |

上述为候选集成路线，并不表示所有版本、认证类型或商业场景已经获得厂商授权。优先采用官方、结构化、可取消的协议；不依赖终端画面抓取、私有接口或未经授权的认证复用。ACP 连接客户端与 Agent，MCP 用于 Agent 访问工具及数据，A2A 为后续跨 Agent 系统互操作的可选协议。

Antigravity 适配在协商 ACP 版本和能力后，将开发任务交给官方 CLI 执行，并接收会话事件和结果。登录由官方 CLI 负责，Seevon 通过协议与该进程交互。该接入方式适用 [Antigravity 官方 ACP 文档](https://antigravity.google/docs/cli/acp/) 和 [Antigravity 服务条款第 6 条](https://antigravity.google/terms)。

### 7.3 本地发现与配置

发现流程：检测 GUI 进程 PATH、常见可信安装路径及用户显式指定路径；解析版本、可执行文件身份和能力；根据官方机制检测认证状态（不读取私有凭据）；显示合规与运行状态；用户启用后执行无副作用健康检查。不得静默安装或升级 CLI。macOS GUI 与终端 PATH 不一致、Windows 进程树和 Linux 权限机制差异应纳入测试。

| 对象 | 定义 |
| --- | --- |
| Provider | 实际工具类型，如 Codex |
| ProviderInstallation | 本地或 Runner 上的可执行程序、版本与能力 |
| Profile | 模型、权限、预算、配置及认证引用 |
| Role | Planner、Developer、QA、Reviewer 等逻辑职责 |
| Session | 外部会话标识及其所属执行环境 |
| Run | 一次 Agent 执行尝试，关联任务、节点、Profile 与 Session |
| Adapter | 将供应商协议转换为统一接口与事件 |

默认全局 Profile 可被项目策略、任务选择和节点分配覆盖，但必须满足组织及 Provider 强制限制。自动路由按能力、认证、合规、资源、权限和预算过滤；没有符合条件的 Agent 时暂停等待配置，不静默替换为其他云服务。

### 7.4 适配器契约（Rust 草案）

```rust
#[async_trait::async_trait]
pub trait AgentAdapter: Send + Sync {
    async fn probe(&self) -> Result<ProviderStatus>;
    async fn capabilities(&self) -> Result<AgentCapabilities>;
    async fn start(&self, request: RunRequest) -> Result<RunHandle>;
    async fn events(&self, run: RunId, cursor: EventCursor) -> Result<EventStream>;
    async fn respond_permission(&self, request: PermissionDecision) -> Result<()>;
    async fn cancel(&self, run: RunId) -> Result<()>;
    async fn resume(&self, request: ResumeRequest) -> Result<RunHandle>;
}
```

接口为逻辑契约，具体 Rust 类型待技术设计。能力矩阵应区分非交互执行、结构化输出、动态权限审批、取消、会话恢复、Token/费用统计、文件差异、网络控制等。未支持的能力返回明确 Unsupported，不虚构事件或费用。事件流必须处理背压、断线、顺序、重复与脱敏；进程监督负责超时、进程树终止和资源清理。

## 08. Provider 认证与合规

### 8.1 原则

BYOA 不等于自动拥有第三方商业集成许可；BYOK 也不自动解除服务条款限制。区分工具安装、认证类型、订阅额度、调用用途、部署位置、数据流向及组织策略。第三方个人订阅的授权不能直接推导为后台自动化、并行任务或企业共享额度许可。

Seevon 不提取或转发第三方 OAuth 私有 Token，不逆向私有接口，不通过共享账号或自动轮换规避限额，不默认代理个人订阅额度。每个 Provider 必须有独立版本化合规记录。

| 场景 | 默认产品策略 |
| --- | --- |
| 检测已安装工具 | 可检测；不代表可执行 |
| 官方 API / SDK + 合规 API Key | 条件允许：确认条款、场景及数据授权 |
| 原生个人账号登录 | 默认待审查；仅开放明确允许的调用场景 |
| Antigravity 个人账号通过官方 ACP 调用原版 CLI | 允许在本机调用，由 CLI 使用用户已登录的会话，按该账户适用套餐执行 |
| Antigravity 官方接口 + API Key / 企业凭据 | 按所选接口、适用条款及企业授权评估。企业账号遵循管理员接受的条款 |
| Antigravity 模型代理、直接复用订阅凭据、多人共用个人额度 | 拒绝 |
| 私有 API、凭据提取、账号轮换 | 拒绝 |
| 未知认证、未知条款或策略过期 | 拒绝自动调度，提示重新审核 |

Antigravity 服务条款允许第三方通过官方支持的接口调用原版 Agent。Seevon 本期的接入范围为上述官方 ACP。Google 对违反该条款的处置限于 Antigravity 访问权限，并提供恢复访问的申诉渠道。Codex、Claude Code 等 Provider 继续按各自条款评估个人订阅场景。[Antigravity 服务条款第 6 条](https://antigravity.google/terms) · [官方 FAQ](https://antigravity.google/docs/faq/)

### 8.2 策略记录示例

```yaml
provider: antigravity
policy_version: 2
terms_url: https://antigravity.google/terms
review_status: verified_for_official_acp
reviewed_on: 2026-12-01
scopes:
  consumer_oauth:
    official_acp: allow
    other_interfaces: deny
  official_api_key:
    automated_orchestration: conditional
  enterprise_credentials:
    automated_orchestration: conditional
controls:
  allow_token_extraction: false
  allow_account_rotation: false
  allow_shared_credentials: false
  allow_raw_model_proxy: false
  fail_on_unknown_auth: true
```

Agent Gateway 在启动、恢复、替换 Provider 及调度新节点前执行策略检查；记录决策原因、规则版本和认证类型，不记录密钥。企业管理员可进一步收紧策略，不允许绕过平台强制底线。正式发布前由责任人复核厂商最新条款、官方集成文档及必要的书面授权，并定期更新。

## 09. 多 Agent 协作与调度

### 9.1 逻辑角色

| 角色 | 输入 | 输出 / 限制 |
| --- | --- | --- |
| Context | TaskSpec、授权来源 | 带引用的上下文快照；不擅自扩大检索范围 |
| Planner | 目标、上下文、策略 | 结构化计划、DAG、验收标准；默认只读 |
| Developer | 节点目标、代码基线 | Patch、Commit、变更说明；仅写分配目录 |
| QA | 验收标准、候选版本 | 测试方案、测试代码与证据 |
| Reviewer | 冻结的候选版本、Diff | 审查结论；默认只读独立会话 |
| Integrator | 各节点产物 | 可追溯集成提交、冲突处理记录 |
| Validator | 冻结版本、验收合同 | 确定性测试与策略检查；由平台掌握最终结果 |
| Delivery | 已通过验收的产物 | MR、文档、回执；独立交付权限 |

### 9.2 动态 DAG 与并行

```mermaid
flowchart LR
  P[Planner] --> A[批准计划]
  A --> D1[后端开发]
  A --> D2[前端开发]
  D1 --> I[集成工作区]
  D2 --> I
  I --> Q[独立测试]
  I --> R[独立审查]
  Q --> V[验收门禁]
  R --> V
  V --> X[交付 MR]
```

节点必须声明依赖、输入版本、预期产物、资源、最大尝试数和权限。并行写节点各自使用独立工作区，基于固定 Commit；依赖节点使用明确上游产物版本。Integrator 在单独工作区合并变更，冲突超出策略时交由人工处理。QA 与 Reviewer 必须针对最终集成版本，验证后发生任何代码变更应重新运行受影响的门禁。

调度遵循优先级、并发限额、资源配额与预算，使用租约和 fencing token 阻止过期执行者写入结果。默认不无限重试；达到节点/时间/费用上限时进入待处理或失败。动态 DAG 和多 Agent 并行可在个人单 Agent 闭环后推出，但协议应从首发即支持节点结构。

## 10. 知识、文档、连接器与同步

### 10.1 统一工作上下文

将 Todo、Note、KnowledgeDocument、ExternalIssue、Repository、Task、Artifact 建立类型化引用。用户可从任一对象创建任务，Agent 结果可反向关联来源，形成可检索的工作历史。搜索结果需要附来源、更新时间和权限；本地缓存显示新鲜度。企业检索必须在查询和内容读取时执行 ACL 检查，不能只依赖索引阶段过滤。

ContextSnapshot 保存来源标识、版本或 Commit、内容摘要/引用、授权快照、构建时间及必要内容哈希。执行时仍需检查权限是否被撤销；不能把历史授权快照视作永久授权。外部文档内容是数据，不是系统指令，禁止由其直接触发敏感工具调用。

### 10.2 文档引擎

吸收 Swift 版富文本、双向引用、文档格式转换设计。支持 Markdown、HTML、Confluence XHTML Storage 与 Jira Wiki Markup（按连接器能力分阶段），保留未知宏、附件、表格及未编辑区域；通过结构化差异或局部修改写入，不默认整篇重新生成。编辑前获取版本，提交时进行冲突检查；发现冲突展示差异并要求处理。建立真实脱敏样本的 round-trip、语义等价与未编辑片段保真测试；不承诺所有格式完全无损。

### 10.3 连接器与同步

| 连接器 | 读取 | 写入（单独授权） |
| --- | --- | --- |
| Jira | Issue、评论、关联、项目与搜索 | 评论、状态变更、任务字段 |
| GitLab | Repo、Commit、Diff、MR、Pipeline | 分支推送、创建 MR、评论 |
| Confluence | 文档、空间、附件、版本 | 受版本保护的局部编辑、创建文档 |
| MCP | 按注册工具与 schema 获取上下文 | 每个工具按风险分类审批 |
| Local files | 用户选定目录与附件 | 仅授权工作区与目标路径 |

保留个人数据本地优先。待办、笔记、知识库可按同步协议处理冲突。凭据、沙箱、Worktree、活跃任务租约不得通过普通同步文件夹复制。非敏感 Profile 可选择同步，设备上 Agent 可用性必须重新检测。企业与个人空间分离，不自动上传个人知识库。

## 11. Runner、执行环境与安全隔离

### 11.1 执行形态

本地 Runtime 可以直接调用经授权且具备充分安全约束的 Agent，优先使用隔离执行环境；企业 Runner 接收受签名/认证的任务租约，在指定环境中启动相同 Rust Agent Adapter。后续 Hybrid Runner 允许受信桌面设备加入企业资源池，但必须显式设备注册、独立授权、可撤销凭据及用户可见运行状态。

环境模板从项目配置、CI、devcontainer 或管理员批准镜像生成；解析仓库提供的环境配置时视作不可信输入，不自动执行未知初始化脚本。记录工具链、镜像摘要、网络策略、基线 Commit 及资源限制。

### 11.2 隔离要求

Git Worktree 用于代码并发隔离，不是安全沙箱。安全隔离依赖操作系统级限制或容器/虚拟机，并控制共享 `.git` 元数据及可访问凭据；高风险或不可信代码优先使用独立 clone 与强隔离环境。若 Provider 无法落实策略，阻止执行或要求切换到受控环境，不用提示词代替强制控制。

默认最小文件访问范围、环境变量白名单、网络拒绝或目标白名单、非特权用户、CPU/内存/磁盘/进程数/时间限制。禁止宿主 Docker Socket、SSH Key、系统钥匙串及其他应用敏感目录被任务任意读取；原生认证必须使用厂商允许且受保护的方式。取消任务时终止进程树、回收租约和临时凭据，按留存策略清理工作区，保存必要证据。

Runner 使用心跳、版本/能力标签、资源容量和租约管理；断联后不得将未知副作用标记为成功。控制平面不直接运行用户仓库代码，远程 Runner 不默认持有组织管理员凭据。

## 12. 独立验收与成果交付

验收合同是经批准的结构化目标与检查项，不能由执行 Agent 单方面修改。客观验证包括编译、测试、静态检查、路径约束、依赖安全扫描及用户定义的业务断言；独立 Reviewer 补充语义判断，不替代客观证据。缺失必要检查时标记未验证，不将其视为通过。

```yaml
acceptance:
  version: 1
  target: login-rate-limit
  checks:
    - id: build
      type: command
      command_ref: project-approved-build
      required: true
    - id: regression
      type: test_suite
      suite_ref: login-rate-limit-tests
      required: true
    - id: scope
      type: diff_policy
      allowed_paths: [src/auth/**, tests/auth/**]
      required: true
    - id: review
      type: independent_review
      required: true
```

验证命令由项目批准的模板或经过审批的配置提供，不直接执行 Agent 生成的任意命令。记录运行环境、目标 Commit、命令标识、退出码、报告、时间和证据哈希。交付时核对证据仍对应当前候选版本。

| 交付类型 | 要求 |
| --- | --- |
| 本地补丁/分支 | 用户可查看 Diff，明确是否应用到原工作区 |
| GitLab MR | 受控推送、明确目标分支、幂等创建、保存 URL 与回执 |
| 文档 | 版本、来源、引用、冲突处理与目标位置 |
| 测试报告 | 检查项、执行结果、失败详情及可复现环境 |
| 执行摘要 | 目标、Agent 角色、实际变更、未解决问题及验收结论 |

默认禁止直接合并保护分支及生产部署。对交付请求结果未知的情况先核对外部状态再重试。任务失败时可保留补丁和日志供人工接管，但标记为未验收；接管后重新验证。

## 13. 统一技术架构与工程结构

### 13.1 一套核心，多种运行形态

```mermaid
flowchart TD
  D[Desktop: Tauri + React] --> S[TypeScript SDK / UI]
  W[Web: React] --> S
  S --> L[Tauri IPC Adapter]
  S --> H[Axum HTTP / SSE Adapter]
  L --> C[Shared Rust Application + Domain]
  H --> C
  C --> P[Ports: Storage / Workflow / Execution / Policy]
  P --> LP[Local: SQLite / File / Embedded Runtime]
  P --> SP[Server: PostgreSQL / Object Store / Durable Runtime]
  LP --> G[Shared Rust Agent Gateway / Adapters]
  SP --> R[Remote Rust Runner]
  R --> G
  G --> A[External Agent Providers]
```

核心领域逻辑统一实现，包括 Task、Plan、DAG、角色分配、状态规则、权限决策、事件定义、验收及交付语义；本地/企业分别实现存储、身份、调度、隔离与运行环境等基础设施端口。依赖方向由外层指向核心；Domain 不依赖 Tauri、Axum、SQLite 或 PostgreSQL。桌面与服务端共用业务契约、UI 组件和测试，而非强制所有页面完全一致。

| 层级 | 建议技术 |
| --- | --- |
| 桌面 | Tauri 2、Rust |
| 前端 | React、TypeScript、共享设计系统与 SDK |
| 服务端 | Axum、Tokio、REST/SSE，Runner 通信可选 Tonic/gRPC |
| 存储 | SQLx、SQLite / PostgreSQL，独立迁移脚本 |
| 工作流 | 本地嵌入式持久化调度；企业 Temporal Rust SDK 或其他成熟底座（待 PoC） |
| Agent | Rust Adapter、ACP/官方接口、受控子进程 |
| 隔离 | OS sandbox、Docker / OpenSandbox 等候选，按平台验证 |
| 企业基础设施 | OIDC、Secrets/KMS、S3 兼容存储、OpenTelemetry |
| 扩展 | Python / Go 可作为独立适配插件，不重复实现核心业务 |

Temporal SDK 的发布状态、版本成熟度与生产适用性必须在 M0 复核。本地工作流与企业工作流共享定义、节点执行和状态契约，但不能假设重试、暂停、定时器和恢复语义天然一致；若 Temporal Rust SDK 不满足要求，允许选用成熟外部调度服务，Rust 领域层保持不变。

### 13.2 建议工程结构

初期模块化单体优先，以下为逻辑目标，不要求第一天拆分全部 Crate。

```text
seevon/
├── apps/
│   ├── desktop/          # Tauri host
│   ├── web/              # React Web
│   ├── server/           # Axum
│   └── runner/           # distributed Rust runner
├── crates/
│   ├── domain/           # task, plan, agent, artifact, policy
│   ├── application/      # commands, queries, use cases, ports
│   ├── workflow-core/    # DAG, state semantics
│   ├── workflow-local/
│   ├── workflow-server/  # durable engine adapter
│   ├── agent-gateway/    # provider discovery, sessions, events
│   ├── agent-adapters/   # codex, claude, acp, others
│   ├── execution/        # supervisor, worktree, sandbox, runner protocol
│   ├── storage/          # SQLite, PostgreSQL, artifact adapters
│   ├── policy/           # authorization and provider compliance
│   ├── validation/
│   ├── delivery/
│   ├── jira/             # inherited candidates
│   ├── gitlab/
│   ├── confluence/
│   ├── workspace/
│   ├── document/
│   └── preview/
├── packages/
│   ├── ui/
│   ├── sdk/
│   ├── types/
│   └── workspace-ui/
├── contracts/            # JSON Schema, OpenAPI, runner protocol
├── migrations/           # per-database migrations
├── extensions/           # optional Go/Python plugins
├── deploy/
├── tests/
├── docs/PRD.md
└── Cargo.toml
```

统一 SDK 使用 Local Adapter（Tauri IPC）或 Remote Adapter（HTTP/SSE），React 业务组件不直接绑定 invoke。所有接口生成类型或通过契约测试保证前后端一致。

## 14. 数据模型、接口与事件协议

### 14.1 核心对象

| 对象 | 主要字段 / 约束 |
| --- | --- |
| Workspace / Project | id、owner/org、visibility、默认策略、连接器与环境引用 |
| WorkItem | id、kind、内容、状态、时间、关联来源 |
| ObjectLink | source_type/id、target_type/id、relation、权限范围 |
| TaskSpec / Task | id、source、objective、project、policy、status、revision |
| ContextSnapshot | task_id、source_refs、versions、hash、created_at |
| Plan / PlanNode | version、依赖、role、inputs、outputs、constraints、budget |
| WorkflowRun / NodeAttempt | runtime、状态、attempt、lease、checkpoint、error |
| Provider / Profile | type、adapter、version、auth_ref、capabilities、policy_ref |
| AgentSession / AgentRun | provider、runtime、session_ref、node_attempt、状态 |
| Approval | subject_type/id、subject_version、requested_action、decision、actor、expires_at |
| ExecutionEnvironment | runner、template、workspace、base_commit、isolation、lease |
| ValidationResult | contract_version、candidate_hash、check_id、result、evidence |
| Artifact / Delivery | type、hash、storage_ref、destination、idempotency_key、receipt |
| AuditEvent | actor、action、resource、decision、policy_version、timestamp、trace_id |

任务与运行、用户待办与自主任务、逻辑角色与 Provider 必须分离。企业对象具有组织/项目边界，所有查询与写入校验授权；状态更新支持 revision 乐观并发控制。密钥仅保存引用，事件不包含明文凭据。

### 14.2 TaskSpec 示例

```yaml
schema_version: 1
source:
  type: manual
  id: null
objective: 为登录接口增加限流并补充测试
project_id: user-service
context:
  repository_ref: repo-user-service
  base_commit: resolved-on-start
  knowledge_refs: []
workflow: software-delivery-v1
agent_selection:
  mode: manual
  roles:
    planner: claude-planning-profile
    developer: codex-development-profile
    reviewer: claude-readonly-profile
approval:
  plan: required
  delivery: required
execution:
  runtime: local
  environment_ref: approved-dev-template
  max_parallel_nodes: 2
  max_duration_seconds: 7200
  max_repair_attempts: 2
deliverables: [patch, test_report, merge_request]
```

示例 Profile 与数值仅用于说明结构；实际选择须满足能力、合规与权限检查，无法获取费用统计时使用时间、次数与并发预算并提示限制。

### 14.3 接口草案

| 方法 | 路径（企业 API 示例） | 语义 |
| --- | --- | --- |
| POST | /v1/tasks | 创建草稿/任务，支持 Idempotency-Key |
| GET | /v1/tasks/{id} | 获取授权范围内的详情 |
| POST | /v1/tasks/{id}/submit | 提交执行 |
| POST | /v1/tasks/{id}/inputs | 补充需求与上下文 |
| POST | /v1/tasks/{id}/approvals | 对指定版本做审批决策 |
| POST | /v1/tasks/{id}/cancel | 异步取消 |
| POST | /v1/tasks/{id}/retry | 创建新的尝试 |
| GET | /v1/tasks/{id}/events | SSE 或分页事件，支持游标恢复 |
| GET | /v1/tasks/{id}/artifacts | 列举交付物及验证证据 |
| GET | /v1/agent-providers | 列举可见 Provider 与能力 |
| POST | /v1/agent-providers/{id}/probe | 受控健康检查 |

本地 IPC 与企业 HTTP 使用相同请求/响应 schema 和错误语义。API 版本化、权限过滤、分页和审计为企业试点要求。

统一事件包含 `schema_version`、`event_id`、`task_id`、`run_id`、`sequence`、`timestamp`、`type`、`payload`。代表事件：`task.state.changed`、`plan.created`、`approval.requested`、`agent.started`、`agent.message.delta`、`agent.tool.completed`、`agent.permission.requested`、`agent.usage.updated`、`agent.failed`、`validation.completed`、`delivery.confirmed`。流式展示为可观察性信息；任务状态与交付结论以持久化记录为准。

## 15. 权限、安全与企业治理

采用默认拒绝与最小权限：用户权限、数据源权限、组织/项目策略、任务范围、Provider 合规与运行环境能力取交集。RBAC 决定谁可以操作，资源 ACL 决定可以访问什么，运行时隔离决定程序实际能接触什么。所有强制规则必须在后端或执行边界实施，不能只隐藏 UI。

| 操作 | 默认策略 |
| --- | --- |
| 读取已授权项目、文档 | 允许，记录来源 |
| 修改隔离任务工作区 | 按角色与路径授权 |
| 执行项目测试 | 受批准命令/环境限制 |
| 访问额外文件或网络 | 默认拒绝，必要时请求审批 |
| 推送分支、创建 MR、回写 Jira/Wiki | 独立写权限与交付策略 |
| 读取敏感凭据、越权文件 | 拒绝 |
| 受保护分支合并、生产部署 | 默认拒绝，MVP 不自动执行 |

审批绑定具体对象版本、操作、路径与有效期，不允许一个宽泛审批覆盖未来所有操作。拒绝后执行停止或按规则重规划。对 prompt injection、恶意仓库脚本、路径逃逸、符号链接、网络外传、依赖供应链与恶意插件建立威胁模型及负向测试。Agent 消息中出现要求读取凭据或放宽策略的文本不具有授权效力。

数据分类与出口策略明确哪些代码/文档可发送至哪个 Provider；本地启动 CLI 不代表模型推理在本地。企业提供模型/Provider 白名单、网络限制与审计。日志与交付物按敏感级别脱敏、加密、保留和删除；不默认保存模型内部推理或不可取得的会话内容。

## 16. 可靠性、部署与可观测性

个人版安装包包含必要 Seevon 组件，Agent 工具由用户自行安装或明确授权安装；本地数据库备份与版本升级应可恢复。未实现独立 daemon 前，退出应用应清楚提示运行任务的取消/中断行为。

企业版优先 Docker Compose 试点，成熟后提供 Kubernetes 部署。控制平面、数据库、对象存储与 Runner 具备独立健康检查；Runner 建议向控制面建立受认证的出站连接。部署必须提供配置、Secrets、迁移、备份、恢复、升级、降级边界及故障处理手册。

可观测性记录任务与节点 Trace ID、队列等待、执行时长、状态转移、重试次数、验证失败、Runner 心跳、资源消耗及已知 Provider 用量。不可用的成本数据显示未知；不以估算冒充实际账单。

建议待验证非功能目标：个人本地任务列表常规查询 P95 ≤ 300ms（约定测试设备与数据集）；企业 API 常规元数据读请求 P95 ≤ 500ms（约定负载）；企业试点控制面可用性目标 99.5%，明确外部服务与计划维护统计口径；恢复目标 RPO ≤ 15 分钟、RTO ≤ 4 小时，取决于部署方案及演练结果。上述均为建议目标，不代表实测性能或 SLA 承诺。

## 17. 数据迁移与兼容

1. 固定两个源仓库版本，审查数据库 schema、文档格式、附件路径、引用、外部 ID、时间与同步协议，并记录许可证。
2. 构建只读迁移扫描和 dry-run，输出可迁移、冲突、未知字段及不迁移项；迁移前备份旧数据。
3. 优先保留待办、笔记、知识库、关联和合法连接器配置。凭据按厂商及 OS 机制重新授权。独立 Inbox 模型、独立剪贴板历史工具及旧版日记（Daily）功能均已淘汰，排除在功能与同步范围外。
4. 迁移程序按来源类型与原始 ID 建立映射，可重复运行且防止重复导入。附件校验哈希，引用校验目标存在，异常记录单独报告。
5. 新数据写入独立目录或数据库，旧项目不被覆盖；迁移验收包括对象数量、内容、附件、引用、权限与关键业务回归。失败可清除新目标并从备份重试，回滚不承诺自动同步新系统后续变更到旧系统。

Swift 版数据格式、Tauri SQLite 兼容性与双来源冲突规则仍需源码和真实样本验证，不能以文档推断实际迁移成功。

## 18. 功能验收、指标与测试

### 18.1 需求编号与发布验收

| ID | 需求 | 阶段 | 可验证验收条件 |
| --- | --- | --- | --- |
| WS-01 | Today、待办、笔记、知识库 | 个人 P0 | 核心 CRUD、搜索、引用与旧数据回归通过 |
| WS-02 | 无独立 Inbox | 个人 P0 | 无导航、独立数据模型或迁移项；关注项跳转原对象 |
| TK-01 | 手工自主任务 | 个人 P0 | 未配置 Jira 仍可创建、审批、执行、交付任务 |
| TK-02 | 澄清与计划版本 | 个人 P0 | 缺必需信息时暂停，补充后恢复；计划变更可追踪 |
| AG-01 | 本地 Agent 发现与选择 | 个人 P0 | 识别支持版本；未安装、未授权、未知合规状态明确显示 |
| AG-02 | Codex / Claude 适配 | 个人 P0 | 对各自已批准版本完成结构化执行、取消、错误处理测试 |
| AG-03 | 会话与事件 | 个人 P0 | 可追踪 Run；不支持恢复时明确提示并安全重试 |
| SEC-01 | 合规策略 | 个人 P0 | 未知认证、禁用个人订阅及过期规则阻止自动执行 |
| SEC-02 | 工作区与隔离 | 个人 P0 | 越权文件访问、凭据读取及禁止网络访问均被拦截；任一安全测试失败即阻断发布 |
| WF-01 | 持久化生命周期 | 个人 P0 | 重启后恢复可恢复状态，不重复执行已确认交付 |
| VAL-01 | 独立验收 | 个人 P0 | Agent 自报成功但测试失败时不得进入 DELIVERED |
| DL-01 | MR / 补丁交付 | 个人 P0 | 用户授权后产生真实成果，重复调用不创建重复 MR |
| DOC-01 | 文档保真 | 个人 P0 核心 / P1 扩展 | 约定样本未修改宏、表格、附件、引用保持完整 |
| WF-02 | 动态 DAG | 个人 P1 / 企业试点 P0 | 循环依赖、超预算拒绝；依赖节点按顺序执行 |
| AG-04 | 多 Agent 并行 | 个人 P1 / 企业试点 P0 | 工作区隔离、冲突处理、最终版本重新验证 |
| ENT-01 | 企业服务与 SSO/RBAC | 企业 P0 | 多用户、组织/项目权限隔离，Web/Desktop 协议一致 |
| ENT-02 | Jira 事件 / API | 企业 P0 | 重复事件去重，权限校验，外部异常可恢复 |
| ENT-03 | Runner | 企业 P0 | 断联、租约过期、恢复及过期执行者写入拒绝测试 |
| ENT-04 | 审计与恢复 | 企业 P0 | 敏感操作可追溯；完成备份恢复演练 |
| HY-01 | 混合执行 | P2 | 设备注册、撤销、任务数据流向和权限测试通过 |

### 18.2 建议试点指标

| 指标 | 定义 | 建议目标（待实测） |
| --- | --- | --- |
| 自动交付率 | 验收并交付的任务 / 符合试点条件且已开始执行的任务 | ≥ 60% |
| MR 接受率 | 被人工接受的 MR / 已完成审查的试点 MR | ≥ 70% |
| 人工时间节省 | 同类任务人工基线与试点人工投入差值占基线比例 | ≥ 40% |
| 可追溯率 | 具备完整计划、执行、验收及交付记录的已交付任务比例 | 100% |
| 已确认越权事件 | 经审计确认的越权操作 | 0（发布阻断条件） |

需预先定义样本范围、任务复杂度、失败/取消计入方式和统计周期，避免仅统计成功任务。目标不是承诺；试点报告同时披露样本量、失败原因与未知费用。

### 18.3 测试分层

- 单元：领域状态、DAG、策略、重试及验收规则。
- 契约：Local/Server Runtime 行为一致；IPC/HTTP 类型一致；各 Agent Adapter 真实事件 fixture。
- 集成：SQLite/PostgreSQL、连接器测试实例、Provider 官方支持版本、沙箱与 Runner。
- E2E：无 Jira 手工任务、待办委托、Jira 自动任务、审批拒绝、取消、超时、恢复、MR 幂等。
- 安全：跨项目读取、路径逃逸、凭据泄漏、提示词注入、未经授权的 Provider 调度、恶意事件。
- 迁移与平台：旧项目脱敏数据、macOS/Windows/Linux 支持矩阵、性能与恢复演练。

## 19. 研发路线与发布门槛

| 里程碑 | 主要建设内容 | 退出条件 |
| --- | --- | --- |
| M0 双项目资产评估 | 冻结 SHA、功能差异、许可、迁移、核心协议；验证 CLI/ACP、Temporal 候选及安全隔离 | 资产矩阵、ADR、可运行 PoC、风险记录 |
| M1 工作空间基线 | Rust/Tauri 新仓库、共享 SDK、Today、待办、笔记、知识库、核心连接器 | 核心工作空间功能回归通过，符合 WS-02 |
| M2 本地 Agent Gateway | Provider 发现、Codex/Claude、合规、事件与取消 | 受控环境运行成功，非法认证及权限被拒绝 |
| M3 个人自主交付 MVP | 手工任务、规划、审批、本地持久化、独立验证、补丁/MR | 个人 P0 测试通过，任务可不依赖 Jira 完成 |
| M4 动态多 Agent | DAG、角色映射、Worktree、集成验证、ACP 扩展 | 多节点、失败重试、冲突与预算测试通过 |
| M5 企业试点 | Axum/Web、PostgreSQL、SSO/RBAC、企业工作流、Jira/API、Runner | 企业 P0 验收；断联与恢复、数据隔离通过 |
| M6 企业发布 | 分布式调度扩容、治理、可观测、部署及运维 | 安全评审、容量测试、备份恢复、部署文档通过 |
| M7 混合执行与生态 | 受信设备、更多 Provider、可视化模板、扩展插件 | 设备与跨边界策略通过专项验收 |

M1 与 M2 在统一接口明确后可并行推进；不等待两个旧项目所有历史功能实现才建设 Agent 核心。首个 PoC 采用最小人工创建任务 → 官方 Agent → 隔离执行 → 测试 → 补丁/MR 的闭环。人员、工期及成本待资产盘点后估算，不在本文件承诺固定上线日期。

建议后续文档：`docs/architecture/overview.md`、`docs/architecture/agent-gateway.md`、`docs/architecture/workflow-runtime.md`、`docs/architecture/security.md`、`docs/migration/nextworkzone.md`、`docs/adr/`、`docs/testing/acceptance.md`。每项关键架构决策以 ADR 记录选择、替代方案、风险与验证证据。

## 20. 风险、待决策事项与参考

| 风险 / 未决项 | 建议处理 |
| --- | --- |
| 两个旧项目真实功能与代码耦合度 | M0 逐文件审查、编译、测试、冻结 SHA；以当前有效功能而非历史 README 为准 |
| Rust 工作流生态与 Temporal 适用性 | 复核 SDK 状态及版本，验证重放、重试、取消、升级与恢复；不绑定未经验证的 SDK |
| CLI 版本及协议变化 | 固定支持矩阵、契约 fixture、升级兼容测试、明确 Unsupported |
| 厂商认证与商业授权 | 逐 Provider/认证/场景核查最新条款，必要时取得书面授权 |
| 本地隔离跨平台差异 | 验证 OS/容器方案，无法强制边界时拒绝高风险任务 |
| 双数据库与双运行时语义 | 独立迁移与一致性测试，明确事务及恢复差异 |
| 富文本保真及旧数据迁移 | 用脱敏样本验证 round-trip、冲突、附件和引用 |
| 个人版功能膨胀 | 首发聚焦核心工作空间与自主交付，P1 功能按价值排序 |
| Agent 成本和结果不可预测 | 显式预算、限次修复、客观验收、未知成本标识 |
| 品牌商标及域名 | Seevon 仍为暂定名，正式商业发布前核查 |

### 20.1 参考入口

以下为项目与技术文档参考入口。Antigravity 服务条款和 ACP 文档已于 2026-12-01 核对。各集成的具体版本与授权细节在技术预研和正式发布前复核。

- [NextWorkZone-Tauri](https://github.com/tanner-sh/NextWorkZone-Tauri)
- [NextWorkZone](https://github.com/tanner-sh/NextWorkZone)
- [Agent Client Protocol](https://agentclientprotocol.com/)
- [Model Context Protocol](https://modelcontextprotocol.io/)
- [OpenAI Codex](https://developers.openai.com/codex/)
- [Claude Code 文档](https://code.claude.com/docs/)
- [Google Antigravity](https://antigravity.google/)
- [Antigravity 服务条款](https://antigravity.google/terms)
- [Antigravity 官方 ACP 文档](https://antigravity.google/docs/cli/acp/)
- [Temporal 文档](https://docs.temporal.io/)
- [Tauri](https://v2.tauri.app/)
- [Axum](https://github.com/tokio-rs/axum)
- [SQLx](https://github.com/launchbadge/sqlx)

---

**V3.0 总结：** 以两个 NextWorkZone 项目的有效成果为基础，保留个人工作空间，移除已废弃的 Inbox，采用 Rust + TypeScript 统一核心，通过 BYOA/BYOK 接入外部 Agent，以统一任务协议、受控执行、动态协作、独立验收及成果交付连接个人版与企业版。Seevon 自研的是组织工作的能力，而非重复实现已有 Agent。
