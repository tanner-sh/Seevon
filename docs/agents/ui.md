# 桌面界面规范与验收

**触发条件：新增或修改 React 页面、组件、样式、交互、主题/密度或状态反馈。** 按根 [AGENTS.md](../../AGENTS.md) 顺序在修改前读取，先看 [PRODUCT.md](../../PRODUCT.md)。本流程与根指南同等效力，不得降低根红线。

## 1. 先确定参照与可量测标准

写 UI 需求、分派任务或做视觉复核时，使用「**术语：对象 + 可量测要求 + 现有参照**」，不接受“精致一点 / 对齐一下 / 更原生”这类无法检查的描述。

### 现有组件与场景参照

| 改动对象 | 现有参照 | 可观察的验收条件 |
| --- | --- | --- |
| 立即生效的布尔设置 | `apps/desktop/src/components/common.tsx` 的 `SwitchRow` 与 `apps/desktop/src/pages/settings/CliMcpSettingsCard.tsx` 相邻行 | 同等文案行数时标题起点、开关右缘和行间分隔线一致；长说明可自然增高且不挤压开关；表单/列表多选仍用复选框 |
| 「今天」关注项 | `apps/desktop/src/pages/workspace/AttentionCard.tsx` | 说明需要用户处理的原因，点击直达原对象；核对处理后刷新与空态，普通进度不刷屏 |
| 传输浮层 | `docs/file-transfers.md`、`apps/desktop/src/components/TransferPanel.tsx` | 长文件名保留可识别扩展名；`Esc` 收起后焦点回到入口；上传结果未知时展示核对路径，避免重复上传 |
| Beta 任务组参考文件 | `apps/desktop/src/pages/intelligence/TaskGroupsPanel.tsx` | 改变标题和总目标时核对推荐。预览默认未勾选，检查同名、超限、非 UTF-8、取消勾选和移除再添加。核对每个成员实际保存的文本与界面共享数 |
| 页面头、分栏与弹窗 | `apps/desktop/src/components/PageHeader.tsx`、`ResizableSplit.tsx`、`common.tsx` 的 `Modal` | 复用既有页头、分栏与弹窗焦点管理；`Modal` 存在未保存修改（`dirty`）或进行中（`busy`）时防误关 |

### 视觉词汇与 `styles.css` 约束

尺寸、颜色和层次优先取自 `apps/desktop/src/styles.css` 既有变量，禁止硬编码孤立色值或锁死像素破坏双密度切换：

| 术语 | Seevon 约定与检查点 |
| --- | --- |
| Surface vs. Box（表面与信息块） | 内容区用 `--bg` / `--pane`，浮层/输入/弹层用 `--surface` 或 `--glass`，分组浅灰块用 `--box` / `--box-strong`（无重阴影）；默认避免卡片套卡片 |
| Hairline & Border（细线与边界） | 列表与区块分隔优先用 `--hairline` / `--border`，不手写粗实线；能用留白区分时不滥加分隔线 |
| Density & Row Height（双密度行高） | 复用 `--row-h`、`--ctl-h`、`--input-h`、`--page-pad-x` 等变量；例如 `.switch-row` 以 `--row-h` 为 `min-height`（紧凑 30px / 标准 34px），不把整行 `height` 写死，确保说明换行不被裁切 |
| Hierarchy & Text（层级与文字） | 主文 `--text`、次文 `--text-2`、说明 `--muted`、占位 `--faint`；强调色 `--accent`（macOS 自动跟随系统 `AccentColor`）仅用于可交互与关键强调，不给普通正文涂强调色 |
| Button Hierarchy（按钮层级） | 一组操作中最多一个 `.btn.primary`；常规用 `.btn`，轻量用 `.btn.subtle`，破坏性操作用 `.btn.danger` 并说明对象、范围和是否可撤销 |
| States（空态 / 骨架 / 离线 / 错误） | 复用 `common.tsx` 的 `Skeleton`、`Spinner`、`NotConfigured`、`ErrorBox` 和 `.empty`。断网用 `.notice.offline`，权限或业务错误用 `.notice.error`，不把错误渲染成空列表 |
| Truncation & Alignment（截断与对齐） | 长文件名/路径保留关键识别信息；数字计数或进度变化尽量稳定不跳宽；图标与文字同行按视觉中心对齐，不做无依据偏移 |
| Focus & Keyboard（焦点与键盘） | 保持键盘可达与可见焦点。关闭浮层后焦点回到触发入口。状态带文字说明，图标与颜色作辅助 |

**断网重试**。给 `ErrorBox` 传入 `onRetry` 会在网络错误期间触发定时、联网和窗口重新聚焦重试。仅为只读查询或已验证幂等且结果明确的操作传入该回调。上传、评论和创建 MR 等外部写入结果不明时，保留现场并提供核对入口。此时只允许重查回执或目标状态，不自动重发写请求。

## 2. 按改动级别执行验收

- **核心布局、新页面或共享组件改动**：走完整状态清单核验。
- **局部文案或极小样式微调**：核验受影响区域的新版界面效果，但不跳过最终构建后的截图/实测核对。

### 验收步骤

1. **明确运行环境**：记录构建版本（Stable / Beta）、平台、窗口尺寸、主题（浅色/深色）与密度（紧凑/标准）。共享行组件必查两档密度，颜色改动必查深浅主题，面板/分栏改动必查窄窗与常用窗口。
2. **遍历受影响状态清单**：按改动范围覆盖长文本、空态、加载、离线/错误、禁用与恢复场景；用键盘走完主操作并检查焦点返回、状态文字和可访问名称。
3. **以最后一版真实产物为准**：最后一次代码修改后运行并核对截图与交互结果。涉及原生菜单、窗口、文件选择或 Tauri IPC 时，必须在对应 Tauri 宿主核验；仅靠 Vite 浏览器预览或 `npm run test:ui` 不能宣称桌面宿主验收通过。
4. **脱敏与诚实报告**：记录参照、预期、实测、证据与未覆盖项（标注「通过 / 不通过 / 阻塞 / 不适用」及依据）。测试与截图仅用模拟数据，避免带出真实项目名、内网地址、凭据与文档正文。未达视觉对齐不得宣称完成。
