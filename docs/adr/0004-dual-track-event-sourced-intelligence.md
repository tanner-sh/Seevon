# ADR-0004：单内核双轨编排、事件溯源状态引擎与零污染有状态 Agent 接入

- **状态**：已采纳（Accepted）
- **日期**：2026-12-05
- **关联文档**：`docs/PRD.md`（§00 D-10..D-14、§05–§09、§11–§15）、`docs/adr/0001..0003`

## 背景

在完成 M1 工作空间、连接器与 CLI / MCP 双入口基线后，Seevon 进入“智能工作”（M2–M4）产品化实现阶段。工程评审发现两类典型反模式：
1. **重流程单轨阻塞**：对所有日常小任务一律强制前置多节点 DAG 规划与人工方案审批，导致日常编码与文档委托交互迟滞；
2. **终端包装器污染与脆弱抓屏**：部分工作台通过改写 `~/.claude/settings.json` 或 `~/.codex/config.toml` 注入全局 HTTP Hook，或通过 PTY ANSI spinner 与窗口标题猜测 Agent 状态，污染用户终端配置并引入跨版本脆弱性。

同时，由于本机 Agent 与 Seevon 桌面端运行于同一操作系统 UID 下，若沙箱不封禁本地 `<cache_dir>/ipc-endpoint.json` 与 `seevon.sock`，受提示词注入影响的子进程可能伪造 `Desktop` / `Cli` 通道身份绕过 L1–L3 权限门禁。

## 决策

1. **单内核渐进式双轨编排（`FastThread` + `GovernedWorkflow`）**：
   - 默认采用 `FastThread` 快轨（合成确定性单节点 `Plan`，允许 `PLANNING -> RUNNING` 无阻塞直通），覆盖高频日常多轮交互；复杂任务或团队流程使用 `Plan` 模式或 `GovernedWorkflow` 多节点并行 DAG。
   - 双轨共享同一 `TaskSpec` V3.1 与同一状态机，且无一例外受 **D-10 非 Agent 独立验收门禁（`VAL-01`）** 约束，严禁 `RUNNING -> DELIVERED` 直接跳转。
2. **纯函数 `Decider -> SQLite task_events(seq) -> Synchronous Projector` 事件溯源内核**：
   - 在无 I/O 依赖的 `seevon-domain::decider` 中实现纯函数命令校验与事件折叠；
   - 在单个 SQLite `WAL` 事务内原子写入单调递增 `task_events` 并同步更新投影读模型表，配合 `seevon daemon serve` 与本地 `0600` Socket `task_events_subscribe(after_seq)` 实现跨 GUI 重启连续运行与无损事件追平。
3. **反脆弱有状态全双工协议接入与独立凭据链**：
   - 优先使用官方 `codex app-server`（stdio JSON-RPC）、Claude 双向 `stream-json` 与标准全双工 ACP（含 Antigravity `agy acp`），原生支持运行中 `Steer`、`Interrupt`、模式切换与跨重启会话恢复，不支持实时转向的批处理回退显式返回 `Unsupported` 并自动降级为持久化 `Queue`；
   - 严禁修改 `~/.claude` / `~/.codex` 全局配置，严禁解析终端画面 spinner；
   - Agent BYOK 密钥独立存储于系统钥匙串 `credentials:agent:<profile_id>`（文件回退为 `0600` `agent-credentials.json`），与企业连接器凭据物理隔离且永不同步。
4. **极速三态工作区、隐藏引用检查点与防提权 OS 沙箱（`SEC-02`）**：
   - 支持 `IsolatedWorktree`（含 `.seevon/worktree.toml` 哈希审批与 APFS `cp -c` 零拷贝缓存克隆）、`InPlaceLocal`（独占租约与未提交修改保护）及无仓库 `ScratchWorkspace`；
   - 每轮通过独立临时索引写入 `.git/refs/seevon/checkpoints/<task_id>/turn/<seq>` 无父提交快照，不污染 `refs/heads/*`；
   - 子进程强制运行于独立进程组/作业对象与外部 `TMPDIR`，并通过 OS 沙箱显式封禁 `<cache_dir>/ipc-endpoint.json`、`seevon.sock`、`workspace.db`、`<config_dir>`、`~/.ssh` 与 `.git/hooks` 写入。
5. **智能工作（Beta）默认关闭的运行期隔离（2026-12-19 修订，取代原编译期双版本拆分）**：
   - 应用收敛为统一单安装包发行，以本机 `config.json` 中的 `intelligence.enabled`（默认 `false`，不同步）作为运行期开关；
   - 关闭时前端隐藏所有智能工作入口且不加载对应 `React.lazy` 页面分包，Rust 应用层 / CLI / MCP 强制拒绝智能工作调用并过滤相关检索与反向链接，且不启动 `seevon daemon serve`；开启与关闭均无损共享同一套 `workspace.db` Schema。

## 后果

- 个人日常快速委托与复杂多节点工程交付在单一事件溯源内核上闭环，后台连续执行、检查点秒级回退、行级 Diff 批注修正与幂等 MR/补丁/文档交付具备确定性工程保障。
