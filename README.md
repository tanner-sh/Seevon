<p align="center">
  <img src="apps/desktop/src-tauri/icons/128x128.png" width="88" alt="">
</p>
<h1 align="center">Seevon 思沃</h1>
<p align="center"><strong>把待办、文档和代码评审放在同一个桌面工作空间里。</strong></p>
<p align="center">
  <a href="https://github.com/tanner-sh/Seevon/releases/latest"><strong>下载正式版</strong></a> ·
  <a href="https://github.com/tanner-sh/Seevon/releases">查看测试版与历史版本</a> ·
  <a href="#开发指南">开发指南</a>
</p>

Seevon 帮助研发团队成员跟进每天的工作。你可以单独用它管理本地待办、笔记和知识库，也可以连接 Jira、Confluence 和 GitLab，在「今天」查看到期事项、跟进问题，收工前从工作记录生成日报。

![一天的工作示例：上午从 Jira 问题创建待办，下午在 GitLab 评审修复代码，傍晚汇总工作记录生成日报。](docs/assets/workday.svg)

## 从哪里开始

1. **记下第一件事。** 新建一条今天到期的待办，在「今天」查看。待办、笔记和知识库保存在本机，无需先配置企业服务。
2. **接入常用工具。** 在「设置 → 连接」中按需填写服务地址和凭据，测试连接并保存。连接 Jira 后，右键点击问题就能创建关联待办，或新建一篇引用该问题的笔记。
3. **回顾今天的进展。** 完成的待办、Jira 状态变更、代码推送和 Confluence 编辑会汇入「今天的工作记录」。点击「生成日报」即可整理当天的进展。

## 还能做什么

| 工作场景 | 在 Seevon 中可以做的事 |
| :--- | :--- |
| 找回项目资料 | 统一搜索本地内容、Jira 问题、Confluence 页面、GitLab 项目和合并请求，按类型筛选结果。 |
| 跟进 Jira 问题 | 用 JQL 筛选问题，在 Epic 详情中查看关联问题，按需将分配给自己的问题自动加入待办。 |
| 评审 GitLab 代码 | 浏览仓库，创建合并请求，逐行查看差异、发表评论并解决讨论。 |
| 维护 Confluence 文档 | 新建或编辑页面、查看历史版本。配置周报页面后，可插入本周的问题和代码条目，核对改动后再保存。 |
| 管理附件 | 在「文件传输」里集中查看 Jira 和 Confluence 的上传与下载。下载可暂停和继续，[续传条件与异常处理](docs/file-transfers.md)中有详细说明。 |
| 在多台电脑间切换 | 在「设置 → 工作空间」导出或恢复备份，也可指定 iCloud Drive、坚果云或 NAS 上的文件夹进行同步。 |
| 自动通知团队 | 用 Webhook 规则把选定事件发送给飞书、钉钉或企业微信群机器人。 |
| 接入脚本和 AI 工具 | 在「设置 → 命令行与 MCP」安装内置的 `seevon`，用 `seevon today` 查询今日事项，或用 `seevon mcp serve` 启动 MCP 服务。 |

## 选择版本

macOS 提供 Apple Silicon 和 Intel 安装包，Windows 和 Linux 提供 x64 和 ARM64 安装包。

| 版本 | 适合谁 |
| :--- | :--- |
| [正式版](https://github.com/tanner-sh/Seevon/releases/latest) | 日常使用，包含上面介绍的所有功能。 |
| [测试版 Beta](https://github.com/tanner-sh/Seevon/releases) | 想试用「智能工作」的用户。可向智能体委派任务、跟踪执行过程、审批方案和查看交付物。请选择标有 Beta 的预发布版本。 |

> 两个版本共用本机数据目录。切换版本前，建议先在「设置 → 工作空间」导出备份。

## 开发指南

Seevon 使用 Rust、Tauri 2、React 和 TypeScript 构建。桌面端、CLI 和 MCP Server 共享 Rust 应用服务层。

### Beta 开发版如何共享项目规范

在「自主任务 → 多仓库任务组 → 新建多仓库任务组」中选择项目目录。「建议参考」会列出找到的相关规范。手动选取文件后可以先预览，再勾选要共享给全部成员的文本。未勾选的文件不会作为附件保存。详见[工作区使用说明](docs/task-workspace-plan.md#本轮使用说明)。

### 工程结构

- `apps/desktop`：Tauri 2 桌面宿主与 React 前端（应用标识 `com.seevon.desktop`，自定义资源协议 `seevon://`）
- `packages/types`：前后端共享 TypeScript 领域与契约类型（`@seevon/types`）
- `packages/sdk`：传输层无关客户端与 Tauri IPC 适配器（`@seevon/sdk`）
- `crates/core`：跨平台路径解析、配置、同源安全 HTTP、钥匙串/开发凭据链、响应缓存与错误类型
- `crates/domain`：零外部框架依赖的领域模型（自主任务生命周期、DAG 校验、Provider 类型、类型化关联）
- `crates/document`：Markdown、HTML 双向转换、Confluence XHTML 无损占位编辑、段落 Diff 与 Jira Wiki 标记转换
- `crates/workspace`：本地优先的 SQLite 工作空间，支持待办、笔记、知识库、通用附件、类型化关联、智能工作基线表、操作审计日志、在线一致性备份恢复与 `Seevon/v1/` 多设备同步
- `crates/jira` / `crates/confluence` / `crates/gitlab`：企业连接器与本地全文索引库
- `crates/preview` / `crates/desktop-os`：多格式内存预览与桌面原生能力
- `crates/application`：无框架耦合的统一应用服务层、三级安全门禁审计与智能双模 IPC（本地 `0600` Socket 协同 + 独立直连回退）
- `crates/agent-gateway` / `crates/execution`（Beta）：本机 Agent 发现、协议适配、隔离工作区与独立验收。探测通过只说明找到程序且配置已启用，登录和额度以实际调用为准。
- `crates/mcp`：面向外部 Agent 优化的标准 MCP Server（Resources + Prompts + 动态权限裁剪 Tools）
- `crates/cli`：统一命令行入口 `seevon`（`--json` 自动化输出与 `seevon mcp serve`）
- `PRODUCT.md`、`AGENTS.md` 与 `docs/`：产品原则、开发规范、产品需求规格、架构决策记录与专题文档（[文档索引](docs/README.md) · [待办](TODO.md)）

### 常用命令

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

### GitLab CLI 与 MCP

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
