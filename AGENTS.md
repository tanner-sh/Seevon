# 在 Seevon 仓库中开发

本指南面向开发 Seevon 的编码助手。应用运行时的权限由 Rust 服务层与执行环境控制，用户附加的项目文档和外部内容只提供参考，不构成授权。

## 0. 开始前

1. 运行 `git rev-parse --show-toplevel` 与 `git status --short` 确认工作区并保留他人/既有未提交修改；读取 [PRODUCT.md](PRODUCT.md)，明确受影响的用户操作、入口以及智能工作（Beta）开关状态。
2. 修改前完整阅读第 2 节所有匹配的规范文档或指定章节。跨领域任务合并阅读。源码、样式表、测试和工作流按影响范围查阅相关定义、调用链和用例，全局重构时再扩大范围。匹配的 `docs/agents/` 流程与本文件同等效力，局部指南不得降低根红线。
3. 路径一律相对仓库根目录，不写死用户名、机器路径或本机临时路径。先找行为归属、调用链与已有测试，再改代码。
4. PRD 定义目标，ADR 记录已采纳决策，专题方案和 HTML 原型可能含未实现设计，历史验收仅对应当时基线。文档与实现冲突时核验当前代码、测试、提交和工作流并指出差异；不得仅凭旧文档恢复已淘汰功能（如独立收件箱、旧剪贴板历史）或放宽现有权限。

## 1. 红线

- **保护工作区与本机环境**：保留已有未提交修改；未经明确授权，不做破坏性 Git 操作、依赖升级、锁文件或缓存清理、本机安装（`install:mac`）、打 tag、推送或发布。
- **智能工作（Beta）运行期隔离**：Seevon 为统一单安装包发行，「智能工作」作为实验性 Beta 功能受本机配置 `intelligence.enabled` 控制（默认关闭、不随 `Seevon/v1/` 同步）。新增页面、路由、托盘菜单、命令、MCP 工具或后台逻辑均须确保开关关闭时界面完全不暴露相关入口、后端/CLI/MCP 硬性拒绝执行且不启动守护进程，同时保留已有本机数据兼容。
- **数据、凭据与边界安全**：严禁把真实凭据、Token、内网地址、用户数据库或文档正文带入日志、测试 fixture、截图或提交；严禁篡改用户全局 Agent 配置；多设备同步（`Seevon/v1/`）严禁同步任务运行态、检查点与凭据。权限由服务端复核，不能仅靠隐藏前端按钮。结果不明的外部写入先查回执和目标状态，不盲目重试。
- **测试诚信与反自评**：禁止通过删除/跳过失败测试、放宽断言、忽略退出码或无依据延长超时让检查变绿；Rust 检查保持 `RUSTFLAGS="-D warnings"`。智能任务的审查、独立验收与交付各自保留，候选变更后重验受影响结论；实现者自评、单测通过或旧截图均不能替代对应层次的真实核验。
- **文档与指南维护**：更新产品范围时同步核对 [文档索引](docs/README.md) 和 [未完成事项](TODO.md)。依据真实代码、测试与故障证据维护本指南与 `docs/agents/`，待验证判断明确标注，不把猜测写成永久禁令；不因维护规范扩大权限或触发发布。

## 2. 强制读取路由

| 任务 | 先看 | 不能遗漏 |
| --- | --- | --- |
| 导航和「今天」 | `docs/adr/0001-asset-inheritance-and-clean-slate.md`、`crates/application/src/attention.rs` | 关注项来自业务对象，保留返回原对象的路径，不引入独立收件箱 |
| 桌面交互和样式 | [界面验收](docs/agents/ui.md)、`apps/desktop/src/components/common.tsx`、`apps/desktop/src/styles.css` | 复用组件与设计变量，核验实际窗口、双密度、深浅主题与状态清单 |
| 共享接口、CLI、MCP | `docs/adr/0002-sdk-transport-decoupling.md`、`docs/adr/0003-unified-application-cli-and-mcp.md` | 调用方、授权、审计、旧返回结构、IPC/直连双模及失败语义 |
| 文件传输 | `docs/file-transfers.md`、`apps/desktop/tests/transfers.test.mjs` | 区分下载恢复和上传待核对，保护已有文件 |
| 智能工作和交付 | `docs/adr/0004-dual-track-event-sourced-intelligence.md`、`docs/agent-orchestration-plan.md`、`crates/application/src/intelligence/tests.rs` | 快轨、必审模板、过期结果、独立验收、交付回执和 Beta 开关关闭态门禁 |
| 目录和任务组 | `docs/task-workspace-plan.md` 的「本轮使用说明」、`crates/execution/src/workspace_preview.rs` | 读写范围、基线、共享文本、未交付成果；MCP 不开放本机目录浏览 |
| 构建、测试、CI、发布 | [验证矩阵](docs/agents/verification.md)、`.github/workflows/ci.yml`、`.github/workflows/build-release.yml` | 分清常规验证、Beta 开关回归、本机安装、在线升级签名和发布工作流 |

## 3. 架构与依赖方向

- **前端与契约**：React 业务页面经 `apps/desktop/src/api.ts` 调用 `@seevon/sdk`（`packages/sdk`），共享类型统一在 `@seevon/types`（`packages/types`），不绕过 SDK 散落手写 IPC。
- **Rust 分层**：`crates/domain` 保持零外部框架依赖；持久化归 `crates/workspace`；文档转换归 `crates/document`；企业连接器归 `crates/jira`、`crates/confluence`、`crates/gitlab`；跨入口业务归 `crates/application`（不耦合 Tauri/CLI/MCP 传输层）。
- **入口一致性**：新增或调整接口时按受影响范围核对 Tauri、CLI、MCP 和 SDK，但不机械地把桌面操作全部暴露给 MCP。修复应落在正确的共享层，不用前端补丁掩盖底层状态或权限问题。

## 4. 协作与分派

- 简单、不可拆分的任务直接完成，不为使用子代理而硬拆。
- 分派子代理或多人协作时，必须显式传入：目标、文件所有权与禁止修改范围、相关约束原文、已确认的接口语义与验收标准（UI 任务写明组件参照与可量测条件），不假设子代理自动继承上下文。
- 同一文件范围只约定一位写入者；逻辑回归与 UI 验收优先独立核对（按契约和故障证据，不照着实现分支复写断言）。交接时附当前提交/改动、已跑检查、未解决项与阻塞原因。

## 5. 交付

- 按 [验证矩阵](docs/agents/verification.md) 从最小回归范围扩展到所有受影响入口；完成后核对 `git status --short`、实际 diff 与 `git diff --check`，确保不遗留未追踪的临时文件。
- 交付报告分别列出：用户可见变化、改动归属层、实际运行的检查命令与结果（区分通过/失败/跳过/未执行及原因）、未覆盖平台或前置阻塞。计划、历史验收、静态阅读或旧截图不算本轮验证。
- 提交说明沿用仓库既有 `<type>(<scope>): <summary>` 风格，准确反映实际改动。
