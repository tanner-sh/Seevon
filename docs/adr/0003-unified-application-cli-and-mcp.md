# ADR-0003：统一应用层 `seevon-application`、混合本地 IPC 与 CLI / MCP 双入口

- **状态**：已采纳（Accepted）
- **日期**：2026-12-01
- **关联文档**：`docs/PRD.md`（§07.2、§10.1、§10.3、§13.1、§15）

## 背景

在进入智能工作空间（M2/M3 本地 Agent Gateway 与自主任务执行）开发前，需要将 Seevon 已落地的个人工作空间、本机全文索引及三大企业连接器（Jira、Confluence、GitLab）开放给终端脚本与外部 Agent（Claude Code、Codex、Antigravity、Cursor 等）调用。

此前业务逻辑分散在 `apps/desktop/src-tauri/src/commands/`（耦合 `tauri::AppHandle` / `State`）与部分前端浏览器脚本（`convert.ts`、`kbImport.ts`、`StatsPage.tsx`）中；同时 macOS 正式版桌面端使用系统钥匙串存储凭据，若外部二进制直接访问将触发跨二进制签名授权弹窗且无法实时通知桌面界面刷新。

## 决策

1. **抽离无框架依赖的 `crates/application`（`seevon-application`）**：
   - 将运行期上下文统一收敛为 `AppContext` + `EventSink` 端口，下沉 Today 实时关注、全局搜索、个人工作记录、5 数据源周报草稿（Jira、工作日志、GitLab、Wiki、待办）、问题↔代码双向关联、个人统计与知识库剪藏/发布。
   - 在 `crates/document` 中使用纯 Rust 实现 `html_to_markdown` 与 `markdown_to_storage` 双向转换。
2. **采用「本地 `0600` IPC 优先 + 独立 WAL 直连回退」的智能混合运行模式（`HybridBackend`）**：
   - 桌面端启动时监听当前用户专属的 Unix Domain Socket（Windows 为本机回环随机端口）并写入 `0600` 随机握手令牌。
   - CLI / MCP 默认自动探测本地 IPC：桌面端在线时透明复用其会话、钥匙串内存缓存并实时触发桌面 UI 事件；桌面端未启动或中途退出时，零中断无缝回退至进程内直连 SQLite（`WAL` + `busy_timeout = 5000`）与连接器。
3. **单一二进制 `seevon` 承载 CLI 与面向智能体塑形的 MCP Server（`crates/cli` + `crates/mcp`）**：
   - 退役原只读原型 `crates/devtools`，统一交付 `seevon` 命令行与 `seevon mcp serve`（JSON-RPC 2.0 over stdio）。
   - 不将 170+ 前端细粒度 IPC 机械映射为 MCP 工具，而是按 7 个 Toolset 整合为 35 个高内聚语义工具（含 `jira_issue_context`、`gitlab_mr_context` 聚合工具与 `wiki_edit_prepare` / `wiki_edit_preview` / `wiki_edit_commit` 无损编辑协议），配套 MCP Resources 与 Prompts。
4. **三级写权限门禁与防提示词注入护栏**：
   - MCP 默认放开只读（L0）与本地工作空间软删除级别写入（L1），默认关闭对 Jira / Confluence / GitLab 的外部写操作（L2，需显式 `--allow-write` 或设置页授权），硬性屏蔽合并 MR 与读取明文凭据（L3）。
   - 外部不可信文本统一使用 `<untrusted_external_content>` 隔离包裹，所有 CLI / MCP 写操作尝试均记入本地不同步的 `cli_mcp_audit_logs` 审计表。

## 后果

- 桌面端 `src-tauri` 退化为纯宿主薄壳，为后续 M2/M3 智能空间子 Agent 受控上下文供给及 M5 企业版 Axum 服务端铺平应用层基础。
- 无论桌面 GUI 是否启动，终端用户与外部 Agent 均可获得一致、安全、可审计的工作空间与连接器能力。
