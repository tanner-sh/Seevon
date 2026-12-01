# Seevon（思沃）

> 从管理工作，到自主完成工作。  
> From managing work to getting work done.

Seevon 是面向个人与企业的智能工作空间及自主交付平台，基于 **Rust + Tauri 2 + React + TypeScript** 统一核心架构构建（`One Core, Multiple Runtimes`）。

## 工程结构

- `apps/desktop`：Tauri 2 桌面宿主与 React 前端（应用标识 `com.seevon.desktop`，自定义资源协议 `seevon://`）
- `packages/types`：前后端共享 TypeScript 领域与契约类型（`@seevon/types`）
- `packages/sdk`：传输层无关客户端与 Tauri IPC 适配器（`@seevon/sdk`）
- `crates/core`：配置、同源安全 HTTP、钥匙串/开发凭据、响应缓存与错误类型
- `crates/domain`：零外部框架依赖的领域模型（自主任务生命周期、DAG 校验、Provider 合规策略、类型化关联）
- `crates/document`：Markdown、Confluence XHTML 无损占位编辑、段落 Diff 与 Jira Wiki 标记转换
- `crates/workspace` 提供本地优先的 SQLite 工作空间，支持待办、笔记、知识库、历史日记数据兼容、类型化关联、智能工作基线表和 `Seevon/v1/` 多设备同步。
- `crates/jira` / `crates/confluence` / `crates/gitlab`：企业连接器与本地全文索引库
- `crates/preview` / `crates/clipboard` / `crates/desktop-os` / `crates/devtools`：多格式内存预览、隐私过滤剪贴板、桌面原生能力与只读诊断 CLI
- `docs/PRD.md` & `docs/adr/`：产品需求规格与架构决策记录

## 常用命令

```sh
npm install
npm run build            # 全量 TypeScript 类型检查 + 前端生产构建
cargo test --workspace   # 运行全部 Rust 单元测试
npm run tauri dev        # 启动桌面端开发模式
```

## 许可与来源说明

Seevon 源码在 GitHub 公开，Seevon 原创部分保留所有权利（All Rights Reserved）。npm 和 Cargo 包均禁用发布。

首期资产继承自 `tanner-sh/NextWorkZone-Tauri`（`65989c6873e8367f4b32d6f6501eff0cc807cd40`）与 `tanner-sh/NextWorkZone`（`c5d175a548e04d69648cda5f4101570d9f5cf568`）。[资产来源记录](docs/adr/0001-asset-inheritance-and-clean-slate.md) · [NextWorkZone 原始 MIT 许可](docs/licenses/NextWorkZone-MIT.txt)
