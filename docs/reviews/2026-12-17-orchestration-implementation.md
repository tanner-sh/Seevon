# 智能体编排阶段 A–C 实施与验收记录

2026-12-17 · 基线 `21be0a4` · macOS · [产品计划](../agent-orchestration-plan.md) · [异常基线与复现记录](2026-12-17-orchestration.md)

本次改动位于本地工作区，未安装、发布或打开现有用户数据库。所有自动化测试、对照计时与重复故障注入均使用本地临时 Git 仓库、独立 SQLite 临时目录与模拟 Claude 流式协议 Agent，**不包含真实大模型调用、真实凭据或真实用户试点数据**。

## 1. 阶段 A–C 改动与自动化覆盖

| 阶段 | 核心改动 | 主要代码入口 | 自动化验证 |
| --- | --- | --- | --- |
| A · 交付与恢复 | 区分完成、中断、失败与结果未知；必审模板（`parallel-fullstack-v1`、`dynamic-v1` 及含 Reviewer 的受控图）强制核验绑定候选哈希与计划版本的结构化审查结论；问答与工具申请绑定到 `NodeAttempt` 与独立 `request_id`，区分已记录 / 已送达 / 待核实 / 已过期并支持幂等重放；并行分支先在临时工作区集成，冲突时主候选保持不变并保全双方子工作区与分支；重启核对遗留运行尝试并拒绝旧尝试迟到回报 | [coordination.rs](../../crates/domain/src/coordination.rs)、[decider.rs](../../crates/domain/src/decider.rs)、[worktree.rs](../../crates/execution/src/worktree.rs)、[orchestrator.rs](../../crates/application/src/intelligence/orchestrator.rs)、[coordination.rs](../../crates/application/src/intelligence/orchestrator/coordination.rs) | `dag_requires_explicit_review_completion`（R1）、`dag_blocks_rejected_review`（R2）、`dag_routes_input_to_own_session`（R3）、`dag_preserves_both_sides_of_conflict`（R4）、`dag_replies_are_scoped_and_idempotent`、`dag_retry_only_restarts_failed_review`、`dag_rejects_late_report_and_stale_hash`、`dag_reopen_reconciles_running_attempt_and_retains_outputs`、`dag_cancel_closes_pending_children`、`dag_time_budget_keeps_unconfirmed_workspace` |
| B · 工作台协作 | 审批顺序改为只读 Planner 先生成具体方案再由人工审批冻结，退回后旧批准失效；「今天」聚合任务级阻塞节点与待处理项；工作台新增依赖层级、节点列表、节点定向答复、定向返工（未解决意见跨版保留并阻断交付，仅人工显式解决后放行）、节点用量覆盖（已知 / 部分费用未知 / 未知）与工作区资源预览/补丁导出/受保护回收（存在未跟踪个人文件时拒绝清理）；桌面、SDK、CLI、MCP 共用 `task_coordinate` 校验，且 RPC 区分可安全重试的只读预览与不可盲重试的写操作 | [attention.rs](../../crates/application/src/attention.rs)、[actions.rs](../../crates/application/src/intelligence/orchestrator/actions.rs)、[rpc.rs](../../crates/application/src/rpc.rs)、[commands_ws.rs](../../crates/cli/src/commands_ws.rs)、[tools.rs](../../crates/mcp/src/tools.rs)、[CoordinationPanel.tsx](../../apps/desktop/src/pages/intelligence/CoordinationPanel.tsx)、[workflowView.ts](../../apps/desktop/src/pages/intelligence/workflowView.ts)、[TaskWorkbench.tsx](../../apps/desktop/src/pages/intelligence/TaskWorkbench.tsx) | `dag_rework_blocks_until_explicit_resolution`、`dag_cleanup_protects_untracked_files_and_replays_receipts`、`attention::tests::today_attention_respects_intelligence_feature_gate`、前端 [coordination.test.mjs](../../apps/desktop/tests/coordination.test.mjs) 7 项状态与展示单测、RPC/MCP/CLI 权限与通道回归 |
| C · 动态分工 | 调度器按依赖就绪派发并按输入/基线提交版本复用已完成节点；`dynamic-v1` 支持动态规划提案与运行中改计划（退回、重批、增量追加测试节点并复用既有开发节点，变更影响全栈时重新审查与验收）；严格校验路径越界、循环依赖、写路径重叠与节点预算，拒绝非法计划；支持节点间定向读取直接上游产物，保留快轨直达路径不增加强制审批 | [planning.rs](../../crates/application/src/intelligence/orchestrator/planning.rs)、[schedule.rs](../../crates/application/src/intelligence/orchestrator/schedule.rs)、[workflow.rs](../../crates/domain/src/workflow.rs) | `dag_revise_approve_and_reuse`、`planning::tests::dynamic_graph_is_bounded_and_owned_by_the_host`、`fast_thread_e2e_streaming_ipc_diff_annotation_revert_val01_and_idempotent_delivery`、`governed_workflow_parallel_dag_integrates_sub_worktrees_and_passes_independent_validator` |
| D · 进阶编排（原试点后 4 项） | 1) **拖拽式工作流编辑器**：支持在工作流页与任务工作台拖拽连线、按阶段列重排并行/串行、实时校验无环与写路径隔离，直出 `editPlan` / `customNodes` 无需经过 LLM 规划；2) **同题多方案比较（`compare-candidates-v1`）**：同基线并行生成互斥方案 A/B，各自独立跑 D-10 验收并对比补丁与指标，仅人工手选后合入主候选（MCP 禁止代选）；3) **多仓库任务组**：跨 1–8 个仓库编组创建，逐仓展示状态、D-10 验收/CI、MR 链接、错误与“仅重试失败仓库”；4) **资源自动休眠与会话续接**：支持按 `idle_hibernate_seconds` 自动或手动休眠释放节点进程、保留工作区与会话 ID、阻止误清理，唤醒时明确标识 `恢复原会话` / `携带摘要新开` | [groups.rs](../../crates/application/src/intelligence/orchestrator/groups.rs)、[WorkflowEditor.tsx](../../apps/desktop/src/pages/intelligence/WorkflowEditor.tsx)、[workflowGraph.ts](../../apps/desktop/src/pages/intelligence/workflowGraph.ts)、[TaskGroupsPanel.tsx](../../apps/desktop/src/pages/intelligence/TaskGroupsPanel.tsx)、[CoordinationPanel.tsx](../../apps/desktop/src/pages/intelligence/CoordinationPanel.tsx) | `dag_auto_hibernate_preserves_worktree_and_wakes_with_resume_event`、`dag_compare_candidates_evaluates_both_and_promotes_selected_only`、`dag_visual_editor_edit_plan_validates_and_runs_without_llm_planner`、`multi_repo_task_group_tracks_repos_and_retries_only_failed`、前端 [coordination.test.mjs](../../apps/desktop/tests/coordination.test.mjs) 新增 2 项（共 9 项） |

