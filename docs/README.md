# Seevon 文档索引

产品原则见根目录 [PRODUCT.md](../PRODUCT.md)，仓库开发与 Agent 规范见 [AGENTS.md](../AGENTS.md)，对外功能与上手说明见 [README.md](../README.md)。

> **阅读与证据规则**：代码实现状态、构建/单测结果、桌面宿主或真实环境验收属于三类不同结论；历史基线记录与交互原型不代表当前工作树已实现或已验收。文档与实现冲突时以当前代码、测试和工作流为准，并标明过期内容。

[当前待办](../TODO.md)按待实现、待验证与待决策分类。编排计划中的排期保留原始假设，现行进度见各方案文首。

## 产品规格与架构决策

- [PRD.md](PRD.md)：Seevon V3.1 产品需求规格说明书及统一架构设计（完整目标规格与里程碑）。
- [ADR-0001](adr/0001-asset-inheritance-and-clean-slate.md)：双项目资产继承、彻底去除 Inbox 与全新空库起步。
- [ADR-0002](adr/0002-sdk-transport-decoupling.md)：前后端统一 `@seevon/sdk` 与传输层解耦。
- [ADR-0003](adr/0003-unified-application-cli-and-mcp.md)：统一应用层 `seevon-application`、混合本地 IPC 与 CLI / MCP 双入口。
- [ADR-0004](adr/0004-dual-track-event-sourced-intelligence.md)：单内核双轨编排、事件溯源状态引擎与零污染有状态 Agent 接入。

## 开发与验收规范（`docs/agents/`）

- [桌面界面规范与验收](agents/ui.md)：现有组件参照、`styles.css` 设计变量约束、双密度/深浅主题与视觉验收清单。
- [验证矩阵、CI 排查与发布边界](agents/verification.md)：按改动分层的验证起点、Stable/Beta 双版本核验、CI 排查与发布约束。

## 专题方案与原型

- [文件传输设计](file-transfers.md) · [交互原型](prototypes/transfers.html)：Jira / Confluence 附件队列、续传条件与异常核对。
- [Beta 只读调研与关联追问](PRD.md#52-任务创建与-taskspec-v31-交互模型) · 调研模式、回答归档、引用核对和副本回收。
- [任务委托方案 v1](task-launch-plan.md) · [交互原型](prototypes/task-launch.html) · 桌面 Beta 的统一委托入口、按需配置、工作区提示、方案审批与验证记录。
- [智能体编排改进计划 v1](agent-orchestration-plan.md) · [交互原型](prototypes/orchestration.html)：Beta 多节点编排、必审模板、用户答复路由与合并冲突保护。
- [自主任务工作区优化方案 v1](task-workspace-plan.md) · [交互原型](prototypes/task-workspace.html)：目录预检、[任务组规范推荐与共享](task-workspace-plan.md#本轮使用说明)、Git 子目录执行、文件副本与写回保护（原型含尚未上线设计，现状以文内「本轮使用说明」为准）。

## 审查与验收记录（历史基线）

以下记录保留当时提交基线的审查结论、复现步骤与实测范围，不自动关闭未验证场景：

- [2026-12-13 全仓审查与性能优化方案](reviews/2026-12-13.md) · [分阶段优化与验收记录](reviews/2026-12-13-implementation.md)
- [2026-12-17 智能体编排基线与异常复现记录](reviews/2026-12-17-orchestration.md) · [编排实施与验收记录（含阶段 D）](reviews/2026-12-17-orchestration-implementation.md)

## 许可与静态资源

- [NextWorkZone 原始 MIT 许可](licenses/NextWorkZone-MIT.txt)
- `docs/assets/`：文档配图资源。

## 维护规则

- 新增专题方案、ADR 或验收记录时同步更新本索引，并保持相对链接有效。
- 方案变更或部分落地时，在文首写清当前进度与未实现边界，避免把原型或待办写成现状。
- 淘汰旧文档或归档历史记录时，保留未决风险与适用基线说明，不得以旧行号、本机绝对路径或旧截图替代当前核验。
