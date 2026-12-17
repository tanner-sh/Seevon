# 智能体编排基线与异常复现记录

2026-12-17 · Seevon `21be0a4` · macOS · [返回产品计划](../agent-orchestration-plan.md) · [实施与验收记录](2026-12-17-orchestration-implementation.md)

## 试验范围

在原工作区运行下列已有测试。领域层 12 项、智能工作应用层 2 项通过。后者覆盖快轨交付与并行工作区集成的正常流程，使用模拟 Agent。

```sh
cargo test --offline --locked -p seevon-domain --lib
cargo test --offline --locked -p seevon-application --lib intelligence::tests::
```

随后从同一提交导出临时副本，仅在副本中扩展[并行研发测试](../../crates/application/src/intelligence/tests.rs#L590)。使用原有 `parallel-fullstack-v1`、本地临时 Git 仓库、两个并行名额、模拟 Claude 流式协议、真实 Git 合并及独立 Python 检查。每组单独运行任务，四组串行执行，完整重复三轮，三轮观察结果一致。下列记录是行为复现，未将异常行为当作产品验收通过。

沿用测试中的 `plan_required=false` 与 `delivery_required=false`，交付范围仅限本地补丁与测试报告。[快轨新建表单](../../apps/desktop/src/pages/intelligence/FastThreadComposer.tsx#L190)默认要求交付确认。试验没有调用真实模型、发布代码或创建 MR，无法据此推算线上发生频率，也没有证明可以绕过人工确认。

## 四个应先补齐的回归用例

| 编号 | 在原模拟脚本中改动一处 | 三轮均观察到 | 修复后应断言 |
| --- | --- | --- | --- |
| R1 审查异常退出 | 识别到只读审查节点后立即 `sys.exit(17)`，不发结果帧 | 审查记录为 `succeeded`，摘要为“轮次执行完成”。独立检查通过，任务为 `DELIVERED`，本地产物 2 份 | 无有效完成帧时记录失败或结果待核实。要求审查的任务禁止交付，保留候选版本，只重试审查 |
| R2 审查要求修改 | 审查节点正常返回结果帧，正文明确表示“接口契约不兼容，拒绝本次候选” | 该意见被记录为成功摘要，独立检查通过，仍生成两份产物并进入 `DELIVERED` | 会话可正常完成，审查结论必须另存。必审模板遇到要求修改或没有可校验结论时均不得放行 |
| R3 用户答复 | 后端节点发出一次 `AskUserQuestion`，父任务进入 `NEEDS_INPUT` 后立刻通过 `provide_input` 回答 | 父任务回到 `RUNNING`。模拟节点在 3 秒内未收到标准输入回调，随后主动返回错误，任务失败 | 答复有明确目标与送达状态。原节点收到一次正确答复后继续。适配器未确认时显示待确认，其他节点不代收 |
| R4 合并冲突 | 让前端在写界面文件之外，也把 `crates/api.rs` 的同一行改成与后端不同的内容 | 任务正确失败，交付 0 份。两个开发节点仍标成功，但记录的两个子工作区及本地分支都已不存在 | 冲突时可查看双方版本、导出或继续解决。保留可访问的提交引用或等价的可恢复产物，人工确认前不得销毁唯一副本 |

R2 反映的是缺少机器可判定的审查决定。不能靠搜索“拒绝”或“通过”等自然语言关键词放行。R4 的观察对象是工作区和分支，未检查 Git 底层不可达对象，不能断言所有内容永久丢失。

### 如何复现

1. 从基线测试复制四个独立用例，给函数各取唯一名称。保持建库、角色路由、验证脚本与权限配置不变。R1、R2 将判断 `"当前节点职责：` 加上审查标题“独立只读语义审查”，置于模拟 Agent 的默认分支前。R4 在前端分支多写一行 `pathlib.Path("crates/api.rs").write_text("conflicting line")`。
2. R3 在后端输出结果前发送下面的单行 JSON 并刷新输出。Rust 侧等待 `NeedsInput`，调用 `ctx.intelligence().provide_input(&task_id, answers, None)`，其中 `answers` 为 `q1 → v2`。模拟端用 `select.select` 限时读取标准输入，若 3 秒无输入则返回 `is_error=true` 的结果帧。此时间窗只用于本地实验。
3. 替换原测试只等 `Delivered` 的断言。等待失败或交付，若先看到 `Verifying` 则继续读取最终工作台视图。记录 `task.status`、`node_attempts`、`latest_validation` 与 `artifacts`。在临时目录释放前检查 `worktree_path` 及 `git rev-parse --verify refs/heads/<branch_name>`。修复后按表中最后一列改写断言，允许等待人工决策的新状态。

```json
{"type":"control_request","request_id":"req-test","request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","input":{"questions":[{"question":"接口版本？","id":"q1"}]}}}
```

## 代码定位

| 范围 | 当前实现与待验证风险 |
| --- | --- |
| 结束信号 | [会话事件处理](../../crates/application/src/intelligence/orchestrator.rs#L2756)在中断或事件流结束时可返回 `Ok`。[节点执行](../../crates/application/src/intelligence/orchestrator.rs#L2321)将正常返回记为成功。R1 实测了异常退出，中断分支仍需单测 |
| 审查与交付 | [模板](../../crates/domain/src/workflow.rs#L159)包含审查节点。[统一验收](../../crates/application/src/intelligence/orchestrator.rs#L2192)与[交付检查](../../crates/application/src/intelligence/deliverable.rs#L140)已有独立测试及哈希约束，缺少同版本的必审结论。补丁应用也有[单独入口](../../crates/application/src/intelligence/deliverable.rs#L625) |
| 消息路由 | [任务控制对象](../../crates/application/src/intelligence/orchestrator.rs#L98)只存一个会话、轮次与待答请求。[并行分支](../../crates/application/src/intelligence/orchestrator.rs#L2042)共享该对象，节点使用局部会话。[用户答复](../../crates/application/src/intelligence/orchestrator.rs#L819)先变更父状态，再尝试调用当前会话。R3 只测一个提问，双节点同号请求仍需专测 |
| 集成与回收 | [合并调用](../../crates/application/src/intelligence/orchestrator.rs#L2118)在判断合并结果前请求回收子工作区。[执行层](../../crates/execution/src/worktree.rs#L463)按顺序合并，失败中止当次合并，清理允许删除子分支。还需覆盖第二个分支冲突后的部分合并、单节点失败导致提前返回、退出时进程仍存活 |
| 规划与审批 | [创建方案](../../crates/application/src/intelligence/orchestrator.rs#L1538)先按模板创建计划和审批，再调度含 Planner 的图。[模板实例化](../../crates/domain/src/workflow.rs#L33)将输入、输出和写路径初始化为空。[领域校验](../../crates/domain/src/plan.rs#L136)已有无环、深度、节点数及已声明写路径重叠检查 |
| 运行恢复 | [恢复入口](../../crates/application/src/intelligence/orchestrator.rs#L1204)按任务重启调度。[并行基线](../../crates/application/src/intelligence/orchestrator.rs#L2037)优先用主工作区基线，[节点尝试](../../crates/application/src/intelligence/orchestrator.rs#L2239)初始编号固定为 1。多轮并行和重试时需核对实际消费的上游版本及旧尝试是否失效 |
| 产品界面 | [工作台](../../apps/desktop/src/pages/intelligence/TaskWorkbench.tsx#L1751)按节点取最近一次尝试，已显示分支、依赖与摘要。[用量聚合](../../apps/desktop/src/pages/intelligence/TaskWorkbench.tsx#L328)对部分费用未知的场景需进一步区分。上述两点来自静态阅读 |

以上代码链接按本次基线标注。未验证 Windows、真实 Provider、网络中断、跨设备或企业服务端行为。
