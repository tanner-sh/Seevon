# Seevon（思沃）V3.1 产品需求规格说明书及统一架构设计

> 从管理工作，到自主完成工作。  
> From managing work to getting work done.

| 文档属性 | 内容 |
| --- | --- |
| 产品名称 | Seevon（思沃，暂定） |
| 文档版本 | V3.1 Draft 1 |
| 文档状态 | 产品与架构评审定稿 |
| 更新日期 | 2026-12-05 |
| 前序文档 | Seevon V3.0 PRD |
| 技术基线 | NextWorkZone-Tauri（Rust + Tauri 2 + React） |
| 产品参考 | NextWorkZone（Swift / SwiftUI）最新有效产品设计 |
| 核心技术栈 | Rust + TypeScript |
| 部署形态 | 独立桌面端（含本地守护进程）、企业私有化服务端、后续混合执行 |
| 读者 | 产品负责人、研发、测试、架构、安全与运维人员 |

## 00. 文档说明与本版决策

本文件在 V3.0（已替代 V2.0 关于独立 Go/Python 运行时、旧功能机械合并及自研通用 Agent Loop 的建议）基础上演进为 V3.1。吸收业界并行编码智能体工作台（T3 Code、Orca 等）的工程验证经验与反模式教训，确立单内核渐进式双轨编排、有状态全双工会话协议、SQLite 事件溯源状态引擎以及前置至个人版 P0 的本地守护进程与极速隔离检查点底座。本文件定义统一目标规格，与 `docs/adr/0001` 至 `0003` 已落地基线协同演进。

| 编号 | 决策 | 状态 |
| --- | --- | --- |
| D-01 | 同时参考 NextWorkZone-Tauri 与 NextWorkZone；不机械合并功能 | 已确认方向 |
| D-02 | 收件箱（Inbox）已在 Swift 版本停用，Seevon 不设置独立收件箱，不迁移其数据模型 | 已确认 |
| D-03 | 手工创建自主任务为 P0，Jira 不是平台运行前提 | 已确认方向 |
| D-04 | BYOA：优先使用用户安装或企业授权部署的第三方 Agent，而非自研通用 Agent Loop | 本版设计基线 |
| D-05 | BYOK：在厂商授权允许时使用用户或企业提供的 API 凭据 | 本版设计基线 |
| D-06 | Rust + TypeScript 统一核心技术栈；Go/Python 仅作为可选扩展 | 已采纳基线 |
| D-07 | One Core, Multiple Runtimes：统一领域逻辑与协议，区别基础设施实现 | 本版设计基线 |
| D-08 | 个人版不依赖企业服务端，由本地守护进程保障后台连续执行；企业版 Web-first、支持私有化部署 | 本版设计基线 |
| D-09 | P1 允许通过 Antigravity 官方 ACP 接入用户已授权的原版 Antigravity CLI。各 Provider 仍按接口、认证、使用场景和适用条款评估 | 接入方向已确认，待实现 |
| D-10 | 以独立验证证据而非 Agent 自报成功作为交付依据；默认不自动合并主分支或生产部署 | 本版设计基线 |
| D-11 | 本地采用 SQLite 事件溯源持久化工作流先行（见 D-13）；企业分布式编排底座是否采用 Temporal Rust SDK，由 M5 前置 PoC 决定 | 待验证 |
| D-12 | 单内核渐进式双轨编排：默认采用零前置审批阻塞的 `FastThread` 交互快轨（覆盖约 80% 日常任务），复杂任务与团队流程按需升级为 `GovernedWorkflow` 多节点治理轨；双轨共享同一内核并严格受 D-10 独立验证门禁约束 | 已确认 |
| D-13 | 有状态全双工会话与事件溯源内核：优先采用 `codex app-server`、Claude 双向 `stream-json` 及全双工 ACP 长会话（原生支持运行中 `Steer`/`Queue`/模式切换），严禁篡改用户全局 Agent 配置或抓取终端 spinner；状态引擎采用纯函数 `Decider -> SQLite task_events(seq) -> 同步 Projector` 架构 | 已确认 |
| D-14 | 个人版 P0 前置本地连续执行与极速隔离底座：将 `seevon daemon serve`（复用 `0600` 本地 Socket 及流式事件订阅）、`.git/refs/seevon/checkpoints/` 隐藏引用每轮检查点、以及基于 APFS `cp -c` / 共享缓存的 Worktree 声明式极速冷启动前置至个人版 MVP（P0） | 已确认 |

优先级约定：P0 为该阶段发布必要能力；P1 为后续增强；P2 为远期能力。个人首发与企业试点采用各自发布门槛，不要求个人版上线时即完成企业全部功能。正式版（`stable`）与测试版（`beta`）共享工作空间数据库，但正式版在编译期物理剥离“智能工作”前后端代码与接口。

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
- 17 数据基线、版本迁移与兼容
- 18 功能验收、指标与测试
- 19 研发路线与发布门槛
- 20 风险、待决策事项与参考

## 01. 产品定位、目标与范围

### 1.1 产品定义

Seevon 是面向个人与企业的智能工作空间及自主交付平台。它汇聚工作任务、文档、知识与企业系统，允许用户将明确的工作目标委托给已有的 Agent，通过对话式实时纠偏或结构化多节点编排，完成规划、执行、协作、审批、独立验证和成果交付闭环。

它不是另一个 Coding Agent，不是单纯的本地终端分屏壳，不是 Jira 插件，也不只是聊天界面。核心价值在于：在统一工作空间里连接个人知识与企业上下文，以低摩擦交互与可验证治理组织人与不同智能体共同完成工作。

### 1.2 核心价值

- **Workspace**：管理个人待办、笔记、知识库和企业工作对象，构建双向类型化上下文图谱。
- **Intelligence**：既支持即输即跑的多轮交互线程，也支持将复杂目标转化为可追踪、可审批的结构化计划。
- **Orchestration**：以有状态全双工协议统一连接不同 Agent，支持运行中实时引导（Steer）、排队追问（Queue）、每轮检查点回退、依赖并行与人工接管。
- **Delivery**：以非 Agent 独立验收证据为门禁，一键交付代码补丁、GitLab MR、知识文档与测试报告，并反向沉淀上下文。
- **Governance**：权限门禁（L0–L3）、Provider 合规、OS 沙箱隔离与审计贯穿全生命周期。

### 1.3 首发场景与边界

个人首发（P0）：保留完整个人工作空间，支持从轻量输入栏或待办/笔记/知识库快速发起任务；默认通过 `FastThread` 在隔离 Git Worktree（或无仓库受控沙箱）内驱动本机已安装的官方 Agent（`codex app-server`、Claude Code），支持多轮对话纠偏、每轮检查点回退与行级 Diff 批注；复杂任务可开启 `Plan` 模式或选用 `GovernedWorkflow` 模板；由本地守护进程保障后台执行，经 D-10 独立测试验证后一键输出本地补丁、知识库文档或 GitLab MR。Jira 与 Confluence 为可选上下文来源。

企业试点（企业 P0）：Jira 事件、API 或团队成员创建任务，自动汇聚受 ACL 保护的项目上下文，Planner 输出计划、动态 DAG 与验收合同，多 Agent 在受控 Runner 中按依赖隔离并行执行、集成验证并生成 MR；服务端持久化事件流并提供 SSO、RBAC 与安全治理。

后续可扩展文档整理、技术研究、代码审查、性能分析、数据分析等场景，但 MVP 不承诺通用 Agent 平台覆盖所有行业。默认禁止生产部署、禁止自动合并受保护分支、不自研基础模型、不自研完整通用 Agent Loop、不篡改用户全局 Agent 配置文件、不建设独立收件箱。

## 02. 用户角色与版本形态

| 角色 | 核心需求 |
| --- | --- |
| 个人知识工作者 | 待办、笔记与知识管理、零门槛自然语言委托、仅在需介入时收到提醒并接收成果 |
| 研发人员 | 选择本机已认证 Agent，秒级拉起隔离 Worktree，实时 Steer/回退检查点，审查三态 Diff、独立测试证据并一键创建 MR |
| Tech Lead / Reviewer | 审批复杂任务方案、限制读写路径范围、通过行级批注反馈修改、审核独立验收证据 |
| 项目管理员 | 配置项目上下文、`.seevon/worktree.toml` 冷启动配方、工作流模板、Agent 策略和预算 |
| 企业管理员 | 身份、连接器、Runner 资源池、Provider 合规白名单及组织治理策略 |
| 安全审计人员 | 查看授权、L0–L3 敏感操作与策略决策审计，不默认获取全部任务正文 |

| 能力 | Personal | Enterprise |
| --- | --- | --- |
| 客户端 | Tauri 2 Desktop + `seevon` CLI / MCP | Web + 可选 Desktop + CLI / MCP |
| 工作空间 | 本地优先，保留完整个人能力 | 团队项目空间；个人私有数据不自动上传 |
| Agent | 本机已安装官方 CLI / App-Server / ACP | Runner 中授权部署的 Provider |
| 调度与编排 | 本地事件溯源内核，支持 `FastThread` 与 `GovernedWorkflow` 双轨 | 企业持久化分布式调度与双轨编排 |
| 存储 | SQLite（WAL + `task_events` 事件流）+ 本地文件 + Git 隐藏引用检查点 | PostgreSQL + S3 兼容对象存储 |
| 身份与凭据 | 本地身份、系统钥匙串（Agent 独立命名空间）、官方 CLI 原生会话 | OIDC/SSO、组织 RBAC、Secrets/KMS |
| 数据访问 | 用户显式授权与任务级路径/上下文约束 | 组织、项目、任务与数据源 ACL 权限交集 |
| 执行隔离 | 本地受控进程组/作业对象、Worktree/沙箱目录与 OS 级沙箱 | 远程 Runner + 容器/微虚拟机强隔离 |
| 客户端退出 | 默认由 `seevon daemon serve`（`0600` 本地 Socket）后台持续运行；禁用守护进程时退出明确提示中断影响 | 服务端与远程 Runner 持续运行 |
| 混合模式 | 后续可选连接企业空间 | 后续支持受信桌面设备注册为 Hybrid Runner |

“独立本地运行”表示不依赖 Seevon 企业服务端，不等同于完全无网络。真正离线需要本地模型、离线兼容 Agent 与本地上下文，外部 Jira、GitLab、Confluence 等服务此时不可用或只提供本地索引缓存视图。

## 03. 双项目资产继承

### 3.1 继承策略