## 2. 本地受控实验结果（模拟 Agent，与真实试点分开记录）

### 2.1 固定模板 vs 动态方案配对对照（10 组）

在本地临时 Git 仓库中串行运行 `controlled_orchestration_comparison`，共 10 组配对，奇偶轮次交替先后顺序。两组均锁定同一仓库基线、模拟 Agent、`max_parallel_nodes = 2`、同一 Python 独立验收脚本、`plan_required = true` 与 `delivery_required = true`。

| 方案 | 通过 / 总数 | 中位耗时 (P50) | 最小 / 最大耗时 | 开发尝试数 | 交付前核验与保护 |
| --- | --- | ---: | ---: | ---: | --- |
| 固定模板 `parallel-fullstack-v1` (`sample-fixed`) | 10 / 10 | 895.5 ms | 892 / 996 ms | 每次 2 个 | 10/10 候选核验通过，确认前产物数均为 0 |
| 动态方案 `dynamic-v1` (`sample-dynamic`) | 10 / 10 | 995.0 ms | 895 / 998 ms | 每次 2 个 | 10/10 候选核验通过，确认前产物数均为 0 |

原始各轮耗时（ms）：
- `sample-fixed`：994、895、944、892、893、945、893、896、996、895
- `sample-dynamic`：995、944、998、897、997、996、995、998、945、895

