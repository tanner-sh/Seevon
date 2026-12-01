# ADR-0002：前后端统一 `@seevon/sdk` 与传输层解耦

- **状态**：已采纳（Accepted）
- **日期**：2026-11-29
- **关联文档**：`docs/PRD.md`（§13.1、§13.2）

## 背景

Seevon 需要同时支持独立桌面端（Tauri IPC）与后续企业 Web 端（Axum HTTP / SSE）。原 `NextWorkZone-Tauri` 前端虽将大部分命令集中在 `src/api.ts`，但业务代码仍直接耦合 `@tauri-apps/api` 调用与事件订阅。

## 决策

1. 拆分独立共享包 `packages/types`（`@seevon/types`）与 `packages/sdk`（`@seevon/sdk`）。
2. 在 `@seevon/sdk` 中定义传输无关接口 `SeevonTransport`（`request` 与 `subscribe`），由具体运行环境注入适配器：
   - 桌面端（M1）：注入 `TauriIpcTransport`，封装 Tauri `invoke`、事件监听与桌面特有能力；
   - 企业 Web 端（M5）：注入 `HttpSseTransport`，映射至 Axum REST / SSE 端点。
3. `apps/desktop/src` 中的业务页面与组件统一通过 `@seevon/sdk` 访问后端能力，不直接调用 `@tauri-apps/api/core`。

## 后果

- 业务组件与运行形态解耦，桌面端和未来企业 Web 端可共享同一套状态契约与界面模块。
- 单测与 Storybook 场景可通过 Mock `SeevonTransport` 无依赖运行。
