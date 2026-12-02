# ADR-0001：双项目资产继承、彻底去除 Inbox 与全新空库起步

- **状态**：已采纳（Accepted）
- **日期**：2026-11-29
- **关联文档**：`docs/PRD.md`（D-01、D-02、D-06、D-07、WS-01、WS-02）

## 背景

Seevon V3.0 计划在 `NextWorkZone-Tauri`（Rust + Tauri 2 + React）和 `NextWorkZone`（Swift 6 + SwiftUI）两个历史项目基础上演进为全新智能工作空间与自主交付平台。经源码盘点确认：

1. `tanner-sh/NextWorkZone-Tauri` 冻结基线 `65989c6873e8367f4b32d6f6501eff0cc807cd40` 已具备完整的 Rust 连接器、SQLite 工作空间、附件预览、隐私剪贴板和跨平台桌面壳。
2. `tanner-sh/NextWorkZone`（Swift）冻结基线 `c5d175a548e04d69648cda5f4101570d9f5cf568` 在 Tauri 停更后沉淀了大量高价值业务与安全增强（待办富文本备注与附件、重复待办撤回、同日日记按行三路合并同步、HTTP 跨源重定向拦截、Jira Wiki 中文花括号转义等）。
3. 两个源项目虽然移除了独立收件箱页面，但底层仍残留 `inbox` 表结构与同步分支。

## 决策

1. **技术基线复用 + Swift 后继增强反向移植**：以 Tauri 版 Rust crates 与 React 前端为骨架重构为 `seevon-*` 模块化单体，同时将 Swift 版的领域、同步、文档与安全增强全部移植至 Rust/TS。
2. **彻底淘汰 Inbox 数据模型**：不建立 `inbox` 表、`InboxEntry` 结构体、同步记录与 `ws_inbox*` 接口。Today 页“需要关注”改为实时聚合查询（自主任务待介入项 + 本地逾期待办 + `activity.db` 未读互动 + 未转待办的外部到期问题/待审 MR）。
3. **全新空库起步**：不编写旧版 NextWorkZone 本地数据库导入工具，不保留 `nwz://` 旧协议或 `~/.nextworkzone/tokens.env` 导入包袱；全新定义标准化的 `workspace.db` Schema、`ws://` 文档/资源链接协议与 `Seevon/v1/` 多设备同步目录（严禁将自主任务运行状态和凭据写入同步目录）。
4. **扩展资产保留与导航收敛**：保留剪贴板、动态、周报、统计等全部既有功能代码，但主侧边栏严格遵循 PRD §4.1（独立拆分“笔记”与“日记”，新增“智能工作”分组）；动态/统计收敛入 Jira 视图切换，周报收敛入 Confluence 视图切换，并在设置中提供可选侧栏快捷开关。
5. **仓库属性**：新仓库默认设为私有（All Rights Reserved，`publish = false` / `"private": true`），为个人版与企业版后续授权策略保留弹性。

## 后果

- 零历史 schema 迁移包袱，数据模型从第一天起即可直接承载 `ObjectLink` 与 `Task` / `Approval` / `Artifact` / `AgentProfile` 领域实体。
- 与本机既有 `NextWorkZone` 应用目录及钥匙串完全隔离（`com.seevon.desktop`），互不干扰。

## 2026-11-30 导航调整

第 4 项中的导航安排已调整。桌面版撤下日记的独立入口以及扩展模块的侧栏快捷设置，保留历史日记数据兼容。动态、周报、统计的入口见 [PRD §4.1](../PRD.md#41-导航)。

## 2026-12-01 仓库可见性调整

第 5 项中的仓库可见性随 `v0.1.0` 调整为 GitHub 公开。许可及包发布设置见 [README](../../README.md#许可与来源说明)。

## 2026-12-02 剪贴板工具与日记功能彻底下线

1. **淘汰独立剪贴板历史模块**：移除 `tools*` 配置与命令接口、前台应用识别及模拟按键代码，仅保留跨平台附件/图片系统剪贴板复制及快速记录窗口（`CaptureWindow`）中基于 `is_concealed()` 排除密码管理器敏感内容的纯文本粘贴辅助。
2. **淘汰日记（Daily / Journal）功能**：彻底移除 `ws_daily*`、CLI `daily`、MCP 日记读写/资源接口及 `Seevon/v1/` 日记按行合并分支，工作空间文档收敛为“笔记（`note`）”与“知识库（`page`）”两类。