> [!NOTE]
> 上述约 100 ms 差异反映的是模拟 Agent 零推理耗时下的本地规划解析、动态图校验与审批流转开销，用于验证功能等价与平台开销可控，**不能用于推断真实模型下的多节点加速收益或真实费用增幅**。

### 2.2 重复故障注入矩阵（5 类 × 4 轮 = 20 次）

串行运行 `controlled_fault_injection_matrix`，对 5 类故障各重复注入 4 轮：

| 故障类别 | 用例 | 通过 / 总数 | 中位耗时 | 产物保全 | 无关节点免重做 |
| --- | --- | --- | ---: | --- | --- |
| 断连 / 审查进程异常退出后重试 | `retry` | 4 / 4 | 1,257.0 ms | 4 / 4 | 4 / 4（仅重跑审查，2 个开发节点保持 `attempt=1`） |
| 重启 / 失联运行尝试核对 | `reopen` | 4 / 4 | 1,004.0 ms | 4 / 4 | 4 / 4（失联审查记为 `unknown` 阻断交付，开发工作区完整留存） |
| 并行合并冲突 | `conflict` | 4 / 4 | 702.5 ms | 4 / 4 | 4 / 4（主候选维持基线，双方子工作区与分支均保留，零误交付） |
| 迟到回报与过期哈希 | `late` | 4 / 4 | 949.0 ms | 4 / 4 | 4 / 4（旧尝试审查结论与旧尝试记录均被拒绝，交付阻断） |
| 同号请求逆序答复与重复点击 | `dual` | 4 / 4 | 1,011.5 ms | 4 / 4 | 4 / 4（重复提交幂等、冲突答复被拒，双开发节点各执行 1 次） |
| **合计** | **5 类 × 4 轮** | **20 / 20** | — | **20 / 20** | **20 / 20** |

原始耗时（ms）：
- 第 1 轮：`retry` 1305、`reopen` 1009、`conflict` 703、`late` 947、`dual` 1024
- 第 2 轮：`retry` 1255、`reopen` 1004、`conflict` 702、`late` 951、`dual` 1054
- 第 3 轮：`retry` 1257、`reopen` 1004、`conflict` 712、`late` 946、`dual` 974
- 第 4 轮：`retry` 1257、`reopen` 1004、`conflict` 698、`late` 982、`dual` 999

## 3. 全量质量、双版本与隔离回归

| 检查项 | 结果 | 说明 |
| --- | --- | --- |
| Rust 全仓测试（Beta，全特性，`RUSTFLAGS="-D warnings"`） | 257 通过 / 0 失败 / 3 忽略 | 3 项忽略为本地受控配对对照、20 次重复故障矩阵（均已单独跑通）及本机真实 Agent 冒烟用例 |
| Rust 裁剪测试（Stable，`--no-default-features`，`RUSTFLAGS="-D warnings"`） | 78 通过 / 0 失败 | 覆盖 `seevon-application`、`seevon-mcp`、`seevon-cli`、`seevon-desktop` |
| 前端单元与状态测试（`npm run test:ui`） | 23 通过 / 0 失败 | 含 [coordination.test.mjs](../../apps/desktop/tests/coordination.test.mjs) 9 项 |
| Beta / Stable 严格 Clippy（`-D warnings`） | 通过 | Beta 全仓与 Stable 裁剪均零告警 |
| `cargo fmt --all -- --check` 与 `git diff --check` | 通过 | 零格式与空白差异 |
| 双版本前端构建与 Stable 关键词隔离检查 | 通过 | `SEEVON_EDITION=stable` 产物不含 `自主任务`、`交给 Seevon`、`WorkflowsPage`、`AgentsPage`、`CoordinationPanel`、`WorkflowEditor`、`TaskGroupsPanel` |

### 3.1 本机真实 Agent 实机探测记录（`real_local_agent_e2e_smoke`）

在隔离临时仓库与完整 macOS Seatbelt（SEC-02）沙箱下，对本机已安装的真实 Agent CLI 进行了实机链路实测：

