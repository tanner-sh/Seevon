import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import vm from "node:vm";
import { fileURLToPath } from "node:url";

const TESTS_DIR = path.dirname(fileURLToPath(import.meta.url));
const DESKTOP_DIR = path.resolve(TESTS_DIR, "..");
const SRC_DIR = path.join(DESKTOP_DIR, "src");
const REPO_ROOT = path.resolve(DESKTOP_DIR, "..", "..");

function walkFiles(dir, extensions) {
  const results = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) results.push(...walkFiles(full, extensions));
    else if (extensions.some((ext) => entry.name.endsWith(ext))) results.push(full);
  }
  return results.sort();
}

function stripCssComments(css) {
  return css.replace(/\/\*[\s\S]*?\*\//g, "");
}

function stripTsComments(source) {
  return source
    .replace(/\/\*[\s\S]*?\*\//g, "")
    .replace(/(^|[^:\\])\/\/.*$/gm, "$1");
}

function parseHexColor(hex) {
  const clean = hex.trim().replace(/^#/, "");
  const full = clean.length === 3 ? clean.split("").map((c) => c + c).join("") : clean;
  assert.match(full, /^[0-9a-fA-F]{6}$/, `无效的十六进制颜色：${hex}`);
  return [
    parseInt(full.slice(0, 2), 16),
    parseInt(full.slice(2, 4), 16),
    parseInt(full.slice(4, 6), 16),
  ];
}

function relativeLuminance(hex) {
  const [r, g, b] = parseHexColor(hex).map((v) => {
    const s = v / 255;
    return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

function contrastRatio(hexA, hexB) {
  const la = relativeLuminance(hexA);
  const lb = relativeLuminance(hexB);
  const lighter = Math.max(la, lb);
  const darker = Math.min(la, lb);
  return (lighter + 0.05) / (darker + 0.05);
}

function extractCssVar(block, name) {
  const match = block.match(new RegExp(`${name}\\s*:\\s*([^;]+);`));
  assert.ok(match, `未找到 CSS 变量 ${name}`);
  return match[1].trim();
}

function loadSplitFilenameFromSource() {
  const src = fs.readFileSync(path.join(SRC_DIR, "components", "common.tsx"), "utf8");
  const constMatch = src.match(/const COMPOUND_EXT = .*?;/);
  const fnMatch = src.match(/export function splitFilename\([\s\S]*?\n\}/);
  assert.ok(constMatch && fnMatch, "common.tsx 必须导出 splitFilename 与 COMPOUND_EXT");
  const js = `${constMatch[0]}\n${fnMatch[0]
    .replace(/^export\s+/, "")
    .replace(/\(name:\s*string\):\s*\{[^}]+\}/, "(name)")}\nsplitFilename;`;
  const fn = vm.runInNewContext(js);
  return (name) => ({ ...fn(name) });
}

function loadIsAmbiguousWriteErrorFromSource() {
  const sdkSrc = fs.readFileSync(path.join(REPO_ROOT, "packages", "sdk", "src", "client.ts"), "utf8");
  const prefixMatch = sdkSrc.match(/export const NETWORK_ERROR_PREFIX = .*?;/);
  const errMsgMatch = sdkSrc.match(/export function errorMessage\([\s\S]*?\n\}/);
  const isNetMatch = sdkSrc.match(/export function isNetworkError\([\s\S]*?\n\}/);
  assert.ok(prefixMatch && errMsgMatch && isNetMatch, "sdk/client.ts 必须导出 NETWORK_ERROR_PREFIX 与 isNetworkError");

  const mutSrc = fs.readFileSync(path.join(SRC_DIR, "lib", "useExternalMutation.ts"), "utf8");
  const patMatch = mutSrc.match(/const AMBIGUOUS_PATTERN = .*?;/);
  const fnMatch = mutSrc.match(/export function isAmbiguousWriteError\([\s\S]*?\n\}/);
  assert.ok(patMatch && fnMatch, "useExternalMutation.ts 必须导出 isAmbiguousWriteError 与 AMBIGUOUS_PATTERN");

  const js = [
    prefixMatch[0].replace(/^export\s+/, ""),
    errMsgMatch[0].replace(/^export\s+/, "").replace(/\(error:\s*unknown\):\s*string/, "(error)"),
    isNetMatch[0].replace(/^export\s+/, "").replace(/\(error:\s*unknown\):\s*boolean/, "(error)"),
    patMatch[0],
    fnMatch[0].replace(/^export\s+/, "").replace(/\(message:\s*string\):\s*boolean/, "(message)"),
    "isAmbiguousWriteError;",
  ].join("\n");
  return vm.runInNewContext(js);
}

// ============ 1. 核心原语纯逻辑单测 ============

test("splitFilename 保留复合扩展名与常规扩展名，不误拆无扩展名与隐藏文件", () => {
  const splitFilename = loadSplitFilenameFromSource();

  // 复合扩展名
  assert.deepEqual(splitFilename("release-bundle-2026.tar.gz"), { stem: "release-bundle-2026", ext: ".tar.gz" });
  assert.deepEqual(splitFilename("archive.tar.bz2"), { stem: "archive", ext: ".tar.bz2" });
  assert.deepEqual(splitFilename("logs.TAR.XZ"), { stem: "logs", ext: ".TAR.XZ" });
  assert.deepEqual(splitFilename("snapshot.tar.zst"), { stem: "snapshot", ext: ".tar.zst" });

  // 常规扩展名
  assert.deepEqual(splitFilename("quarterly-summary-report.xlsx"), { stem: "quarterly-summary-report", ext: ".xlsx" });
  assert.deepEqual(splitFilename("design.spec.v2.pdf"), { stem: "design.spec.v2", ext: ".pdf" });

  // 无扩展名与隐藏文件
  assert.deepEqual(splitFilename("Makefile"), { stem: "Makefile", ext: "" });
  assert.deepEqual(splitFilename(".gitignore"), { stem: ".gitignore", ext: "" });
  assert.deepEqual(splitFilename(".env"), { stem: ".env", ext: "" });
  assert.deepEqual(splitFilename("trailing."), { stem: "trailing.", ext: "" });
  assert.deepEqual(splitFilename("file.verylongextensionname"), { stem: "file.verylongextensionname", ext: "" });
});

test("isAmbiguousWriteError 准确区分网络/超时不明错误与确定性业务错误", () => {
  const isAmbiguousWriteError = loadIsAmbiguousWriteErrorFromSource();

  // 结果不明（网络层、超时、断线、连接中断）-> true
  for (const msg of [
    "暂时无法连接到 Jira 服务器",
    "request timed out after 30s",
    "请求超时，请稍后再试",
    "read ECONNRESET",
    "socket hang up",
    "connection reset by peer",
    "TypeError: Failed to fetch",
    "网络连接中断",
  ]) {
    assert.equal(isAmbiguousWriteError(msg), true, `应判定为结果不明：${msg}`);
  }

  // 确定性业务/权限/校验错误 -> false
  for (const msg of [
    "HTTP 400 Bad Request：缺少必填字段",
    "HTTP 403 Forbidden：没有编辑权限",
    "字段“摘要”不能为空",
    "页面版本冲突（409），请先刷新最新内容",
    "未找到对应工作项",
  ]) {
    assert.equal(isAmbiguousWriteError(msg), false, `不应误判为结果不明：${msg}`);
  }
});

test("WCAG AA 对比度护栏：浅色/深色主题危险按钮、代码注释与 Avatar 调色板均 ≥ 4.5:1", () => {
  const tokensCss = stripCssComments(fs.readFileSync(path.join(SRC_DIR, "styles", "tokens.css"), "utf8"));

  const darkMediaIndex = tokensCss.indexOf("@media (prefers-color-scheme: dark)");
  const darkSurfaceIndex = tokensCss.indexOf(".dark-surface");
  assert.ok(darkMediaIndex > 0 && darkSurfaceIndex > darkMediaIndex, "tokens.css 必须包含暗色媒体查询与 .dark-surface 区块");

  const lightBlock = tokensCss.slice(0, darkMediaIndex);
  const darkBlock = tokensCss.slice(darkMediaIndex, darkSurfaceIndex);

  for (const [label, block] of [
    ["浅色主题", lightBlock],
    ["深色主题", darkBlock],
  ]) {
    const errorSolid = extractCssVar(block, "--error-solid");
    const errorText = extractCssVar(block, "--error-text");
    const errRatio = contrastRatio(errorSolid, errorText);
    assert.ok(errRatio >= 4.5, `${label} --error-solid(${errorSolid}) / --error-text(${errorText}) 对比度 ${errRatio.toFixed(2)} < 4.5`);

    const hlComment = extractCssVar(block, "--hl-comment");
    const codeBg = extractCssVar(block, "--code-bg");
    const commentRatio = contrastRatio(hlComment, codeBg);
    assert.ok(commentRatio >= 4.5, `${label} --hl-comment(${hlComment}) / --code-bg(${codeBg}) 对比度 ${commentRatio.toFixed(2)} < 4.5`);
  }

  const commonSrc = fs.readFileSync(path.join(SRC_DIR, "components", "common.tsx"), "utf8");
  const paletteMatch = commonSrc.match(/const AVATAR_COLORS = \[([^\]]+)\];/);
  assert.ok(paletteMatch, "common.tsx 必须定义 AVATAR_COLORS");
  const colors = [...paletteMatch[1].matchAll(/#[0-9a-fA-F]{3,6}/g)].map((m) => m[0]);
  assert.ok(colors.length >= 6, "AVATAR_COLORS 调色板不应为空");
  for (const hex of colors) {
    const ratio = contrastRatio(hex, "#ffffff");
    assert.ok(ratio >= 4.5, `Avatar 背景色 ${hex} 配 #ffffff 对比度 ${ratio.toFixed(2)} < 4.5`);
  }
});

// ============ 2. 静态架构与合规护栏 ============

test("CSS 架构护栏：0 处 !important 且所有 var(--xxx) 均有定义", () => {
  const cssFiles = [
    path.join(SRC_DIR, "styles.css"),
    ...walkFiles(path.join(SRC_DIR, "styles"), [".css"]),
    path.join(SRC_DIR, "pages", "intelligence", "intelligence.css"),
  ];
  const DYNAMIC_INLINE_VARS = new Set(["--split-list-width", "--split-divider-width", "--level", "--depth"]);

  const defined = new Set();
  const used = new Map();
  const importantHits = [];

  for (const file of cssFiles) {
    const rel = path.relative(REPO_ROOT, file);
    const cleaned = stripCssComments(fs.readFileSync(file, "utf8"));
    if (cleaned.includes("!important")) importantHits.push(rel);
    for (const m of cleaned.matchAll(/(--[a-zA-Z0-9_-]+)\s*:/g)) defined.add(m[1]);
    for (const m of cleaned.matchAll(/var\(\s*(--[a-zA-Z0-9_-]+)/g)) {
      if (!used.has(m[1])) used.set(m[1], []);
      used.get(m[1]).push(rel);
    }
  }

  assert.deepEqual(importantHits, [], `样式表不得包含 !important：${importantHits.join(", ")}`);
  const undefinedVars = [...used.entries()]
    .filter(([name]) => !defined.has(name) && !DYNAMIC_INLINE_VARS.has(name))
    .map(([name, files]) => `${name} (${[...new Set(files)].join(", ")})`);
  assert.deepEqual(undefinedVars, [], `存在未定义的 CSS 变量：${undefinedVars.join("; ")}`);
});

test("样式级双版本物理隔离：styles.css 与 styles/*.css 不引入 intelligence.css 且不含 Beta 专属选择器", () => {
  const stableCssFiles = [path.join(SRC_DIR, "styles.css"), ...walkFiles(path.join(SRC_DIR, "styles"), [".css"])];
  const betaMarkers = [
    "intelligence.css",
    "wb-diff",
    "wf-editor",
    "flow-card",
    "delegate-dialog",
    "fast-composer",
    "plan-card",
    "approval-card",
    "question-card",
    "task-status",
    "workbench-shell",
  ];

  const violations = [];
  for (const file of stableCssFiles) {
    const rel = path.relative(REPO_ROOT, file);
    const cleaned = stripCssComments(fs.readFileSync(file, "utf8"));
    for (const marker of betaMarkers) {
      if (cleaned.includes(marker)) violations.push(`${rel} 包含 ${marker}`);
    }
  }
  assert.deepEqual(violations, [], `Stable 样式文件泄漏 Beta 内容：${violations.join("; ")}`);
});

test("tokens.css 定义全部关键设计令牌且 --z-* 层级严格单调递增", () => {
  const tokensCss = stripCssComments(fs.readFileSync(path.join(SRC_DIR, "styles", "tokens.css"), "utf8"));
  for (const token of [
    "--font-sans",
    "--font-mono",
    "--mono",
    "--error-solid",
    "--error-text",
    "--ctl-sm-h",
    "--scrim",
    "--star",
    "--mark-bg",
    "--outline-indent",
    "--z-toast",
  ]) {
    assert.ok(new RegExp(`${token}\\s*:`).test(tokensCss), `tokens.css 缺少令牌 ${token}`);
  }
  assert.ok(/\.dark-surface\b/.test(tokensCss), "tokens.css 缺少 .dark-surface 深色作用域");

  const zOrder = [
    "--z-sticky",
    "--z-popover",
    "--z-toolbar",
    "--z-modal",
    "--z-palette",
    "--z-popup",
    "--z-menu",
    "--z-drop",
    "--z-toast",
  ];
  const zValues = zOrder.map((name) => {
    const value = Number(extractCssVar(tokensCss, name));
    assert.ok(Number.isFinite(value), `${name} 应为数字`);
    return value;
  });
  for (let i = 1; i < zValues.length; i++) {
    assert.ok(
      zValues[i] > zValues[i - 1],
      `z-index 阶梯必须严格递增：${zOrder[i - 1]}(${zValues[i - 1]}) >= ${zOrder[i]}(${zValues[i]})`,
    );
  }
});

test("源码合规护栏：0 处 window.alert()、0 处用户可见内部 PRD 编号（D-10/VAL-01/SEC-02/SEC-05）", () => {
  const tsFiles = walkFiles(SRC_DIR, [".ts", ".tsx"]);
  const alertHits = [];
  const prdHits = [];
  const prdPattern = /\b(D-10|VAL-01|SEC-02|SEC-05)\b/g;

  for (const file of tsFiles) {
    const rel = path.relative(REPO_ROOT, file);
    const cleaned = stripTsComments(fs.readFileSync(file, "utf8"));
    if (cleaned.includes("window.alert(")) alertHits.push(rel);
    const matched = [...cleaned.matchAll(prdPattern)].map((m) => m[1]);
    if (matched.length > 0) prdHits.push(`${rel}: ${[...new Set(matched)].join(",")}`);
  }

  assert.deepEqual(alertHits, [], `禁止使用 window.alert()：${alertHits.join(", ")}`);
  assert.deepEqual(prdHits, [], `用户可见代码中不得残留内部 PRD 编号：${prdHits.join("; ")}`);
});

test("WorkspaceSettingsCard.tsx 中 TASKS_EVENT 与 taskCount 均受 __SEEVON_INTELLIGENCE__ 门控保护", () => {
  const src = stripTsComments(
    fs.readFileSync(path.join(SRC_DIR, "pages", "workspace", "WorkspaceSettingsCard.tsx"), "utf8"),
  );
  const lines = src.split("\n");

  const checkGuarded = (symbol) => {
    const usages = [];
    lines.forEach((line, idx) => {
      if (line.trimStart().startsWith("import ")) return;
      if (new RegExp(`\\b${symbol}\\b`).test(line)) usages.push(idx);
    });
    assert.ok(usages.length > 0, `预期在 WorkspaceSettingsCard.tsx 中找到 ${symbol} 的业务使用`);
    for (const lineIdx of usages) {
      const windowText = lines.slice(Math.max(0, lineIdx - 3), lineIdx + 1).join("\n");
      assert.ok(
        windowText.includes("__SEEVON_INTELLIGENCE__"),
        `WorkspaceSettingsCard.tsx 第 ${lineIdx + 1} 行使用 ${symbol} 未位于 __SEEVON_INTELLIGENCE__ 条件分支内`,
      );
    }
  };

  checkGuarded("TASKS_EVENT");
  checkGuarded("taskCount");
});

test("全仓 <input type=\"checkbox\" 均位于 .checkbox / .switch / .delegate-checks 作用域内，防全局 input 撑满破版", () => {
  const tsxFiles = walkFiles(SRC_DIR, [".tsx"]);
  const unscoped = [];

  for (const file of tsxFiles) {
    const rel = path.relative(REPO_ROOT, file);
    const lines = stripTsComments(fs.readFileSync(file, "utf8")).split("\n");
    lines.forEach((line, idx) => {
      if (!/type=["']checkbox["']/.test(line)) return;
      const context = lines.slice(Math.max(0, idx - 5), Math.min(lines.length, idx + 3)).join("\n");
      const scoped =
        /className=["'][^"']*\bcheckbox\b/.test(context) ||
        /className=\{`[^`]*\bcheckbox\b/.test(context) ||
        /className=["'][^"']*\bswitch\b/.test(context) ||
        /role=["']switch["']/.test(context) ||
        /className=["'][^"']*\bdelegate-checks\b/.test(context);
      if (!scoped) unscoped.push(`${rel}:${idx + 1}`);
    });
  }

  assert.deepEqual(unscoped, [], `发现未包裹在 .checkbox / .switch 作用域内的复选框：${unscoped.join(", ")}`);
});
