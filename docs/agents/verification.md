# 验证矩阵、CI 排查与发布边界

**触发条件：运行测试、排查 CI、双版本构建、本机安装检查或涉及版本与发布。** 按根 [AGENTS.md](../../AGENTS.md) 顺序在操作前读取；本流程与根指南同等效力，不得降低根红线。所有命令从仓库根目录运行，脚本见 `package.json`，CI 基线见 `.github/workflows/ci.yml`。

## 1. 按改动选择验证范围

从最小回归起点开始，跨层修改合并对应行；每层结果分开报告，不互相替代。

| 改动 | 最小起点 | 何时扩大 |
| --- | --- | --- |
| 纯文档 | 核对路径、链接、命令与代码现状，检查新文件与 `git diff --check` | 文档提及构建/发布命令不意味着需要执行 |
| React、共享类型、SDK | `npm run typecheck`；涉及状态或分页逻辑运行 `npm run test:ui` | 页面/样式改动按 [界面验收](ui.md) 复核；触及条件编译或共享入口时跑双版本前端构建 |
| Rust 业务 | 对受影响 crate 运行测试，如 `RUSTFLAGS="-D warnings" cargo test --locked -p seevon-application` | 公共服务、数据模型、特性开关或多入口行为变化时扩到上下游与双版本 Rust 测试 |
| RPC、CLI、MCP | 覆盖允许、拒绝与失败后的实际副作用，核对旧返回结构兼容 | IPC 协同与独立直连回退均受影响时各测一次（例：目录预检对 Desktop 和 CLI 可用，MCP 即使只读也必须拒绝） |
| 工作空间、同步、恢复 | 用独立临时目录测重启、冲突、删除和不完整输入，核对原始内容 | 涉及 SQLite 索引、迁移、性能或同步回归时运行下方工作空间探针 |
| 智能编排、工作区与交付 | 用模拟协议覆盖本次变更，包括中断、迟到回报、必审拒绝或候选变更 | 检查受影响的快轨、必审工作流与 Stable 裁剪；真实 Agent 联调单列环境与实际覆盖 |

工作空间探针自行创建目标目录，传入新临时目录下**尚不存在的子路径**。以下命令在 POSIX shell 中运行，数据留在输出路径供复核。

```sh
probe_parent=$(mktemp -d) && printf '%s\n' "$probe_parent/workspace-probe" &&
  RUSTFLAGS="-D warnings" cargo run --locked -p seevon-workspace --example workspace_probe -- "$probe_parent/workspace-probe"
```

## 2. 双版本核验（Stable / Beta）

- **前端双版本（POSIX shell）**：依次运行 `npm run build:stable`、校验 Stable 产物无智能工作泄漏、`SEEVON_EDITION=beta npm run build`。两次构建共用 `apps/desktop/dist`，先完成并记录 Stable 检查再跑 Beta。
  - 参照 `.github/workflows/ci.yml` 的泄漏检查：
    ```sh
    (
      test -s apps/desktop/dist/index.html || exit 2
      if grep -rlE "自主任务|交给 Seevon|WorkflowsPage|AgentsPage" apps/desktop/dist/; then
        echo "Stable 产物命中智能工作关键词" >&2
        exit 1
      else
        grep_rc=$?
        test "$grep_rc" -eq 1 || exit "$grep_rc"
      fi
    )
    ```
    `grep` 返回 0 表示命中，检查失败。仅返回 1 表示无匹配，其他退出码表示检查出错。新增 Beta 专属页面、文案或入口时补查对应关键词和模块。关键词扫描只覆盖列出的内容。
- **Rust 双版本（对齐 CI 告警与代理环境）**：
  ```sh
  NO_PROXY="127.0.0.1,localhost,::1" RUSTFLAGS="-D warnings" cargo test --workspace --locked
  NO_PROXY="127.0.0.1,localhost,::1" RUSTFLAGS="-D warnings" cargo test -p seevon-application -p seevon-mcp -p seevon-cli -p seevon-desktop --no-default-features --locked
  ```
- **证据边界**：`npm run test:ui` 是 Node 测试，不等于桌面宿主 UI 验收；模拟 Agent 通过不等于真实模型完成任务；Rust 单元测试通过不等于前端打包或 Tauri 宿主运行通过。

## 3. CI 排查纪律

- 先核对仓库、workflow、run ID、触发事件、head SHA、失败 job/step 与目标平台，再读完整日志，定位依赖链中的**首个有效错误**（不拿末尾汇总错误当根因）。
- 区分工具链/锁文件、编译/告警（`-D warnings`）、Stable 泄漏检查、测试断言、超时与取消；核对 CI 工具链（见 `.github/workflows/ci.yml` 中的 Rust/Node 版本），不以本机版本直接推断远端环境。
- 严格遵守测试诚信红线：不删/禁测试、不放宽断言、不吞退出码；修复真实原因后重跑失败入口与受影响回归。仅在有明确暂态故障证据时重试，并保留首次失败记录。

## 4. 本机安装与发布边界

- `npm run install:mac:beta` / `install:mac:stable`、`npm run tauri:build:*`、版本号修改、打 tag、推送及触发 `.github/workflows/build-release.yml` 均属于带副作用操作，**常规开发与测试禁止顺手执行**，须获得明确授权。
- **发布单一事实源**：版本号同步由 `scripts/sync-version.mjs` 统一维护（Cargo workspace、`Cargo.lock`、npm workspaces、Tauri 配置）；双版本（Stable `vX.Y.Z` + Beta `vX.Y.Z-beta`）多平台打包发布由 `.github/workflows/build-release.yml` 执行。
- 核查线上版本时先查询远端 `main`、已有标签与两个渠道的 Release。只查版本不触发发布。未指定标签的工作流可能自动升版并推送到 `main`。
- **重发风险**。现有工作流会将已存在的 Beta 标签强制对齐到 Stable 提交（`force=true`），并用 `gh release upload --clobber` 替换两个渠道的同名附件。即使只缺一个渠道，重跑也可能改动另一个渠道。触发前核对两端标签、提交和附件，确认授权涵盖实际覆盖范围。结果不明时先查远端，不盲目重跑。

## 5. 交付记录格式

交付时记录提交/基线、版本（Stable/Beta）与平台，区分「通过 / 失败 / 跳过 / 未执行 / 阻塞」及原因。示例（场景：任务组提交前移除参考文件）：

| 检查层次 | 观察点 | 结果 |
| --- | --- | --- |
| 界面交互 | 预览后移除文件，列表与提交参数均无该项 | 通过 / 失败 / 未执行（附证据或原因） |
| 持久化与执行 | 重开任务后上下文不包含已移除文本 | 通过 / 失败 / 未执行 |
| 权限与双版本 | 引用文本不扩大可写目录、不开放 MCP 目录浏览；Stable 构建无泄漏 | 通过 / 失败 / 未执行 |

失败保留首个有效错误及修复后复测结果；引用历史验收记录时必须标明当时基线提交，不得冒充当前工作树结果。