- **Codex CLI（`codex-cli 0.178.0`，`codex-app-server`）**：自动发现、沙箱启动、协议握手、`thread/start` 与 `turn/start` 全链路均已打通（耗时 3,019 ms）；请求已真实送达上游服务，因当前账号处于 5 小时额度上限（至 16:34 重置），上游返回限额提示并被编排器正确透传至 `WorkflowRun.error`，任务安全进入 `FAILED`、零误放行。额度恢复后可直接执行下述复测命令采集完整真机耗时与 token/费用。
- **Antigravity CLI（`agy 1.5.32`，`acp-stdio-v1`）**：自动发现与 ACP `initialize` 协议握手成功（506 ms）；由于 Seevon SEC-02 Seatbelt 沙箱按安全策略默认禁止子进程读取 `~/Library/Keychains`，依赖 macOS 钥匙串的个人 OAuth 登录在沙箱内会返回 `Authentication required`（沙箱外 `session/new` 正常通过）。若需在强沙箱内运行 `agy`，建议使用 BYOK `GEMINI_API_KEY`。

### 复测命令

macOS 默认终端文件描述符上限常为 `256`，并发执行全部 15 项端到端任务集成测试时可能触发 `Too many open files (os error 24)`，复测前建议将上限调至 `2048`（或指定 `--test-threads=4`）：

```sh
cargo fmt --all -- --check
git diff --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy -p seevon-application -p seevon-mcp -p seevon-cli -p seevon-desktop --all-targets --no-default-features --locked -- -D warnings
npm run test:ui
SEEVON_EDITION=stable npm run build
! grep -rnE "自主任务|交给 Seevon|WorkflowsPage|AgentsPage|CoordinationPanel" apps/desktop/dist/
SEEVON_EDITION=beta npm run build
(
  ulimit -n 2048
  export NO_PROXY="127.0.0.1,localhost,::1" no_proxy="127.0.0.1,localhost,::1"
  export RUSTFLAGS="-D warnings"
  cargo test --workspace --locked --no-fail-fast
  cargo test -p seevon-application -p seevon-mcp -p seevon-cli -p seevon-desktop --no-default-features --locked --no-fail-fast
  cargo test --offline --locked -p seevon-application --lib intelligence::tests::controlled_ -- --ignored --nocapture --test-threads=1
  # 需本机已登录且有可用额度的 Codex CLI 或 BYOK 凭据：
  cargo test --offline --locked -p seevon-application --lib intelligence::tests::real_local_agent_e2e_smoke -- --ignored --nocapture --test-threads=1
)
```

## 4. 仍需真实环境与真实用户试点验证的部分

以下项目属于[计划 §6 试点判定口径](../agent-orchestration-plan.md#6-试点如何判断值得继续)，**尚未由本次本地模拟实验覆盖**，需在下一阶段受控真实试点中逐项采集：

1. **真实模型下的多节点收益与费用对照**：在真实业务仓库与真实 Agent Provider（Claude Code / Codex / ACP）上，选取 10 组难度相近的跨模块任务轮换运行固定模板与动态方案，测量真实端到端耗时、人工分钟、返工次数、验收通过数与可比费用变化（目标：耗时中位数降低 ≥ 20%、验收不降、已知可比费用增幅 ≤ 25%）。
2. **真实用户介入效率测试**：邀请 5 名试用者各处理 2 次阻塞场景，实测在真实桌面 WebView 中从「今天」定位阻塞节点并完成答复或定向返工的耗时（目标：≥ 9/10 次在 30 秒内完成），并记录真实适配器的答复送达延迟。
3. **日常快轨体验保护**：取 10 个真实日常快轨任务，验证无新增强制审批且真实首次响应中位耗时回退不超过 10%。
4. **真实外部系统与跨平台联调**：真实 GitLab MR / Jira 评论 / Confluence 外部回写与回执核对、真实进程意外断连/网络抖动下的长时运行、完整 Tauri 安装包在 macOS 与 Windows（路径分隔、工作区清理锁、进程终止语义）上的实机验证。
