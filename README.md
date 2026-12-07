# Seevon（思沃）

> 从管理工作，到自主完成工作。  
> From managing work to getting work done.

Seevon 是面向个人与企业的智能工作空间及自主交付平台，基于 **Rust + Tauri 2 + React + TypeScript** 统一核心架构构建（`One Core, Multiple Runtimes`）。

## 工程结构

- `apps/desktop`：Tauri 2 桌面宿主与 React 前端（应用标识 `com.seevon.desktop`，自定义资源协议 `seevon://`）
- `packages/types`：前后端共享 TypeScript 领域与契约类型（`@seevon/types`）
- `packages/sdk`：传输层无关客户端与 Tauri IPC 适配器（`@seevon/sdk`）
- `crates/core`：跨平台路径解析、配置、同源安全 HTTP、钥匙串/开发凭据链、响应缓存与错误类型
- `crates/domain`：零外部框架依赖的领域模型（自主任务生命周期、DAG 校验、Provider 合规策略、类型化关联）
- `crates/document`：Markdown、HTML 双向转换、Confluence XHTML 无损占位编辑、段落 Diff 与 Jira Wiki 标记转换
- `crates/workspace`：本地优先的 SQLite 工作空间，支持待办、笔记、知识库、通用附件、类型化关联、智能工作基线表、操作审计日志、在线一致性备份恢复与 `Seevon/v1/` 多设备同步
- `crates/jira` / `crates/confluence` / `crates/gitlab`：企业连接器与本地全文索引库
- `crates/preview` / `crates/desktop-os`：多格式内存预览与桌面原生能力
- `crates/application`：无框架耦合的统一应用服务层、三级安全门禁审计与智能双模 IPC（本地 `0600` Socket 协同 + 独立直连回退）
- `crates/mcp`：面向外部 Agent 优化的标准 MCP Server（Resources + Prompts + 动态权限裁剪 Tools）
- `crates/cli`：统一命令行入口 `seevon`（全业务子命令、`--json` 自动化输出与 `seevon mcp serve`）
- `docs/PRD.md` & `docs/adr/`：产品需求规格与架构决策记录

## 常用命令

```sh
npm install
npm run build                        # 构建测试版前端（默认含智能工作全功能）
npm run build:stable                 # 构建正式版前端（编译期物理剥离智能工作）
cargo test --workspace               # 运行全部 Rust 单元与集成测试（测试版全特性）
npm run test:rust:stable             # 验证正式版（关闭 intelligence feature）编译与测试
npm run tauri dev                    # 启动桌面端开发模式（默认测试版）
npm run tauri:build:beta             # 打包本机测试版安装包（含智能工作）
npm run tauri:build:stable           # 打包正式版安装包（不含智能工作）

# 命令行与 MCP 入口（构建后可通过桌面端设置页或 `seevon mcp install --target path` 安装到 ~/.local/bin）
cargo run -p seevon-cli -- doctor    # 全链路连通性与桌面 IPC 协同诊断
cargo run -p seevon-cli -- today     # 查看今天需要关注的聚合事项
cargo run -p seevon-cli -- mcp serve # 启动标准 MCP stdio 服务端
```

## GitLab CLI 与 MCP

```sh
seevon gitlab mr list --scope reviewer --page 1 --per-page 30
seevon gitlab read job-trace --project group/repo --job-id 123
seevon gitlab read issues --project group/repo --state opened --page 1
seevon gitlab mr update group/repo 42 --reviewer-id 7 --labels 'review,backend'
seevon gitlab write issue-comment --project group/repo --iid 42 --body '已复现'
```

用 `seevon gitlab read --help` 和 `seevon gitlab write --help` 查看所有操作。新列表操作返回 `items` 和 `nextPage`。未指定分页的既有列表命令保留原有输出。日志默认读取末尾 16 KiB，可用 `--max-bytes` 调整。

MCP 使用 `gitlab_read` 和 `gitlab_write`。例如，向 `gitlab_read` 传入 `{"action":"job_trace","arguments":{"project":"group/repo","job_id":123}}`。已有的 `gitlab_repo_read`、`gitlab_mr_context`、`gitlab_mr_discuss` 和 `gitlab_mr_create_or_update` 也可继续使用。MCP 在非只读模式下可通过 Seevon 设置授权 GitLab 写入，也可启动时指定 `seevon mcp serve --allow-write gitlab`。

当 MCP 返回 `nextPageItemOffset` 时，保持原查询、页码和每页条数，把该值传给 `page_item_offset`。当前页读取完毕后再用 `nextPage` 翻页。创建 Snippet 时，省略 `visibility` 会使用 `private`。

代码搜索对应 GitLab 的 `search` 接口。以 GitLab 14.10 为例，`blobs` 和 `commits` 搜索范围需要 Premium 和启用 Elasticsearch。

## 许可与来源说明

Seevon 源码在 GitHub 公开，Seevon 原创部分保留所有权利（All Rights Reserved）。npm 和 Cargo 包均禁用发布。

首期资产继承自 `tanner-sh/NextWorkZone-Tauri`（`65989c6873e8367f4b32d6f6501eff0cc807cd40`）与 `tanner-sh/NextWorkZone`（`c5d175a548e04d69648cda5f4101570d9f5cf568`）。[资产来源记录](docs/adr/0001-asset-inheritance-and-clean-slate.md) · [NextWorkZone 原始 MIT 许可](docs/licenses/NextWorkZone-MIT.txt)