- [NextWorkZone-Tauri](https://github.com/tanner-sh/NextWorkZone-Tauri)：复用冻结基线（`65989c6873e8367f4b32d6f6501eff0cc807cd40`）的 Rust 连接器、Tauri 2 宿主、React/TypeScript 组件与本地 SQLite 存储骨架。
- [NextWorkZone](https://github.com/tanner-sh/NextWorkZone)：参考冻结基线（`c5d175a548e04d69648cda5f4101570d9f5cf568`）最新有效产品规则、富文本/Wiki 无损转换、待办增强及跨源重定向拦截等安全设计，反向移植至 Rust/TypeScript；不逐行翻译 Swift，不以历史 README 功能并集作为目标。
- 按 [ADR-0001](adr/0001-asset-inheritance-and-clean-slate.md) 确立全新 `com.seevon.desktop` 应用标识与空库基线，保留来源许可记录。用户确认的 Inbox、独立剪贴板历史与旧版日记停用决策优先于历史说明。

### 3.2 资产继承与演进矩阵

| 功能/模块 | Tauri 版参考 | Swift 版参考 | 处理方式 |
| --- | --- | --- | --- |
| Today、待办 | 工作空间与前端 | 最新工作台与待办富文本/附件体验 | 复用并补齐差异 |
| 笔记、知识库 | `crates/workspace` | NWZWorkspace | 统一为 `note` 与 `page` 两类文档并保留双向关联 |
| Jira | `crates/jira` | NWZJira | Rust 复用并增强全文索引与 Wiki 标记转换 |
| Confluence | `crates/confluence` | NWZWiki | 补齐本地索引、无损占位编辑与版本冲突处理 |
| GitLab | `crates/gitlab` | NWZGitLab | 补齐代码浏览、Diff 批注、幂等 MR 创建与审查操作 |
| 文档富文本与转换 | 现有编辑组件 | NWZRich | `crates/document` 纯 Rust 双向转换与保真测试 |
| 附件预览 | `crates/preview` | NWZPreview | 复用与内存安全预览增强 |
| 全局搜索 | 现有索引 | 本地 Jira/Wiki 索引 | `crates/application` 统一检索与类型化引用 |
| 剪贴板历史、日记 | 旧桌面小工具 / 日记 | NWZClipboard / Daily | 彻底淘汰（见 ADR-0001）；仅保留附件复制与快速记录窗口敏感密码排除粘贴辅助 |
| 工作记录、周报、工时 | 应用层聚合 | 现有业务设计 | P0 基础聚合已下沉应用层；P1 细化人工与 Agent 贡献区分 |
| 多设备同步 | 本地同步机制 | 最新同步与恢复设计 | `Seevon/v1/` 同步工作空间文档与待办；严禁同步任务运行态、检查点与凭据 |
| 收件箱 | 不迁移 | 已停用（用户确认） | 彻底淘汰；无独立导航、数据表或读未读状态 |
| Agent Gateway / 双轨编排 / 隔离执行 | 新增 | 新增 | Rust 核心自研（`agent-gateway`、`execution`、`application::intelligence`） |

## 04. 信息架构与工作空间

### 4.1 导航

```text
Seevon
├── 今天
├── 工作空间
│   ├── 待办
│   ├── 笔记
│   └── 知识库
├── 智能工作（测试版默认启用；正式版编译期物理剥离）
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
    ├── 项目、Worktree 与守护进程
    ├── 权限、合规与审计
    └── Runner 与资源
```

全局提供命令面板检索（`⌘K`）、快速新建/委托入口和必要的系统通知；不设置独立 Inbox。未配置连接器的入口可隐藏或引导配置。个人版不展示无意义的企业管理导航；正式版（`stable`）不生成任何“智能工作”导航、路由分包或快捷菜单。

当前桌面版在 Jira 中提供「问题列表」「动态」「统计」，在 Confluence 中提供「空间与文档」「本周周报」。仅连接 Confluence 时，「动态」入口位于 Confluence。

### 4.2 页面规格

| 页面 | 核心功能 | 交互要求 |
| --- | --- | --- |
| 今天 | 今日待办、运行中任务摘要、需要关注、最近交付、快速委托 | “需要关注”仅由真实待介入状态实时派生，点击直达原对象；不复制消息状态，不被正常后台运行任务刷屏 |
| 待办 | 创建、编辑、日期、优先级、完成、关联 Jira | “交给 Seevon 执行”唤起轻量委托栏创建关联任务并展示实时状态徽章；待办完成与任务交付按策略联动 |
| 笔记 | 编辑、双向链接、标签、附件 | 允许选中片段或整篇笔记一键作为任务上下文委托执行 |
| 知识库 | 分类、检索、引用、文档编辑与 Wiki 发布 | 展示来源、权限、更新时间与反向链接；支持作为上下文输入及任务文档沉淀目标 |
| 自主任务列表与快速发起 | 顶部内联 **Fast Thread Composer**；按状态、轨道、项目、Provider 检索筛选 | 支持一句话带 `@` 上下文芯片与模式胶囊秒级启动任务；列表支持暂停/继续、取消、重试与打开工作台 |
| 自主任务详情（三栏执行工作台） | **顶部一键交付栏** + **中部流式时间线与实时 Steer/Queue 输入栏** + **右侧四标签检视器** | 中部内联渲染非模态方案卡、问答卡与批量权限卡，支持运行中 `Steer`、`Queue`、`Interrupt` 与轮次检查点回退；右侧提供三态 Diff（含行级批注修正）、D-10 独立验收证据、Worktree/原生终端接管与关联图谱 |
| 工作流 | 模板浏览、参数说明、版本、试运行 | P0 内置固定模板（含无 Planner 审查模板、研究文档模板与多角色交付模板）；P1 可视化编辑与发布回滚 |
| Agents | 本机自动发现、启停、能力矩阵、官方认证探测、连接健康检查、Profile 管理 | 真实探测认证类型与二进制版本；未知认证、禁用个人订阅或策略过期明确提示原因并阻断自动调度 |
| 交付物 | 本地补丁、GitLab MR、知识文档、测试报告、执行摘要 | 按类型与验收状态筛选，支持应用内 Diff/Markdown 预览、补丁应用、跳转来源及回执核验 |
| 企业管理 | 项目、Runner、审批策略、合规白名单、审计、配额 | 仅授权管理员可访问 |

Today 页面“需要关注”严格限定从四类需人工介入的任务状态实时聚合查询生成：**`AWAITING_APPROVAL`（待审批）、`NEEDS_INPUT`（待澄清）、`VERIFYING`（待确认验收）与 `FAILED`（执行失败）**（叠加本地逾期待办、`activity.db` 未读互动及外部到期问题/待审 MR）。系统通知只是提示机制，审批决策与任务状态唯一保存在对应业务对象与事件流中。

## 05. 统一任务入口与交互

### 5.1 任务来源

| 来源 | 首发/后续 | 接入方式 |
| --- | --- | --- |
| 手工快速线程（Fast Composer） | 个人 P0 | 首页快速委托、自主任务页内联输入栏（默认 `FastThread`） |
| 手工治理模板表单 | 个人 P0 | 选择多角色工作流模板或高级范围、预算与验收配置（`GovernedWorkflow`） |
| 待办/笔记/知识库/连接器对象委托 | 个人 P0 | 从待办、文档选区、Jira 问题或 GitLab MR 一键发起并自动写入 `ObjectLink` |
| Jira 自动接入 | 企业试点 P0；个人可手动导入/委托 | Webhook、轮询或手工选择 |
| API / Webhook | 企业试点 P0 | 身份验证、签名校验、`Idempotency-Key` |
| GitLab 事件 | P1 | Issue / MR / CI 事件，内置防自触发循环保护 |
| 定时触发 | P1 | 持久化调度、并发与跳过策略 |
| Agent 派生子任务 | P2 | 必须受父任务预算、最大深度及审批策略硬性限制 |

所有入口统一转换为向后兼容的 `TaskSpec`，由同一事件溯源编排内核驱动，**不为不同来源或不同轨道维护割裂的任务引擎**。外部事件使用 `(source, connector_instance, external_object_id, event_id)` 构建幂等去重键；外部对象变更是否触发已有任务追问或重规划由项目策略决定。

### 5.2 任务创建与 `TaskSpec` V3.1 交互模型

为消除日常任务的表单摩擦，主入口采用 **Fast Thread Composer（内联轻量输入栏）**，跨模块委托弹窗（`DelegateTaskDialog`）同步精简为紧凑启动器：

1. **必填项**：任务目标（`objective`）。标题可留空，由系统根据目标自动生成并允许用户随时修改；工作空间默认取当前空间。
2. **内联模式胶囊（均具备 `#[serde(default)]` 安全默认值）**：
   - **执行轨道（`track`）**：默认 `fast_thread`（单会话多轮快轨，默认跳过前置方案审批阻塞）；当选择多角色工程模板（如 `software-delivery-v1`）或命中企业项目强制策略时升级为 `governed_workflow`（显式多节点 DAG 与版本化审批轨）。
   - **交互模式（`interaction_mode`）**：`build`（默认，直接进入代码修改或文档生成）| `plan`（只读探索仓库与上下文，在时间线内联输出结构化 `ProposedPlan` 卡片，用户确认后一键切换执行）。支持在会话中途实时切换。
   - **权限模式（`permission_mode`）**：`auto_edit`（默认推荐：受控工作区与允许路径内的文件读写自动放行，越界路径、高风险命令与外部系统写入仍触发审批或拦截）| `supervised`（文件修改与命令执行均在内联卡片确认）| `auto`（在平台安全沙箱与组织合规上限内自动执行）。
   - **工作区检出模式（`checkout_mode`，三态模型）**：
     - `isolated_worktree`（绑定本地 Git 仓库时的默认项）：基于锁定基线 Commit 自动拉起独立分支与隔离 Git Worktree，支持多任务并行互不干扰。
     - `in_place_local`（用户显式选定的原位工作区）：直接在目标仓库当前检出目录运行，必须获取仓库独占租约并受未提交文件保护约束。
     - `scratch_workspace`（无代码仓库任务默认项）：面向知识研究、周报汇总、故障排查或纯文档任务（`workspace_path = None`），自动分配 `<data_dir>/sandboxes/<task_id>/` 隔离沙箱目录，不强制绑定 Git 仓库。
3. **可选高级配置（默认折叠）**：`@` 上下文引用（笔记、知识库、Jira、Confluence、GitLab MR）、本地附件、目标仓库与目标分支（交付 `merge_request` 时必填）、期望交付物、自定义验收标准、角色到 `AgentProfile` 映射、最大并行节点数、超时与最大修复轮次、允许读写路径及网络白名单。企业强制安全策略不可由任务级配置降低。

### 5.3 典型用户旅程

**旅程 A（日常快轨 `FastThread`，约占 80% 任务）**：研发人员在输入栏输入“给登录接口增加滑动窗口限流并补充单测”，`@` 关联接口规范笔记，保持默认 `isolated_worktree + build + auto_edit` 回车发送。`seevon daemon serve` 在 1 秒内基于 APFS `cp -c` 克隆缓存拉起独立 Worktree 并启动 `codex app-server` 长会话；用户在流式时间线观察进度，中途直接输入 `Steer` 指令“限流阈值改为按租户可配置”实时注入当前轮次；轮次结束后自动生成隐藏引用检查点，用户在右侧检视三态 Diff 并添加两处行级批注发回修正；修正完成后系统自动运行 D-10 独立测试套件，验收通过后解锁顶部交付栏，用户一键创建 GitLab MR（不依赖 Jira，也无需经历繁琐的前置多级表单审批）。

**旅程 B（治理工作流 `GovernedWorkflow`，约占 20% 复杂/团队任务）**：从复杂 Jira 需求委托并选用 `software-delivery-v1` 模板（或显式开启 `plan` 模式）。系统校验权限并固定上下文快照，信息缺失时通过行内 `NEEDS_INPUT` 问答卡澄清；`Planner` 只读生成多节点 DAG 与验收合同；Tech Lead 批准冻结方案后，前后端节点在各自隔离 Worktree 并行开发，经 `Integrator` 合并后由独立 `Validator` 与只读 `Reviewer` 完成客观测试与语义审查，最终审批后幂等创建 MR 并回写 Jira 关联。

```mermaid
flowchart TD
  A["手工输入 / 待办文档委托 / 外部事件"] --> B["统一 TaskSpec 接入与轨道判定"]
  B --> C["上下文快照与权限校验"]
  C --> D{"信息充分?"}
  D -->|否| E["NEEDS_INPUT 行内问答澄清"]
  E --> C
  D -->|是| F{"FastThread 直接构建?"}
  F -->|"是 (自动合成单节点计划)"| I["守护进程调度有状态会话与每轮检查点"]
  F -->|"否 (Plan 模式 / GovernedWorkflow)"| G["Planner 生成计划、DAG 与验收合同"]
  G --> H["DAG 校验与计划审批 (AWAITING_APPROVAL)"]
  H --> I
  I -->|"运行中 Steer / Queue / 检查点回退"| I
  I --> J["候选集成与独立验证 (VERIFYING / D-10)"]
  J -->|通过| K["一键交付确认与幂等回执 (DELIVERING -> DELIVERED)"]
  J -->|失败| L["行级 Diff 批注 / 失败日志送回修正或人工接管"]
  L --> I
```

## 06. 任务生命周期与工作流

### 6.1 状态模型与轨道流转规则

| 状态 | 含义与流转约束 |
| --- | --- |
| DRAFT | 草稿，可继续编辑配置，尚无任何工作区或进程副作用 |
| QUEUED | 已提交，等待本地守护进程或服务端编排器认领与分配租约 |
| CONTEXTUALIZING | 收集受控上下文快照、锁定代码基线 Commit（或初始化无仓库沙箱）并复核 ACL |
| NEEDS_INPUT | 等待用户补充关键信息或回答 Agent 结构化提问；回答后恢复至原挂起步骤 |
| PLANNING | 调用只读 `Planner` 角色或按模板合成单节点确定性计划，执行 DAG 与策略结构校验 |
| AWAITING_APPROVAL | 方案审批、越界动态权限审批或外部交付确认；严格绑定审批对象类型与版本号 |
| RUNNING | 有状态 Agent 会话多轮执行或 DAG 子节点拓扑调度；支持实时 `Steer`、`Queue`、`Interrupt` 与检查点回退 |
| VERIFYING | 候选产物集成、D-10 非 Agent 独立验收检查及可选独立审查；属于“需要关注”待确认验收态 |
| DELIVERING | 执行受控交付副作用（补丁应用、分支推送、幂等创建 MR、文档/待办/Jira 回写）并核对外部回执 |
| PAUSED | 用户主动暂停或无可用合规 Agent 时挂起；明确区分支持原会话恢复与需新开轮次的 Provider |
| CANCELLING | 正在终止进程组/作业对象、撤销运行租约、回收临时凭据并按留存策略清理工作区 |
| DELIVERED | 终态：全部必选独立验收项通过（关联当前候选哈希）且指定交付物回执已确认 |
| FAILED / CANCELLED | 终态：保留完整事件流、诊断日志与标记为“未验收”的检查点/补丁；显式重试创建新 `Attempt` |

状态机核心不变量：
1. **聚合状态与单次运行分离**：任务状态（`TaskStatus`）与节点尝试（`NodeAttempt`）、底层会话轮次（`AgentRun`）严格分离。
2. **双轨统一流转与无审批直通**：当任务无需前置方案审批（如 `FastThread` 的 `build` 模式，或 `code-review-v1` 等无 `Planner` 角色模板由系统在 `PLANNING` 阶段自动合成确定性单节点 `Plan`）时，允许合法流转 **`PLANNING -> RUNNING`**；当 `RUNNING` 期间触发行内结构化追问（`AskUserQuestion` -> `NEEDS_INPUT`）且用户回答未改变已冻结计划与权限边界时，允许直接流转 **`NEEDS_INPUT -> RUNNING`**。
3. **严禁跳过独立验收（`VAL-01`）**：无论快轨或治理轨，**严禁 `RUNNING -> DELIVERED` 直接流转**，严禁将 Agent CLI 退出码为 `0` 或模型自称完成直接映射为 `DELIVERED`。
4. **运行中交互原语**：在 `RUNNING` 态内，用户可随时发送 **`Steer`**（通过协议层实时注入当前活跃轮次）、**`Queue`**（持久化至服务端队列，待当前轮次收敛后自动派发，刷新界面或客户端休眠不丢失）、**`Interrupt`**（仅中止当前轮次而保留会话与 Worktree 供继续对话）及 **`Checkpoint Revert`**（回退工作区至历史任意轮次检查点）。失败重试创建新 `Attempt`，历史事件与日志只追加不覆盖。

### 6.2 单内核双轨与双层编排

上层为统一生命周期门禁（接入、上下文、规划/合成、可选审批、执行、独立验收、交付）；下层为统一 `Plan` / `PlanNode` 图结构：
- **`FastThread` 快轨**：默认将任务表达为单节点 `Plan`（`RoleKind::Developer` 或 `Reviewer`/`Context`），绑定单个持久多轮 `AgentSession` 与单个工作区；用户在会话中开启 `Plan` 模式或决定拆分复杂任务时，可无缝生成多节点 `Plan` 升级至治理轨。
- **`GovernedWorkflow` 治理轨**：由 `Planner` 输出多节点动态 DAG，节点显式声明目标、依赖、上游输入版本、预期产物、角色、读写路径约束、超时、最大尝试数与预算。

核心引擎统一负责 DAG 无环检查、依赖存在性、节点数/深度限制、允许操作和并行写路径冲突校验。任何扩大权限、修改验收合同或实质改变多节点计划的操作必须重新审批；计划版本一经进入执行即冻结（`frozen = true`），调整产生新版本。

### 6.3 事件溯源持久化、守护进程与崩溃恢复

本地编排引擎采用 **`Decider -> SQLite task_events(seq) -> Synchronous Projector -> Async Reactors`** 事件溯源架构：
1. **纯函数 `Decider`**：接收编排命令（提交、转向、排队、回答澄清、审批决策、检查点回退、验收结果、取消等），基于当前聚合状态校验领域不变量，仅输出纯领域事件列表（无 I/O 副作用）。
2. **单事务事件落盘与同步投影**：在同一个 SQLite `WAL` 事务内将事件追加写入 `task_events`（分配全局单调递增 `seq`），并由同步 `Projector` 实时折叠更新 `tasks`、`task_checkpoints`、`queued_followups`、`workflow_runs`、`node_attempts`、`approvals` 与 `validation_results` 读模型表，彻底消除事件流与任务状态表的不一致。
3. **异步副作用 `Reactors`**：独立的进程/会话反应器、检查点反应器、独立验收反应器与交付反应器消费已提交事件执行外部副作用，并将执行结果封装为新命令回送 `Decider`。

个人版默认通过 `seevon daemon serve`（复用 `0600` 用户私有 Socket）在后台托管本地编排器，桌面 GUI 关闭或重启不会中断正在执行的任务，重连后通过 `task_events_subscribe(after_seq)` 游标无损追平增量事件。守护进程或操作系统意外重启恢复时，自动扫描未完成状态并核对 `workspace_leases` 与外部会话（优先尝试 `codex app-server` `thread/resume`、Claude `--resume`、ACP `session/load`）；无法恢复的轮次明确标记中断并允许基于最近检查点安全继续，绝不伪造后台运行。跨 Runtime（本地 SQLite 与企业服务端）共享同一套 `Decider` 规则与契约测试；外部交付副作用统一使用 `idempotency_key` 与外部状态先核对后重试策略。

## 07. Agent Gateway 与 BYOA

### 7.1 设计边界与反脆弱铁律

Seevon 自研任务与双轨编排引擎、角色分配、上下文封装、协议适配器、权限与合规策略、事件归一化、每轮检查点、独立验收及交付；外部 Agent 提供模型推理、Agent Loop、文件编辑、工具选择与智能执行。`Context`、`Planner`、`Developer`、`QA`、`Reviewer` 等为逻辑角色，不等于不同的独立 Agent 产品；用户只安装一种合规 Agent，也能通过独立受控会话承担多个角色。

**反脆弱接入铁律（吸取终端包装器反模式教训）**：
1. **严禁篡改用户全局配置**：Seevon 绝不修改或注入用户主目录下的 `~/.claude/settings.json`、`~/.codex/hooks.json`、`~/.codex/config.toml` 等全局 Agent 配置文件，不安装全局回环 HTTP Hook 脚本，避免污染用户日常终端环境、触发额外工作区信任弹窗或破坏第三方工具。
2. **严禁终端画面与标题抓取**：自动化编排绝不依赖伪终端（PTY）ANSI 画面解析、窗口标题 spinner 猜测或括号粘贴（bracketed paste）注入来推断 Agent 状态。原生交互式终端仅在用户显式点击“打开终端 / 人工接管”时按需唤起。

### 7.2 接入协议与优先级

| Provider | 优先适配方式 | 阶段 |
| --- | --- | --- |
| Codex CLI | **首选官方 `codex app-server` 有状态 stdio JSON-RPC**（支持多轮线程、`turn/steer`、`turn/interrupt` 与双向审批/提问）；非交互 `codex exec --json` 仅作为无头批处理回退 | P0 |
| Claude Code | **官方双向 `--input-format stream-json --output-format stream-json` / Agent SDK 会话接口**（支持多轮 `--resume`、结构化提问、动态权限回调与 `Plan` 模式） | P0 |
| ACP 兼容 Agent | **全双工 ACP JSON-RPC 2.0 over stdio**（并发处理流式通知与反向请求、版本与能力协商、`session/load`） | P1 |
| Antigravity | 本机启动官方 CLI 的 `agy acp`，通过全双工 stdio ACP JSON-RPC 交互（见 D-09） | P1 |
| OpenCode | 官方全双工 ACP 或结构化协议接口 | P1 |
| Gemini CLI | 官方全双工 ACP 或结构化协议接口（按安装版本验证） | P1 |
| 其他 Agent / 自定义工具 | 标准 ACP 或受控 Adapter 插件 | P2 |

上述为集成路线，各版本、认证类型与商业场景仍须遵循厂商条款。ACP 连接客户端与 Agent，MCP 用于向 Agent 受控暴露工具及上下文，A2A 为后续跨系统互操作的可选协议。

Antigravity 适配在协商 ACP 版本和能力后，通过全双工 JSON-RPC 通道在等待 `session/prompt` 完成响应的同时，实时消费 `session/update` 流式事件并响应 Agent 发起的 `session/request_permission` 与受控文件请求。登录由官方 CLI 负责，Seevon 仅通过官方协议与该进程交互，适用 [Antigravity 官方 ACP 文档](https://antigravity.google/docs/cli/acp/) 和 [Antigravity 服务条款第 6 条](https://antigravity.google/terms)。

### 7.3 本地发现、凭据隔离与跨 Provider 接力

发现流程：检测 GUI 进程修正后的登录 Shell PATH、常见可信安装路径及用户显式指定路径；解析可执行文件身份、精确版本号和协议能力；按官方无副作用机制探测实际认证类型（`AuthKind`，绝不读取第三方私有 OAuth Token 文件）；计算并展示实时合规决策（`PolicyDecision`）；用户启用后可触发受控健康检查（`probe`）。不得静默安装或升级外部 CLI。macOS GUI 与终端 PATH 差异、Windows 进程树与作业对象、Linux 权限机制均纳入跨平台测试。

BYOK API 密钥使用独立的系统钥匙串命名空间（`credentials:agent:<profile_id>`）安全存取，与 Jira、Confluence、GitLab 连接器凭据严格物理隔离，且绝不落盘至可同步配置文件。

| 对象 | 定义 |
| --- | --- |
| Provider | 实际工具类型，如 `CodexCli`、`ClaudeCode`、`Antigravity`、`AcpGeneric` |
| ProviderInstallation | 本机或 Runner 上的可执行程序路径、版本与支持能力矩阵 |
| Profile | 选定 Provider、模型参数、默认交互/权限模式、预算上限、合规及凭据引用 |
| Role | Context、Planner、Developer、QA、Reviewer、Integrator、Validator、Delivery 逻辑职责 |
| Session | 绑定工作区的多轮有状态外部会话句柄（支持跨轮次保持上下文或按检查点恢复） |
| Run / Turn | 会话内的一次具体轮次或节点执行尝试，关联任务、检查点序号与 Profile |
| Adapter | 将各供应商有状态协议归一为统一多轮会话契约与标准领域事件 |

**同一工作区跨 Provider 接力**：由于工作区状态与每轮检查点由 Seevon 独立托管，用户或工作流可在同一线程的不同轮次间无缝切换合规 `Profile`（例如第 1 轮使用擅长架构推理的 Profile 在 `Plan` 模式生成方案，第 2 轮切换高速编码 Profile 执行修改，验收阶段由独立只读 Profile 审查 Diff），切换时仅传递工作区文件状态与结构化轮次摘要，不共享私有会话凭据。没有符合条件的合规 Agent 时进入 `PAUSED` 等待配置，绝不静默替换为其他云服务。

### 7.4 有状态多轮适配器契约（Rust 草案）

```rust
#[async_trait::async_trait]
pub trait AgentAdapter: Send + Sync {
    async fn probe(&self) -> Result<ProviderStatus>;
    async fn capabilities(&self) -> Result<AgentCapabilities>;
    async fn open_session(&self, request: SessionOpenRequest) -> Result<Box<dyn AgentSession>>;
    async fn resume_session(&self, request: SessionResumeRequest) -> Result<Box<dyn AgentSession>>;
}

#[async_trait::async_trait]
pub trait AgentSession: Send + Sync {
    async fn start_turn(&self, turn: TurnRequest) -> Result<TurnId>;
    async fn steer_turn(&self, turn: TurnId, input: SteerInput) -> Result<()>;
    async fn interrupt_turn(&self, turn: TurnId) -> Result<()>;
    async fn set_modes(&self, interaction: InteractionMode, permission: PermissionMode) -> Result<()>;
    async fn respond_permission(&self, decision: PermissionDecision) -> Result<()>;
    async fn respond_input(&self, response: UserInputResponse) -> Result<()>;
    fn events(&self) -> EventStream;
    async fn close(&self) -> Result<()>;
}
```

能力矩阵显式区分：有状态多轮会话、运行中实时引导（`steer_turn`）、单轮中断（`interrupt_turn`）、只读 `Plan` 模式、结构化提问（`respond_input`）、动态权限审批（`respond_permission`）、跨重启会话恢复（`resume_session`）、Token/费用遥测与网络控制。对于仅支持批处理的回退适配器（如 `codex exec`），不支持的方法必须返回明确的 `Unsupported`（此时前端自动将运行中输入降级为 `Queue` 排队至下一轮），绝不虚构实时转向或费用数据。事件流内置密钥脱敏、背压控制与单调序号；进程监督器负责超时与整棵进程树回收。

## 08. Provider 认证与合规

### 8.1 原则

BYOA 不等于自动拥有第三方商业集成许可；BYOK 也不自动解除服务条款限制。必须严格区分工具安装探测、实际认证类型（`ConsumerOauth` / `OfficialApiKey` / `EnterpriseCredentials` / `Unknown`）、订阅额度、调用方式、部署位置、数据出口及组织策略。第三方个人订阅授权不能直接推导为无人值守后台批处理、大规模并行调度或企业多人共享额度许可。

Seevon 不提取或转发第三方 OAuth 私有 Token，不逆向私有接口，不篡改客户端全局配置，不通过共享账号或自动轮换规避限额，不默认代理个人订阅额度。每个 Provider 必须维护独立版本化的合规策略记录。

| 场景 | 默认产品策略 |
| --- | --- |
| 检测已安装工具 | 可检测版本与路径；不代表允许调度执行 |
| 官方 API / SDK + 合规 API Key | 条件允许：确认适用条款、自动化场景及数据出口授权 |
| 原生个人账号登录（Consumer OAuth） | 默认待审查或拒绝后台自动编排；仅开放厂商条款明确允许的本机官方接口调用场景 |
| Antigravity 个人账号通过官方 ACP 调用原版 CLI | 允许在本机调用，由官方 `agy` CLI 使用用户已登录会话按适用套餐执行 |
| Antigravity 官方接口 + API Key / 企业凭据 | 按所选接口、适用条款及企业授权评估；企业账号遵循管理员接受的条款 |
| Antigravity 模型代理、直接复用订阅凭据、多人共用个人额度 | 拒绝 |
| 私有 API、凭据提取、账号轮换、篡改全局配置注入代理 | 拒绝 |
| 未知认证类型、未知条款或策略记录过期 | 拒绝自动调度，界面明确提示原因并要求重新审核 |

Antigravity 服务条款允许第三方通过官方支持的接口调用原版 Agent。Seevon 的接入范围严格限定为官方 `agy acp`。Google 对违反该条款的处置限于 Antigravity 访问权限，并提供恢复访问的申诉渠道。Codex、Claude Code 等 Provider 均按各自官方条款严格评估个人订阅与 API Key 场景。[Antigravity 服务条款第 6 条](https://antigravity.google/terms) · [官方 FAQ](https://antigravity.google/docs/faq/)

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

Agent Gateway 在**启动会话、恢复会话、线程中途切换 Provider/Profile 及调度每个新 DAG 节点**这四个关键检查点强制执行合规策略评估；审计记录决策原因、策略版本与认证类型，绝不记录密钥明文。企业管理员可进一步收紧策略，不允许绕过平台强制底线。

## 09. 多 Agent 协作与调度

### 9.1 逻辑角色

| 角色 | 输入 | 输出 / 边界限制 |
| --- | --- | --- |
| Context | `TaskSpec`、显式授权来源 | 带版本哈希与 `<untrusted_external_content>` 隔离标记的 `ContextSnapshot`；不擅自扩大检索范围 |
| Planner | 目标、上下文快照、项目策略 | 结构化计划（`ProposedPlan` / `Plan`）、DAG 与验收标准；强制只读模式 |
| Developer | 节点目标、代码基线与检查点 | 工作区文件变更、检查点快照、变更说明；仅允许写入分配路径 |
| QA | 验收标准、冻结候选版本 | 补充测试方案、测试代码与执行证据 |
| Reviewer | 冻结候选版本、三态 Diff | 独立语义审查结论与行级意见；强制只读独立会话 |
| Integrator | 并行节点各自检查点/分支产物 | 可追溯集成提交与冲突处理记录；超出策略冲突转人工接管 |
| Validator | 冻结候选哈希、验收合同 | 平台直接执行的非 Agent 确定性编译/测试/路径/安全检查（D-10 最终裁决者） |
| Delivery | 已通过独立验收的候选产物 | 本地补丁、幂等 GitLab MR、知识库/Wiki 文档及回写回执；受独立写权限门禁约束 |

### 9.2 动态 DAG、并行隔离与多模型对比

```mermaid
flowchart LR
  P["Planner (只读规划)"] --> A["批准冻结计划"]
  A --> D1["后端开发 (独立 Worktree)"]
  A --> D2["前端开发 (独立 Worktree)"]
  D1 --> I["Integrator (集成工作区)"]
  D2 --> I
  I --> Q["QA (独立测试)"]
  I --> R["Reviewer (只读独立审查)"]
  Q --> V["Validator (D-10 独立验收门禁)"]
  R --> V
  V --> X["Delivery (幂等交付 MR / 补丁)"]
```

在 `FastThread` 快轨下，单个 `Developer` 会话配合平台内建的 `Context`、`Validator` 与 `Delivery` 即可零摩擦完成多轮闭环；在 `GovernedWorkflow` 治理轨（个人版 P1 / 企业试点 P0）下，多个并行写节点各自运行于基于同一 `base_commit` 拉起的独立 Git Worktree，依赖节点显式消费上游冻结产物版本。`Integrator` 在独立集成工作区合并并行变更，冲突超出自动策略时交由人工处理。`QA`、`Reviewer` 与 `Validator` 必须针对最终集成候选哈希执行，**验证通过后若发生任何代码修改或追加轮次，先前验收结论立即失效并必须针对新检查点哈希重新运行受影响门禁**。

调度遵循优先级、并发信号量（`max_parallel_nodes`）、仓库/工作区租约（`workspace_leases`）及预算限制，使用租约与 `fencing_token` 阻止超时或过期执行者写入结果。默认禁止无限重试；达到修复轮次（`max_repair_attempts`）、时长或预算上限时转入待人工介入或 `FAILED`。

## 10. 知识、文档、连接器与同步

### 10.1 统一工作上下文与防提示词注入

将 `Todo`、`Note`、`KnowledgeDocument`、`ExternalIssue`、`MergeRequest`、`Repository`、`Task`、`Artifact` 建立双向类型化引用（`ObjectLink`）。用户可从任一对象或文档选区一键委托任务，交付产物自动反向关联来源对象，并在原对象详情展示关联徽章与反向链接。检索结果附带来源、更新时间与权限范围；企业检索必须在索引查询与正文读取两个阶段双重执行 ACL 校验。

`ContextSnapshot` 记录来源标识、版本号或 Commit、内容摘要与内容哈希、授权快照及构建时间；实际执行与交付时仍须复核实时权限是否被撤销。所有来自外部系统（Jira、Confluence、GitLab 评论/描述等）的文本均视为不可信数据而非系统指令，统一使用 `<untrusted_external_content>` 边界包裹，严禁由外部文档文本直接触发高权限工具调用或放宽安全策略。

向子 Agent 提供工作空间上下文默认采用只读快照文件（写入 `<worktree>/.seevon/context/`）；如需在任务运行中按需查询实时 MCP 工具，宿主必须为该次运行绑定专用受限 Socket/管道并由服务端硬编码只读任务级 `CallerInfo`，严禁向 Agent 沙箱暴露桌面主控 IPC 令牌。

### 10.2 文档引擎

`crates/document` 以纯 Rust 实现 Markdown、HTML、Confluence XHTML Storage 与 Jira Wiki Markup 双向转换与段落 Diff，保留未知宏、附件、表格及未修改片段；Confluence 更新采用 `prepare -> preview -> commit` 无损占位局部编辑与乐观版本锁，发现远端版本冲突时展示差异并要求确认，不默认整篇覆盖重写。

### 10.3 连接器读写分级与同步边界

| 连接器 | 读取（L0） | 本地工作空间写入（L1） | 外部系统受控写入（L2，需显式授权/审批） | 硬性禁止（L3） |
| --- | --- | --- | --- | --- |
| Local Workspace | 待办、笔记、知识库、搜索 | 创建/更新待办与草稿文档（软删除可恢复） | 应用补丁至用户原位目录（需确认） | 读取钥匙串明文凭据或跨沙箱敏感文件 |
| Jira | Issue、评论、关联、项目与本地索引检索 | — | 添加交付评论、受控状态流转、更新字段（带幂等标记） | 未授权批量删除或越权修改项目配置 |
| GitLab | Repo、Commit、Diff、MR、Pipeline | — | 推送非保护特性分支、幂等创建 MR、发布审查评论 | **直接合并受保护/主分支（`mr_merge`）**、强推保护分支 |
| Confluence | 文档、空间、附件、历史版本 | — | 受版本锁保护的局部编辑、创建新页面 | 无版本校验强制覆盖受保护空间页面 |
| MCP | 按注册 schema 读取授权资源与上下文 | 受控本地草稿记录 | 按单工具风险分级显式授权 | 通过 MCP 自审批任务门禁或导出密钥 |

保留个人数据本地优先。待办、笔记（`note`）、知识库（`page`）通过 `Seevon/v1/` 同步协议跨设备同步；非敏感 `AgentProfile` 元数据可按需选择同步（目标设备须重新探测本机 CLI 与认证可用性）。**凭据密钥、`task_events`、`task_checkpoints`、`queued_followups`、`workspace_leases`、活跃任务运行态、`cli_mcp_audit_logs`、沙箱目录与 Git Worktree 严禁纳入 `Seevon/v1/` 同步范围**。企业空间与个人空间严格隔离，不自动上传个人知识库。

## 11. Runner、执行环境与安全隔离

### 11.1 执行形态与三态工作区（`CheckoutMode`）

个人版由本地 `seevon daemon serve`（或桌面进程内运行时）在受控隔离环境中调用 Rust `AgentAdapter`；企业版 `Runner` 主动向控制面建立受认证出站连接，拉取带签名租约的任务并在容器/微虚拟机中运行同一套 Rust `seevon-execution` 与 `seevon-agent-gateway` 核心；远期 Hybrid Runner（P2）支持受信桌面设备显式注册加入企业资源池。

针对不同任务形态支持三类工作区检出模式：
1. **`IsolatedWorktree`（有仓库默认模式）**：锁死基线 `base_commit`，在受控目录创建独立 Git Worktree 与任务分支 `seevon/task-<short_id>`。
2. **`InPlaceLocal`（原位目录模式，需用户显式选择）**：必须在 `workspace_leases` 获取该仓库路径独占写锁，启动前自动拍摄 Turn-0 基线快照，并在检查点回退或清理时严禁执行破坏性 `git clean` 或覆盖任务启动前已存在的用户未提交修改。
3. **`ScratchWorkspace`（无仓库沙箱模式）**：为无 Git 仓库的知识研究与文档任务创建 `<data_dir>/sandboxes/<task_id>/` 空沙箱目录，仅挂载显式授权的参考附件与上下文快照。

### 11.2 声明式 Worktree 极速冷启动（`.seevon/worktree.toml`）

裸 `git worktree add` 缺失编译缓存（如 Rust `target/`、前端 `node_modules/`）会导致 Agent 构建与 D-10 独立测试冷启动极慢。`WorktreeManager` 支持声明式工作区冷启动配方（`.seevon/worktree.toml`，并兼容 `.worktreeinclude` 非敏感本地模板拷贝约定）：
- **零拷贝缓存加速**：在 macOS APFS 上优先使用 `cp -c`（`clonefile` 写时复制）、在支持 Reflink 的 Linux 文件系统上使用写时复制克隆或通过受控共享缓存环境变量（如共享只读/分层缓存目录）秒级复用依赖产物。
- **不可信配置与哈希审批护栏**：仓库内的 `.seevon/worktree.toml`、`.devcontainer` 与 CI 配置一律视为不可信输入——**严禁自动执行未审批的仓库初始化脚本**，严禁未经策略允许自动将包含生产密钥的 `.env` 拷贝进 Agent 可读范围。`setup` / `teardown` 钩子必须采用结构化参数数组（非任意拼接 Shell），且按配置文件内容 SHA-256 哈希绑定用户显式批准记录，文件内容变更必须重新确认。

### 11.3 隐藏引用每轮检查点（`.git/refs/seevon/checkpoints/`）

每次轮次开始与完成时，`CheckpointStore` 使用临时独立索引文件（`GIT_INDEX_FILE`）将当前工作区已跟踪修改与符合规则的未跟踪新文件生成无父提交快照，写入隐藏 Git 引用命名空间 **`.git/refs/seevon/checkpoints/<task_id>/turn/<seq>`**：
- 不触碰 `refs/heads/*`、不污染 `git branch` / `git log` / `git status`，同时支撑精确的**三态 Diff（本轮 Turn / 当前未暂存 / 分支全量）**与一键**回退至任意历史轮次（Revert to Turn N）**。
- **防仓库膨胀三项硬约束**：(1) 严格遵循 `.gitignore` 与 `.git/info/exclude`，绝不将克隆的 `target/`、`node_modules/` 等缓存目录强行写入 Git 对象库；(2) 对未跟踪文件实施单文件体积上限（默认跳过 > 10 MB 的大体积二进制产物并记录提示）；(3) 在删除任务或触发留存清理时同步删除 `refs/seevon/checkpoints/<task_id>/*`，确保 `git gc` 及时回收孤立对象。

### 11.4 安全沙箱、同 UID 本地 IPC 防提权与防僵尸清理（`SEC-02`）

Git Worktree 仅提供代码并发隔离，**不是安全沙箱**。安全边界必须由操作系统级强制机制（macOS Seatbelt、Linux Landlock / Bubblewrap / 容器、Windows 受限令牌与 Job Object）落实；高风险或不可信仓库强制要求独立克隆与强容器/虚拟机隔离。若运行平台或 Provider 无法落实强制隔离边界，必须阻断执行（Fail-Closed），绝不用提示词代替系统级控制。

运行时最小权限与硬性黑名单：
1. **敏感路径与同 UID 本地 IPC 防提权拦截**：默认最小文件读写范围、环境变量白名单、默认禁网或目标域名白名单、CPU/内存/磁盘/进程数/时长配额。除硬性禁止访问宿主机 Docker Socket、`~/.ssh`、操作系统钥匙串、其他应用隐私目录、仓库 `.git/hooks` 与 `.git/config` 写入（强制注入 `core.hooksPath=/dev/null`）以及 Seevon `<config_dir>` 和 `<data_dir>/workspace.db` 外，**由于本机 Agent 与桌面端运行在同一操作系统 UID 下，OS 沙箱必须显式封禁读取 `<cache_dir>/ipc-endpoint.json` 与连接 `seevon.sock`**，彻底阻断沙箱内恶意脚本伪造 `Desktop`/`Cli` 通道身份绕过 L1–L3 权限门禁。
2. **防 `EBUSY` 僵尸工作区与进程组彻底回收**：所有 Agent 会话、初始化钩子与独立验证子进程必须置于独立 Unix 进程组（`process_group(0)`，取消或超时执行 `killpg(SIGKILL)` 清扫）或 Windows 作业对象（`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`）内运行，并将子进程 `TMPDIR` 指向工作区外的独立临时目录；卸载或移除 Worktree 前先彻底清空残留孙进程句柄，杜绝跨平台 `EBUSY` 目录锁死。

控制平面绝不直接运行用户仓库代码；远程 Runner 心跳断联或租约过期后，绝不将未知外部副作用标记为成功。

## 12. 独立验收与成果交付

验收合同（`AcceptanceContract`）是经批准或由受控模板生成的结构化检查清单，**严禁由执行任务的 Agent 单方面修改或绕过**。客观验证包括编译、自动化测试套件、静态检查、Diff 允许路径约束（`allowed_paths`）、符号链接逃逸检查及依赖安全扫描；独立只读 `Reviewer` 会话提供语义审查补充，不能替代客观验证证据。缺失必选检查项（或项目尚未配置可用检查命令且未经人工显式核验）时标记为“未验证”，绝不视为自动通过。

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
      required: false
```

独立验证命令仅允许来自项目已批准模板或用户显式确认的结构化命令，由平台 `IndependentValidator` 在 Agent 会话外部独立执行，**绝不直接执行 Agent 自行拼接生成的任意验证命令**。验证结果（`ValidationResult`）完整记录运行环境、目标候选哈希（Git 仓库任务绑定当前检查点/提交树 SHA，无仓库 `ScratchWorkspace` 任务绑定输出产物内容 SHA-256）、检查项标识、退出码、耗时、标准输出摘要、时间戳与证据哈希。

**行级 Diff 批注修正闭环与新鲜度校验**：在 `VERIFYING` 或 `AWAITING_APPROVAL` 阶段，用户可在三态 Diff 视图中添加多条文件/行级修改批注，或一键将失败的独立测试日志发回同一工作区的活跃 `AgentSession` 执行定向修正轮次；任何新增轮次或文件变动都会生成新检查点并使旧 `ValidationResult` 自动失效，必须针对最新 `candidate_hash` 重新通过独立验收后，方可解锁顶部**一键交付栏（1-Click Land Deliverable）**。

| 交付类型 | 要求 |
| --- | --- |
| 本地补丁 / 分支 | 预览完整三态 Diff，用户显式确认后安全应用至原工作区或保留本地特性分支 |
| GitLab MR | 校验非保护源分支、通过临时安全凭据助手受控推送、检查已有开启 MR 实现幂等创建、保存 URL 与回执 |
| 知识库 / Wiki 文档 | 记录版本、来源引用、无损局部合并或新建知识库页面，可选经 L2 授权发布至 Confluence |
| 测试报告 | 结构化记录每个必选检查项命令、退出码、失败详情与复现环境哈希 |
| 执行摘要与关联回写 | 汇总目标、参与角色/Profile、轮次检查点、实际变更与遗留项；按策略联动完成源待办或添加幂等 Jira 评论 |

默认硬性禁止直接合并受保护/主分支（不调用 `mr_merge`）及生产环境部署。交付请求若遇网络超时等未知状态，重试前必须先查询外部系统（如核对目标分支已开启的关联 MR 或已有 `[Seevon:<task_id>]` 评论标记）防止重复创建。任务失败或用户点击“人工接管”时保留工作区检查点、补丁与日志，但明确标记为`未验收`；人工修改完成后须重新运行独立验证方可标记正式交付。

## 13. 统一技术架构与工程结构

### 13.1 一套核心，多种运行形态（One Core, Multiple Runtimes）

```mermaid
flowchart TD
  D["Desktop: Tauri 2 + React"] --> S["Shared TypeScript SDK (@seevon/sdk)"]
  W["Web: React (M5)"] --> S
  M["CLI / MCP: seevon"] --> L["Local 0600 Socket / HybridBackend"]
  S --> T["Tauri IPC Adapter"]
  S --> H["Axum HTTP / SSE Adapter (M5)"]
  T --> C["Shared Rust Application + Domain (Decider / Projector)"]
  L --> C
  H --> C
  C --> P["Ports: EventStore / Workflow / Execution / Policy"]
  P --> LP["Local P0: SQLite WAL (task_events) + seevon daemon serve"]
  P --> SP["Server M5: PostgreSQL + Object Store + Durable Runtime"]
  LP --> E["seevon-execution (Worktree / Checkpoints / OS Sandbox / D-10 Validator)"]
  LP --> G["seevon-agent-gateway (Stateful App-Server / Stream-JSON / ACP)"]
  SP --> R["Remote Rust Runner"]
  R --> E
  R --> G
  G --> A["External Agent Providers (Codex / Claude / Antigravity / ACP)"]
```

核心领域逻辑在 `crates/domain` 中纯函数化统一实现，涵盖 `TaskSpec`、`ExecutionTrack`、状态流转、`Decider` 命令规约、DAG 校验、角色与合规策略、验收合同及事件信封，**零外部异步运行时、Web/GUI 框架或数据库依赖**。依赖方向严格由外层指向核心：`seevon-agent-gateway` 与 `seevon-execution` 仅依赖 `seevon-core` 与 `seevon-domain`（不依赖 Tauri 或本地 SQLite），从而在个人版由本地 `seevon-application` 直接调用，在企业版（M5）由独立分布式 `apps/runner` 二进制直接复用。

| 层级 | 采用与建议技术 |
| --- | --- |
| 桌面与本地守护 | Tauri 2、Rust、`seevon` Sidecar（承载 CLI、MCP 与 `seevon daemon serve`） |
| 前端与传输解耦 | React、TypeScript、`@seevon/types`、`@seevon/sdk`（`SeevonTransport`：`request` + `subscribe`，见 ADR-0002） |
| 企业服务端（M5） | Axum、Tokio、REST / SSE，Runner 通信可选 Tonic / gRPC |
| 存储 | 本地 `rusqlite`（WAL + 在线一致性备份）；企业版 PostgreSQL + S3 兼容对象存储，独立迁移脚本 |
| 状态与工作流内核 | 本地 `Decider -> SQLite task_events -> Projector` 事件溯源调度；企业版持久化调度底座（Temporal Rust SDK 或成熟外部引擎，M5 前置 PoC 裁定） |
| Agent 适配层 | Rust 有状态适配器：`codex app-server`、Claude 双向 `stream-json`、全双工 ACP JSON-RPC |
| 执行与隔离 | Git Worktree + APFS `cp -c`/共享缓存 + 隐藏引用检查点；macOS Seatbelt / Linux Landlock & 容器 / Windows Job Object |
| 企业治理基础设施 | OIDC/SSO、RBAC/ACL、Secrets/KMS、L0–L3 安全审计、OpenTelemetry |
| 可选扩展 | Python / Go 仅限在 `extensions/` 作为外部适配插件，不重复实现核心领域逻辑 |

### 13.2 模块化单体工程结构与测试版/正式版物理剥离

遵循“初期模块化单体优先”原则（见 ADR-0001..0003），在现有工作空间基础上增量引入运行时无关的 `agent-gateway` 与 `execution` Crate：

```text
seevon/
├── apps/
│   ├── desktop/              # Tauri 2 薄宿主 (src-tauri) + React 前端 (src)
│   ├── web/                  # [M5 规划] 企业 React Web 端
│   ├── server/               # [M5 规划] 企业 Axum 控制面服务
│   └── runner/               # [M5 规划] 分布式 Rust Runner
├── crates/
│   ├── core/                 # 路径、配置、同源安全 HTTP、钥匙串凭据链 (agent 独立命名空间)
│   ├── domain/               # 零框架依赖领域模型、双轨状态机、DAG 校验、Decider、合规策略
│   ├── document/             # Markdown / HTML / Confluence XHTML 无损占位 / Jira Wiki 转换
│   ├── workspace/            # 本地 SQLite 工作空间、同步 (Seevon/v1/)、备份恢复、task_events 存储
│   ├── agent-gateway/        # [intelligence 可选依赖] CLI 发现、合规门禁、有状态会话适配器 (codex/claude/acp)
│   ├── execution/            # [intelligence 可选依赖] Worktree 冷启动、隐藏引用检查点、OS 沙箱、D-10 独立验证器
│   ├── application/          # 统一应用服务、L0-L3 门禁、0600 双模 IPC (含流式订阅)、双轨编排器
│   ├── mcp/                  # 面向外部 Agent 塑形的 MCP Server (动态权限裁剪 Tools + Resources + Prompts)
│   ├── cli/                  # 单一二进制 seevon (业务子命令、mcp serve、daemon serve)
│   ├── jira/                 # Jira 连接器与全文索引
│   ├── confluence/           # Confluence 连接器与全文索引
│   ├── gitlab/               # GitLab 连接器与幂等 MR 接口
│   ├── preview/              # 多格式安全预览
│   └── desktop-os/           # 桌面原生集成辅助
├── packages/
│   ├── types/                # 前后端共享领域与协议类型 (@seevon/types)
│   └── sdk/                  # 传输无关客户端与 Tauri/HTTP 适配器 (@seevon/sdk)
├── scripts/                  # 版本同步与按版本通道编译 CLI Sidecar
├── docs/
│   ├── PRD.md
│   └── adr/                  # 架构决策记录 (0001..0003+)
└── Cargo.toml
```

**测试版（`beta`）与正式版（`stable`）编译期物理剥离不变量**：
- `crates/domain`、`crates/document` 与 `crates/workspace` 保持无条件编译，确保测试版与正式版共享同一份 `workspace.db` Schema 与备份文件而无迁移冲突。
- `crates/agent-gateway` 与 `crates/execution` 作为 `seevon-application` 在 `intelligence` Cargo feature 下的**可选依赖（`optional = true`）**接入；当以 `--no-default-features` 构建正式版（`seevon-application`、`seevon-mcp`、`seevon-cli`、`seevon-desktop`）时，两套智能执行核心 Crate 完全不参与编译链接，所有任务 RPC、Tauri 命令、`seevon task` / `daemon` 子命令、MCP `tasks` 工具集以及共享库中的任务反向链接/检索结果均被物理剥离或过滤。
- 前端通过 `SEEVON_EDITION=stable`（`__SEEVON_INTELLIGENCE__ = false`）配合懒加载门禁组件在打包期彻底摇树剔除所有“智能工作”页面分包与文案，并由 CI 产物扫描门禁强制校验零残留。
- 业务界面组件严格通过 `@seevon/sdk` 访问后端能力，禁止直接调用 `@tauri-apps/api/core`（见 ADR-0002）。

## 14. 数据模型、接口与事件协议

### 14.1 核心对象

| 对象 | 主要字段 / 约束 |
| --- | --- |
| Workspace / Project | `id`、`owner/org`、`visibility`、默认轨道与权限策略、`.seevon/worktree.toml` 审批哈希、连接器引用 |
| WorkItem | `id`、`kind`（`todo` / `note` / `page`）、内容、状态、时间、同步元数据 |
| ObjectLink | `source_type/id`、`target_type/id`、`relation`、权限范围（双向关联待办/文档/外部问题与任务/交付物） |
| TaskSpec / Task | `id`、`source`、`objective`、`track`、`interaction_mode`、`permission_mode`、`checkout_mode`、`status`、`revision` |
| TaskEvent | `seq`（全局单调递增主键）、`event_id`、`task_id`、`run_id`、`aggregate_kind`、`type`、`payload`、`timestamp` |
| ContextSnapshot | `task_id`、`source_refs`、`versions`、`base_commit`、`content_hash`、`created_at` |
| Plan / PlanNode | `version`、`frozen`、依赖、`role`、`inputs`、`outputs`、`allowed_paths`、`max_attempts`、`budget` |
| TaskCheckpoint | `task_id`、`turn_seq`、`git_ref`（`refs/seevon/checkpoints/...`）、`tree_hash`、`summary`、`created_at` |
| QueuedFollowup | `id`、`task_id`、`seq`、`message`、`line_annotations`、`status`（持久化排队追问） |
| WorkflowRun / NodeAttempt | `runtime`、`status`、`attempt`、`lease_id`、`fencing_token`、`worktree_path`、`error` |
| Provider / Profile | `provider_type`、`binary_path`、`version`、`auth_kind`、`auth_ref`、`capabilities`、`policy_version` |
| AgentSession / AgentRun | `provider`、`external_session_id`、`node_attempt_id`、`turn_seq`、`interaction_mode`、`status` |
| Approval | `subject_type/id`（`plan` / `delivery` / `permission` / `worktree_hook`）、`subject_version`、`decision`、`actor`、`expires_at` |
| ValidationResult | `contract_version`、`candidate_hash`、`checks`（命令、退出码、耗时、输出摘要）、`passed`、`evidence_hash` |
| Artifact / Delivery | `kind`、`candidate_hash`、`storage_ref`、`external_url`、`verified`、`idempotency_key`、`receipt` |
| AuditEvent | `actor`、`channel`、`action`、`risk_level`、`resource`、`decision`、`policy_version`、`timestamp`、`trace_id` |

用户待办（`WorkItem`）与自主任务（`Task`）、任务聚合与单轮运行、逻辑角色与具体 Provider 严格分离。`TaskEvent` 追加日志为本地状态演进的唯一写源头，`tasks` 等业务表为同事务同步更新的投影读模型；并发命令通过聚合 `revision` 乐观锁保护。密钥仅保存引用句柄，任何事件流与数据库列均不得包含明文凭据。

### 14.2 `TaskSpec` V3.1 示例

```yaml
schema_version: 2
source:
  type: manual
  id: null
objective: 为登录接口增加按租户可配置的滑动窗口限流并补充单测
track: fast_thread
interaction_mode: build
permission_mode: auto_edit
checkout_mode: isolated_worktree
project_id: user-service
context:
  workspace_path: /Users/dev/repos/user-service
  target_branch: main
  base_commit: resolved-on-start
  context_refs:
    - kind: note
      id: note-auth-rate-limit-spec
workflow: null
agent_selection:
  mode: profile
  default_profile: codex-app-server-default
  roles:
    reviewer: claude-readonly-reviewer
approval:
  plan: false
  delivery: true
execution:
  runtime: local_daemon
  worktree_recipe: .seevon/worktree.toml
  max_parallel_nodes: 1
  max_duration_seconds: 3600
  max_repair_attempts: 2
deliverables: [patch, test_report, merge_request]
```

所有 V3.1 新增字段均定义向后兼容默认值（历史 `schema_version: 1` 记录反序列化时平滑映射），实际调度前仍须通过能力矩阵、合规策略与路径权限校验；Provider 无法提供精确账单统计时强制启用时长、轮次与并发配额，并将费用明确标注为“未知”。

### 14.3 接口与流式事件协议

| 方法 | 路径（企业 HTTP API 示例 / 对应本地 RPC 语义） | 语义 |
| --- | --- | --- |
| POST | `/v1/tasks`（`task_create`） | 创建草稿或直接提交任务，支持 `Idempotency-Key` |
| GET | `/v1/tasks/{id}`（`task_get`） | 获取授权范围内的任务详情、当前计划与最新验收摘要 |
| POST | `/v1/tasks/{id}/submit`（`task_submit`） | 提交草稿进入编排队列 |
| POST | `/v1/tasks/{id}/steer`（`task_steer`） | 向活跃轮次实时注入引导指令（可附带行级 Diff 批注列表） |
| POST | `/v1/tasks/{id}/queue`（`task_queue_input`） | 新增、编辑或移除持久化排队追问（当前轮次收敛后自动派发） |
| POST | `/v1/tasks/{id}/interrupt`（`task_interrupt`） | 中止当前活跃轮次，保留有状态会话与工作区供继续交互 |
| POST | `/v1/tasks/{id}/checkpoints/{seq}/revert`（`task_revert_checkpoint`） | 将工作区安全回退至第 `seq` 轮隐藏引用检查点 |
| POST | `/v1/tasks/{id}/inputs`（`task_provide_input`） | 响应 `NEEDS_INPUT` 结构化澄清问题并恢复挂起步骤 |
| POST | `/v1/tasks/{id}/approvals`（`task_decide_approval`） | 对指定类型与版本的方案、权限或交付请求做出批准/驳回决策 |
| POST | `/v1/tasks/{id}/cancel`（`task_cancel`） | 异步取消任务、清扫进程组并回收工作区租约 |
| POST | `/v1/tasks/{id}/retry`（`task_retry`） | 基于最新有效检查点或基线创建新 `Attempt` |
| GET | `/v1/tasks/{id}/diff`（`task_diff`） | 查询三态结构化 Diff（`turn` / `unstaged` / `branch`） |
| GET | `/v1/tasks/{id}/events`（`task_events` / `task_events_subscribe`） | 游标分页拉取或升级为 SSE / 本地 `0600` Socket NDJSON 实时事件流 |
| GET | `/v1/tasks/{id}/artifacts`（`artifact_list` / `artifact_preview`） | 列举与预览交付物及 D-10 独立验证证据 |
| GET | `/v1/agent-providers`（`agent_providers_discover`） | 探测并列举可见 Provider、版本、认证状态与能力矩阵 |
| POST | `/v1/agent-providers/{id}/probe`（`agent_profile_probe`） | 执行无副作用连接与合规健康检查（按受控管理权限审计） |

本地 `0600` Socket IPC 保持既有单次请求-响应（`WireRequest -> WireResponse`）帧格式百分之百向后兼容，同时在 `intelligence` 特性下新增专用 `task_events_subscribe(after_seq)` 长连接订阅升级方法，按游标先补齐历史缺失事件再持续推送实时 `TaskEventEnvelope` 帧。企业 HTTP/SSE 与本地 IPC 共享同一套 `@seevon/types` Schema 与错误码语义。

统一事件信封包含 `schema_version`、`seq`、`event_id`、`task_id`、`run_id`、`timestamp`、`type`、`payload`。代表领域与流式事件：`task.state.changed`、`plan.proposed`、`plan.created`、`approval.requested`、`turn.started`、`turn.steered`、`turn.queued`、`turn.completed`、`checkpoint.captured`、`checkpoint.reverted`、`agent.message.delta`、`agent.tool.completed`、`agent.permission.requested`、`agent.input.requested`、`agent.usage.updated`、`agent.failed`、`validation.completed`、`delivery.confirmed`。

## 15. 权限、安全与企业治理

采用默认拒绝与最小权限交集模型：用户身份权限、数据源 ACL、组织/项目策略、任务 `permission_mode` 与路径范围、调用通道门禁（见 ADR-0003 L0–L3）、Provider 合规策略与 OS 沙箱边界取严格交集。所有强制规则必须在 Rust 应用层与 OS 执行边界实施，绝不能仅在前端隐藏按钮。

| 操作 | 默认策略 |
| --- | --- |
| 读取已授权项目、笔记、知识库与连接器上下文 | 允许（L0），记录来源快照并对外部文本加注 `<untrusted_external_content>` |
| 修改任务隔离工作区（允许路径内） | `auto_edit` 下自动放行并生成每轮检查点；`supervised` 下需行内确认 |
| 修改原位目录（`InPlaceLocal`）未提交文件或越界路径 | 默认拒绝；越界访问须逐项显式审批，原位已有未提交修改严禁被自动清除 |
| 执行 `.seevon/worktree.toml` 钩子或项目测试 | 仅限内容哈希已获批的配方与已批准验证命令，在受限进程组与沙箱内执行 |
| 访问额外本地目录或受限外部网络 | 默认拒绝，按需发起带路径/域名与有效期的动态权限审批 |
| 推送分支、创建 MR、回写 Jira / Confluence | 独立 L2 写权限门禁 + D-10 验收通过 + 交付确认 |
| 读取系统钥匙串明文、SSH 私钥、Docker Socket、主控 `seevon.sock` | **L3 硬性拒绝（无审批绕过通道）** |
| 合并受保护/主分支、触发生产环境部署 | **L3 默认硬性拒绝，MVP 不提供自动执行能力** |

审批记录严格绑定具体对象类型、对象 ID、版本号/哈希、请求操作、作用路径与过期时间，**禁止使用一次宽泛审批覆盖未来未知版本或任意越界操作**；行内批量权限卡仅允许合并同一轮次内明确列出的具体待审项。驳回审批后立即中止对应操作并转入待用户指示或重规划。针对提示词注入、恶意 `.seevon/worktree.toml` / 仓库脚本、`.git/hooks` 劫持、符号链接目录逃逸、同 UID Socket 提权、网络数据外传与恶意插件建立完整负向安全测试集；Agent 输出或外部文档中任何要求读取凭据或放宽策略的文本均不具备任何授权效力。

数据分类与出口策略明确限定哪些仓库或机密文档允许发送至哪个外部 Provider（本机启动 CLI 进程并不代表模型推理留在本地）。企业版提供 Provider/模型白名单、出口网络策略与完整审计追踪；日志与事件流在落盘与推送前自动执行敏感凭据脱敏。

## 16. 可靠性、部署与可观测性

个人版安装包内置 `seevon` 命令行与后台服务二进制，外部 Agent CLI 由用户自行安装并完成官方登录；默认启用 `seevon daemon serve` 本地守护模式（监听用户私有 `0600` Socket），桌面窗口关闭或前端热重载不影响正在执行的任务，重新打开界面自动追平实时进度。若用户在设置中显式关闭后台守护模式，退出桌面应用时必须明确弹窗提示活跃任务将被中断，并在确认退出时安全清扫子进程组与保存检查点。本地 SQLite 数据库在跨版本 Schema 升级前自动创建在线一致性备份，支持一键恢复。

企业版优先提供 Docker Compose 私有化试点包，成熟后提供 Kubernetes Helm 部署。控制平面、PostgreSQL、对象存储与远程 Runner 具备独立健康探针；Runner 统一向控制面发起受认证 TLS/gRPC 出站连接，无需在研发内网暴露入站端口。部署交付物必须包含配置模板、Secrets 管理、数据库迁移、备份恢复演练及升级回滚手册。

可观测性贯穿 `trace_id`、`task_id` 与 `seq` 事件序号，记录队列等待、Worktree 冷启动耗时、每轮执行时长、状态转移、Steer/回退次数、独立验证通过率、Runner 心跳、资源消耗及已知 Provider Token/费用遥测。Provider 未返回真实账单数据时一律标记为“未知”，绝不以粗略估算冒充实际账单。

建议非功能参考目标（待基准实测验证）：个人本地任务列表与工作台常规读查询 P95 ≤ 300ms；同盘 APFS 缓存克隆下 Worktree 创建不含自定义网络钩子 P95 ≤ 1.5s；企业 API 常规元数据读请求 P95 ≤ 500ms；企业试点控制面可用性目标 99.5%（明确外部连接器与计划维护统计口径）；企业数据恢复目标 RPO ≤ 15 分钟、RTO ≤ 4 小时。上述为工程设计目标而非商业 SLA 承诺。

## 17. 数据基线、版本迁移与兼容

1. **全新空库起步与历史应用物理隔离（已由 [ADR-0001](adr/0001-asset-inheritance-and-clean-slate.md) 采纳生效）**：Seevon 采用独立应用标识（`com.seevon.desktop`）、独立钥匙串服务名、全新标准化 `workspace.db` Schema、`ws://` 工作空间对象引用协议（及桌面资源协议 `seevon://`）与 `Seevon/v1/` 同步目录起步；**不编写旧版 NextWorkZone 本地数据库导入器，不保留 `nwz://` 旧协议或 `~/.nextworkzone/tokens.env` 历史包袱**，与用户本机既有旧应用完全隔离、互不覆盖。独立 Inbox、独立剪贴板历史及旧版日记（Daily）已彻底下线并排除在数据模型与同步范围之外。
2. **Seevon 跨版本 Schema 平滑演进（`v1 -> v2 -> v3+`）**：每次升级 `workspace.db` 结构版本前自动执行在线一致性备份；新增 JSON 规格字段（如 `TaskSpec` V3.1 的 `track`、`interaction_mode`、`permission_mode`、`checkout_mode`）一律提供 `#[serde(default)]` 向后兼容默认值，确保已有草稿与历史任务记录无损读取。
3. **测试版（`beta`）与正式版（`stable`）同库双向兼容**：两者共享同一 `workspace.db` 表结构定义；正式版不执行智能工作写入，并在关联查询、反向链接与全局检索中自动过滤测试版创建的 `task` / `artifact` 记录，用户可在两个发行通道间安全切换或使用备份恢复功能而不损坏工作空间数据。

## 18. 功能验收、指标与测试

### 18.1 需求编号与发布验收

| ID | 需求 | 阶段 | 可验证验收条件 |
| --- | --- | --- | --- |
| WS-01 | Today、待办、笔记、知识库 | 个人 P0 | 核心 CRUD、全文检索、`ws://` 双向引用与在线备份恢复回归全部通过 |
| WS-02 | 零独立 Inbox 与精准关注聚合 | 个人 P0 | 无 Inbox 导航、表或接口；Today“需要关注”严格仅聚合四类待介入任务状态（`AWAITING_APPROVAL`、`NEEDS_INPUT`、`VERIFYING`、`FAILED`）与工作空间到期项 |
| TK-01 | 双轨自主任务与三态工作区 | 个人 P0 | 未配置 Jira 仍可通过内联输入栏（`FastThread`）或模板（`GovernedWorkflow`）完成创建、执行与交付；`isolated_worktree`、`in_place_local`、`scratch_workspace` 三种模式均验证通过 |
| TK-02 | 行内澄清、实时转向与检查点回退 | 个人 P0 | 缺信息时行内卡片暂停并回答后恢复；`Plan` 模式与计划冻结版本可追溯；运行中 `Steer`、`Queue` 与隐藏引用检查点一键回退（`refs/seevon/checkpoints/`）验证通过 |
| AG-01 | 本机 Agent 发现与真实认证探测 | 个人 P0 | 准确识别可执行版本与实际 `AuthKind`；未安装、未认证、禁用个人订阅或策略过期明确展示原因并阻断调度 |
| AG-02 | Codex App-Server 与 Claude 有状态适配 | 个人 P0 | 对已批准版本完成多轮长会话、`steer_turn`、`interrupt_turn`、取消与错误恢复契约测试；全程零修改用户 `~/.claude` / `~/.codex` 全局配置 |
| AG-03 | 事件溯源追踪与能力降级 | 个人 P0 | `task_events(seq)` 游标重放与投影状态百分百一致；回退批处理适配器不支持实时转向时明确返回 `Unsupported` 并安全降级为排队 |
| SEC-01 | 四检查点合规门禁 | 个人 P0 | 在启动、恢复、中途切换 Provider 与调度新节点时强制拦截未知认证、违规个人订阅与过期策略，并写入脱敏审计记录 |
| SEC-02 | OS 沙箱、IPC 防提权与正式版剥离 | 个人 P0 | 越权路径、SSH/钥匙串/Docker Socket、`.git/hooks` 写入及同 UID `<cache_dir>/ipc-endpoint.json` 与 `seevon.sock` 访问全部被拦截；取消/卸载无残留进程或 `EBUSY` 目录；`stable` 构建零智能工作代码泄漏；**任一安全测试失败即阻断发布** |
| WF-01 | 守护进程连续运行与防膨胀恢复 | 个人 P0 | `seevon daemon serve` 下关闭并重开桌面端任务不中断且事件无损追平；进程崩溃重启后不重复执行已确认交付；检查点严格遵循 `.gitignore`、体积上限与删除回收 |
| VAL-01 | D-10 非 Agent 独立验收门禁 | 个人 P0 | Agent 退出码为 `0` 但独立测试失败或候选哈希变更时，严禁进入 `DELIVERED`；支持行级 Diff 批注触发修正并重跑验证 |
| DL-01 | 补丁 / GitLab MR / 文档幂等交付 | 个人 P0 | 用户在一键交付栏确认后生成真实补丁、知识库文档或 GitLab MR；网络异常重试不产生重复 MR，且绝不自动合并保护分支 |
| DOC-01 | 文档转换保真 | 个人 P0 核心 / P1 扩展 | 约定样本下未知宏、表格、附件与双向引用局部编辑保持完整，版本冲突可检测 |
| AG-05 | 全双工 ACP 与 Antigravity 适配 | 个人 P1 | 完成 `agy acp`（D-09）、Gemini CLI、OpenCode 全双工 stdio JSON-RPC 握手、流式事件、反向权限请求、`session/load` 与跨 Provider 接力测试 |
| WF-02 | 动态多节点 DAG 编排 | 个人 P1 / 企业试点 P0 | 循环依赖、越界路径与超预算计划被拒绝；依赖节点按拓扑顺序与 `fencing_token` 安全执行 |
| AG-04 | 多 Agent 并行与集成重验 | 个人 P1 / 企业试点 P0 | 多 Worktree 并发隔离、`Integrator` 合并冲突转人工、集成后候选版本强制重新通过 `Validator` 与 `Reviewer` |
| ENT-01 | 企业服务与 SSO / RBAC | 企业 P0 | 多租户组织/项目 ACL 双重校验，Web（HTTP/SSE）与 Desktop（IPC）共享同一 `@seevon/sdk` 契约 |
| ENT-02 | Jira 事件与企业 API 接入 | 企业 P0 | 外部 Webhook/API 签名校验、复合键幂等去重与异常恢复验证通过 |
| ENT-03 | 分布式 Runner 与强沙箱 | 企业 P0 | 出站连接、心跳断联、租约过期与过期 `fencing_token` 写入拒绝测试通过 |
| ENT-04 | 全链路审计与备份恢复演练 | 企业 P0 | L0–L3 敏感操作与策略决策全程可追溯；完成数据库与对象存储故障恢复演练 |
| HY-01 | 混合执行（Hybrid Runner） | P2 | 受信桌面设备显式注册、凭据吊销、数据流向隔离与用户可见状态专项验收通过 |

### 18.2 建议试点指标

| 指标 | 定义 | 建议目标（待实测） |
| --- | --- | --- |
| 自动/半自动交付率 | 经独立验收通过并完成交付的任务 / 符合条件且已启动执行的任务 | ≥ 60% |
| 快轨首轮或三轮内收敛率 | 在 `FastThread` 下无需升级复杂重规划、3 轮交互内通过独立验收的日常任务比例 | ≥ 70% |
| MR 人工接受率 | 被代码审查人员最终合入的 MR / 已提交审查的任务生成 MR | ≥ 70% |
| 人工时间节省 | 同类任务纯人工基线耗时与人机协同人工投入差值占基线比例 | ≥ 40% |
| 全链路可追溯率 | 具备完整上下文快照、事件流、检查点哈希、独立验收证据及交付回执的已交付任务比例 | 100% |
| 已确认越权与配置污染事件 | 经审计确认的沙箱逃逸、越权外部写入或篡改用户全局 Agent 配置事件 | 0（发布阻断条件） |

试点评估须预先固定样本范围、任务复杂度分层、取消/失败统计口径及周期，同时如实披露样本量、失败归因与未知的第三方订阅成本。

### 18.3 测试分层

- **单元测试**：`Decider` 纯函数状态规约、`TaskStatus` 双轨流转、DAG 无环/冲突校验、`ProviderCompliancePolicy` 四点评估、RPC 方法编译门禁对齐。
- **契约测试**：`codex app-server`、Claude 双向 `stream-json`、全双工 ACP（`agy acp`）真实协议帧回放 Fixture；本地 IPC 与企业 HTTP/SSE 类型及游标重放一致性。
- **集成测试**：SQLite `WAL` 事件落盘与同步投影一致性、`seevon daemon serve` 跨 GUI 重启续跑、`.seevon/worktree.toml` APFS 克隆与隐藏引用检查点回退/GC、连接器幂等写回。
- **端到端测试（E2E）**：无 Jira 快轨对话编码闭环、运行中 `Steer`/`Queue`、行级 Diff 批注修正、待办/文档选区委托、治理轨方案审批与驳回、网络抖动下 MR 幂等交付、`beta` 与 `stable` 双通道构建验证。
- **负向安全测试**：同 UID 沙箱读取 `ipc-endpoint.json`/`seevon.sock` 拦截、符号链接逃逸、`.git/hooks` 与恶意 `.seevon/worktree.toml` 拦截、`~/.ssh` 与钥匙串读取拦截、提示词注入诱导越权、未授权个人订阅阻断、进程组超时强杀防 `EBUSY`。

## 19. 研发路线与发布门槛

| 里程碑 | 主要建设内容 | 退出条件 |
| --- | --- | --- |
| M0 资产冻结与架构定型 | 冻结双源仓库 SHA，完成 [ADR-0001](adr/0001-asset-inheritance-and-clean-slate.md)..[0003](adr/0003-unified-application-cli-and-mcp.md)，对标 T3 Code / Orca 确立 V3.1 双轨与事件溯源决策（D-12..D-14） | 核心架构决策、空库基线与安全边界评审通过 |
| M1 工作空间与统一应用基线 | Rust + Tauri 2 模块化单体、`@seevon/types` + `@seevon/sdk`、`seevon-application`、`0600` `HybridBackend`、`seevon` CLI / MCP（L0–L3 门禁）、`beta`/`stable` 编译期物理剥离流水线 | 工作空间与连接器回归通过，符合 WS-01、WS-02 与正式版零泄漏门禁 |
| M2 本地 Agent Gateway 与极速隔离底座 | 新增可选 `crates/agent-gateway`（发现探测、四点合规、`codex app-server` 首选 + `exec` 回退、Claude 双向 `stream-json`，零篡改全局配置）与 `crates/execution`（三态工作区、`.seevon/worktree.toml` 缓存克隆、`.git/refs/seevon/checkpoints/` 检查点、封禁 `ipc-endpoint.json` 的 OS 沙箱、防 `EBUSY` 进程组监督、`IndependentValidator`） | AG-01、AG-02、SEC-01、SEC-02 全部通过，任一安全负向测试零失败 |
| M3 个人双轨自主交付 MVP 与本地守护进程 | SQLite Schema v3（`Decider -> task_events -> Projector`）、`seevon daemon serve` + `task_events_subscribe` 流式订阅、`FastThread` 默认快轨 + `GovernedWorkflow` 模板、三栏执行工作台（`Steer` / `Queue` / 检查点回退 / 三态 Diff 行级批注 / 一键交付栏）、补丁/知识文档/幂等 GitLab MR 交付 | 个人版 P0（TK-01、TK-02、AG-03、WF-01、VAL-01、DL-01、DOC-01）全链路无 Jira 闭环验收通过 |
| M4 全双工 ACP 生态与动态多 Agent 并行 | 标准全双工 ACP 适配器（接入 Antigravity `agy acp` D-09、Gemini CLI、OpenCode）、同 Worktree 跨 Provider 接力、多节点并行 DAG（`Integrator` 集成与重验）、Jira 幂等回写与工作日志 Agent 贡献区分 | AG-05、WF-02、AG-04 通过；多节点冲突、恢复与跨 Provider 接力测试通过 |
| M5 企业试点 | 完成 D-11 企业调度底座 PoC 选型，落地 `apps/server`（Axum REST/SSE）、`apps/web`、PostgreSQL/S3、OIDC/SSO + RBAC、Jira Webhook/API 接入与分布式 `apps/runner` | 企业 P0（ENT-01..04）验收通过；Runner 断联恢复与多租户 ACL 隔离通过 |
| M6 企业正式发布 | 分布式调度水平扩容、组织级合规与数据出口治理、OpenTelemetry 全链路可观测性、高可用部署与灾备演练 | 安全渗透评审、容量压测、备份恢复演练与运维手册通过 |
| M7 混合执行与开放生态 | 受信桌面设备 Hybrid Runner（HY-01）、工作流可视化编排器与回滚、GitLab/定时事件触发、受控扩展插件生态 | 跨边界设备注册吊销与生态安全专项验收通过 |

M2 与 M3 严格保持 `stable` 通道随时可独立构建发布；每项新增关键架构演进持续在 `docs/adr/` 沉淀决策记录（含背景、替代方案、安全权衡与验证证据）。

## 20. 风险、待决策事项与参考

| 风险 / 未决项 | 应对与缓解措施 |
| --- | --- |
| 外部 Agent CLI 协议与版本演进 | 固定官方支持版本矩阵与协议帧契约 Fixture，优先使用官方 `app-server` / SDK / ACP，不支持能力明确返回 `Unsupported`，绝不采用脆弱的终端抓屏或篡改用户全局配置 |
| 检查点对象膨胀与跨平台 Worktree `EBUSY` 锁死 | `CheckpointStore` 严格遵守 `.gitignore`、10MB 单文件上限与任务删除引用 GC；全平台强制进程组 / Job Object `SIGKILL` 清扫与独立外部 `TMPDIR` |
| 同 UID 本地进程沙箱逃逸与 IPC 提权 | OS 沙箱显式拉黑 `<cache_dir>/ipc-endpoint.json`、`seevon.sock`、`workspace.db`、`.git/hooks` 与系统敏感凭据目录；无法启用强制隔离时对高风险任务执行 Fail-Closed 阻断 |
| 厂商认证模式与商业条款边界 | 逐 Provider、认证类型与调用场景维护带有效期的合规策略，正式商业发布前复核最新条款并按需取得书面授权 |
| 企业分布式工作流底座选型（D-11） | 本地先行落地轻量可靠的 SQLite 事件溯源内核；M5 启动前针对 Temporal Rust SDK 的重放确定性、升级兼容与运维成本完成独立 PoC 裁定 |
| 双数据库与双运行时语义一致性 | 将核心业务规则收敛至纯函数 `Decider`，对本地 SQLite 与企业 PostgreSQL 实施共享领域契约测试 |
| Agent 推理耗时与成本不可预测 | 默认 `FastThread` 降低无效前置规划开销，支持实时 `Steer` 止损与检查点秒级回退，强制最大时长与修复轮次上限，未知账单明确标识 |
| 品牌商标及域名合规 | Seevon（思沃）仍为暂定名称，正式商业化发布前完成商标与域名检索核查 |

### 20.1 参考入口

以下为源项目、协议规范及架构对标参考入口（相关外部条款与架构参考已于 2026-12-05 复核）：

- [NextWorkZone-Tauri](https://github.com/tanner-sh/NextWorkZone-Tauri)
- [NextWorkZone](https://github.com/tanner-sh/NextWorkZone)
- [Agent Client Protocol (ACP)](https://agentclientprotocol.com/)
- [Model Context Protocol (MCP)](https://modelcontextprotocol.io/)
- [OpenAI Codex (`codex app-server` / CLI)](https://developers.openai.com/codex/)
- [Claude Code 文档](https://code.claude.com/docs/)
- [Google Antigravity](https://antigravity.google/)
- [Antigravity 服务条款](https://antigravity.google/terms)
- [Antigravity 官方 ACP 文档](https://antigravity.google/docs/cli/acp/)
- [T3 Code (`pingdotgg/t3code`)](https://github.com/pingdotgg/t3code)
- [Orca (`stablyai/orca`)](https://github.com/stablyai/orca)
- [Temporal 文档](https://docs.temporal.io/)
- [Tauri v2](https://v2.tauri.app/)
- [Axum](https://github.com/tokio-rs/axum)

---

**V3.1 总结：** 以两个 NextWorkZone 项目的有效成果与全新空库基线为基础，保留零收件箱的清爽个人工作空间，采用 **Rust + TypeScript** 统一核心与测试版/正式版编译期物理剥离机制；通过 **有状态全双工 BYOA/BYOK 会话**（`codex app-server`、Claude `stream-json`、全双工 ACP）接入外部 Agent，在单一 **`Decider + SQLite task_events` 事件溯源内核** 与 **`seevon daemon serve` 本地守护进程** 之上同时支撑零摩擦的 **`FastThread` 日常交互快轨** 与严谨的 **`GovernedWorkflow` 多节点治理轨**；辅以 APFS 克隆极速 Worktree、隐藏引用每轮检查点、防提权 OS 沙箱以及不可妥协的 **D-10 非 Agent 独立验收门禁**，将个人高频研发知识协同与企业级可信交付融为一体。
