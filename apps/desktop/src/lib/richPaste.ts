// 剪贴板富文本 HTML 与纯文本 Markdown 的统一语义规范化工具。
// 供 Jira WikiEditor、Confluence PageEditor、工作空间 NoteEditor 以及 Markdown 评论框复用，
// 避免外部应用（终端、IDE、Electron、AI 客户端、浏览器、Office）粘贴进来的布局 CSS 与 <div> 导致格式丢失或异常拆段。
import type { ClipboardEvent } from "react";
import DOMPurify from "dompurify";
import { marked } from "marked";
import TurndownService from "turndown";
import { gfm } from "turndown-plugin-gfm";

export type PasteTarget = "jira" | "confluence" | "tiptap";

const MONOSPACE_FONT_RE =
  /\b(monospace|ui-monospace|sfmono|sf\s*mono|menlo|monaco|consolas|courier(\s*new)?|jetbrains\s*mono|fira\s*code|cascadia(\s*code|\s*mono)?|source\s*code\s*pro|hack|inconsolata|dejavu\s*sans\s*mono|liberation\s*mono|ubuntu\s*mono|roboto\s*mono|ibm\s*plex\s*mono|pt\s*mono|droid\s*sans\s*mono)\b/i;

const INLINE_DISPLAY_RE = /^(inline|inline-block|inline-flex|inline-grid|inline-table|contents)\b/i;
const FLEX_DISPLAY_RE = /^(flex|inline-flex)\b/i;
const PRESERVE_WS_RE = /^(pre|pre-wrap|pre-line|break-spaces)\b/i;

const BLOCK_ELEMENT_TAGS = new Set([
  "P",
  "DIV",
  "H1",
  "H2",
  "H3",
  "H4",
  "H5",
  "H6",
  "UL",
  "OL",
  "LI",
  "TABLE",
  "THEAD",
  "TBODY",
  "TFOOT",
  "TR",
  "TH",
  "TD",
  "BLOCKQUOTE",
  "PRE",
  "HR",
  "SECTION",
  "ARTICLE",
  "HEADER",
  "FOOTER",
  "MAIN",
  "ASIDE",
  "NAV",
  "FIGURE",
  "FIGCAPTION",
  "DL",
  "DT",
  "DD",
]);

const SEMANTIC_RICH_TAGS = new Set([
  "H1",
  "H2",
  "H3",
  "H4",
  "H5",
  "H6",
  "B",
  "STRONG",
  "I",
  "EM",
  "U",
  "INS",
  "S",
  "DEL",
  "STRIKE",
  "CODE",
  "TT",
  "PRE",
  "UL",
  "OL",
  "LI",
  "BLOCKQUOTE",
  "TABLE",
  "A",
  "HR",
]);

const NAMED_COLORS: Record<string, string> = {
  red: "#ff0000",
  crimson: "#dc143c",
  firebrick: "#b22222",
  darkred: "#8b0000",
  tomato: "#ff6347",
  orangered: "#ff4500",
  orange: "#ffa500",
  darkorange: "#ff8c00",
  gold: "#ffd700",
  goldenrod: "#daa520",
  yellow: "#ffff00",
  olive: "#808000",
  green: "#008000",
  darkgreen: "#006400",
  forestgreen: "#228b22",
  seagreen: "#2e8b57",
  teal: "#008080",
  cyan: "#00ffff",
  darkcyan: "#008b8b",
  steelblue: "#4682b4",
  dodgerblue: "#1e90ff",
  royalblue: "#4169e1",
  blue: "#0000ff",
  mediumblue: "#0000cd",
  darkblue: "#00008b",
  navy: "#000080",
  indigo: "#4b0082",
  purple: "#800080",
  rebeccapurple: "#663399",
  blueviolet: "#8a2be2",
  magenta: "#ff00ff",
  deeppink: "#ff1493",
  brown: "#a52a2a",
  chocolate: "#d2691e",
  sienna: "#a0522d",
  gray: "#808080",
  grey: "#808080",
  dimgray: "#696969",
  dimgrey: "#696969",
  slategray: "#708090",
  slategrey: "#708090",
  darkgray: "#a9a9a9",
  darkgrey: "#a9a9a9",
  silver: "#c0c0c0",
  black: "#000000",
  white: "#ffffff",
};

const JIRA_ALLOWED_CLASSES = new Set([
  "panel",
  "code",
  "preformatted",
  "panelHeader",
  "panelContent",
  "codeContent",
  "preformattedContent",
  "alternate",
  "user-hover",
  "issue-link",
]);

function clampByte(n: number): number {
  return Math.max(0, Math.min(255, Math.round(n)));
}

function rgbToHex(r: number, g: number, b: number): string {
  return `#${[r, g, b].map((v) => clampByte(v).toString(16).padStart(2, "0")).join("")}`;
}

function parseRgbChannel(raw: string): number | null {
  const s = raw.trim();
  if (s.endsWith("%")) {
    const p = Number(s.slice(0, -1));
    return Number.isFinite(p) ? (p / 100) * 255 : null;
  }
  const n = Number(s);
  return Number.isFinite(n) ? n : null;
}

function parseAlpha(raw: string | undefined): number {
  if (!raw) return 1;
  const s = raw.trim();
  if (s.endsWith("%")) {
    const p = Number(s.slice(0, -1));
    return Number.isFinite(p) ? p / 100 : 1;
  }
  const n = Number(s);
  return Number.isFinite(n) ? n : 1;
}

function hslToHex(h: number, s: number, l: number): string {
  const sn = Math.max(0, Math.min(100, s)) / 100;
  const ln = Math.max(0, Math.min(100, l)) / 100;
  const hn = ((h % 360) + 360) % 360;
  const c = (1 - Math.abs(2 * ln - 1)) * sn;
  const x = c * (1 - Math.abs(((hn / 60) % 2) - 1));
  const m = ln - c / 2;
  let r = 0;
  let g = 0;
  let b = 0;
  if (hn < 60) [r, g, b] = [c, x, 0];
  else if (hn < 120) [r, g, b] = [x, c, 0];
  else if (hn < 180) [r, g, b] = [0, c, x];
  else if (hn < 240) [r, g, b] = [0, x, c];
  else if (hn < 300) [r, g, b] = [x, 0, c];
  else [r, g, b] = [c, 0, x];
  return rgbToHex((r + m) * 255, (g + m) * 255, (b + m) * 255);
}

/** 将常见 CSS 颜色格式统一解析为 `#rrggbb`（透明色返回 `null`）。 */
export function parseCssColorToHex(color: string | null | undefined): string | null {
  if (!color) return null;
  const c = color.trim().toLowerCase();
  if (!c || c === "inherit" || c === "initial" || c === "unset" || c === "currentcolor" || c === "transparent") return null;
  if (/^#[0-9a-f]{6}$/.test(c)) return c;
  if (/^#[0-9a-f]{3}$/.test(c)) return `#${[...c.slice(1)].map((d) => d + d).join("")}`;
  if (/^#[0-9a-f]{8}$/.test(c)) return parseInt(c.slice(7, 9), 16) === 0 ? null : c.slice(0, 7);
  if (/^#[0-9a-f]{4}$/.test(c)) return parseInt(c[4] + c[4], 16) === 0 ? null : `#${[...c.slice(1, 4)].map((d) => d + d).join("")}`;

  const rgbMatch = c.match(/^rgba?\(\s*([^)]+)\s*\)$/);
  if (rgbMatch) {
    const inner = rgbMatch[1].trim();
    const slashParts = inner.split("/");
    const channels = slashParts[0].includes(",") ? slashParts[0].split(",") : slashParts[0].trim().split(/\s+/);
    if (channels.length >= 3) {
      const alpha = slashParts[1] !== undefined ? parseAlpha(slashParts[1]) : parseAlpha(channels[3]);
      if (alpha <= 0.05) return null;
      const r = parseRgbChannel(channels[0]);
      const g = parseRgbChannel(channels[1]);
      const b = parseRgbChannel(channels[2]);
      if (r !== null && g !== null && b !== null) return rgbToHex(r, g, b);
    }
    return null;
  }

  const hslMatch = c.match(/^hsla?\(\s*([^)]+)\s*\)$/);
  if (hslMatch) {
    const inner = hslMatch[1].trim();
    const slashParts = inner.split("/");
    const channels = slashParts[0].includes(",") ? slashParts[0].split(",") : slashParts[0].trim().split(/\s+/);
    if (channels.length >= 3) {
      const alpha = slashParts[1] !== undefined ? parseAlpha(slashParts[1]) : parseAlpha(channels[3]);
      if (alpha <= 0.05) return null;
      const h = parseFloat(channels[0]);
      const s = parseFloat(channels[1]);
      const l = parseFloat(channels[2]);
      if (Number.isFinite(h) && Number.isFinite(s) && Number.isFinite(l)) return hslToHex(h, s, l);
    }
    return null;
  }

  if (NAMED_COLORS[c]) return NAMED_COLORS[c];
  return null;
}

/**
 * 判断颜色是否属于有意义的语义前景色：
 * 过滤从浅色/深色应用直接复制出来的默认近黑、近白正文色，保留真正的彩色与 Jira 调色板中的中灰（如 `#97a0af`）。
 */
export function isMeaningfulTextColor(hex: string | null | undefined): boolean {
  if (!hex || !/^#[0-9a-f]{6}$/i.test(hex)) return false;
  const r = parseInt(hex.slice(1, 3), 16);
  const g = parseInt(hex.slice(3, 5), 16);
  const b = parseInt(hex.slice(5, 7), 16);
  const max = Math.max(r, g, b);
  const min = Math.min(r, g, b);
  const chroma = max - min;
  if (chroma <= 18 && (max <= 75 || min >= 215)) return false;
  return true;
}

export function isMonospaceFont(fontFamily: string | null | undefined): boolean {
  return Boolean(fontFamily && MONOSPACE_FONT_RE.test(fontFamily));
}

export function isBoldWeight(fontWeight: string | null | undefined): boolean {
  if (!fontWeight) return false;
  const w = fontWeight.trim().toLowerCase();
  if (w === "bold" || w === "bolder") return true;
  const num = Number(w);
  return Number.isFinite(num) && num >= 550;
}

export function isItalicStyle(fontStyle: string | null | undefined): boolean {
  return Boolean(fontStyle && /^(italic|oblique)\b/i.test(fontStyle.trim()));
}

export function isInlineDisplay(display: string | null | undefined): boolean {
  return Boolean(display && INLINE_DISPLAY_RE.test(display.trim()));
}

export function isHorizontalFlex(display: string | null | undefined, flexDirection: string | null | undefined): boolean {
  if (!display || !FLEX_DISPLAY_RE.test(display.trim())) return false;
  return !flexDirection || !/^(column|column-reverse)\b/i.test(flexDirection.trim());
}

export function preservesNewlines(whiteSpace: string | null | undefined): boolean {
  return Boolean(whiteSpace && PRESERVE_WS_RE.test(whiteSpace.trim()));
}

/** 读取元素内联样式属性（同时兼容浏览器 `CSSStyleDeclaration` 与纯 `style` 属性字符串）。 */
export function styleProp(el: HTMLElement, camel: string, kebab: string): string {
  const fromObj = (el.style as unknown as Record<string, string | undefined> | undefined)?.[camel];
  if (fromObj) return fromObj.trim();
  const raw = el.getAttribute?.("style");
  if (!raw) return "";
  const re = new RegExp(`(?:^|;)\\s*${kebab}\\s*:\\s*([^;]+)`, "i");
  return raw.match(re)?.[1]?.trim() ?? "";
}

function hasQuoteLeftBorder(el: HTMLElement): boolean {
  const borderLeft = styleProp(el, "borderLeft", "border-left").toLowerCase();
  const borderLeftWidth = styleProp(el, "borderLeftWidth", "border-left-width").toLowerCase();
  const border = styleProp(el, "border", "border").toLowerCase();
  if (border && !border.startsWith("0") && !border.includes("none")) return false;
  if (borderLeft && !/^0(?:px|em|rem)?\b/.test(borderLeft) && !borderLeft.includes("none") && !borderLeft.includes("hidden")) {
    return true;
  }
  if (borderLeftWidth && !/^0(?:px|em|rem)?\b/.test(borderLeftWidth) && borderLeftWidth !== "none") {
    return true;
  }
  return false;
}

/**
 * 判断纯文本是否具有明显的 GFM Markdown 语法特征（用于支持“复制 Markdown 后直接粘贴到可视化编辑器”）。
 * 会主动排除已是 Jira Wiki 标记的文本（如 `{code}`、`{quote}`、`h1. `、`[~user]`）及普通单行文本。
 */
export function looksLikeMarkdown(text: string): boolean {
  const trimmed = text.trim();
  if (!trimmed) return false;
  // 已经是 Jira Wiki 标记时不按 Markdown 二次转换
  if (
    /\{(?:code(?::[^\s}]+)?|noformat|quote|panel(?::[^}]+)?|color:[^}]+)\}/.test(trimmed) ||
    /\[~[^\s\]]+\]/.test(trimmed) ||
    /^h[1-6]\.\s+\S/m.test(trimmed) ||
    /^bq\.\s+\S/m.test(trimmed) ||
    /^\|\|[^|\n]+\|\|\s*$/m.test(trimmed)
  ) {
    return false;
  }

  // 高置信度整块结构
  if (/^```[\w+-]*[ \t]*\r?\n[\s\S]*?\r?\n```[ \t]*$/m.test(trimmed)) return true;
  if (/^\|[^\n]+\|\r?\n\|[\s:|-]+\|/m.test(trimmed)) return true;
  if (/^[ \t]*[-*+]\s+\[[ xX]\]\s+\S/m.test(trimmed)) return true;

  let score = 0;
  if (/^#{1,6}\s+\S/m.test(trimmed)) score += 2;
  if (/\*\*[^*\n]+\*\*/.test(trimmed)) score += 2;
  if (/\[[^\]\n]+\]\((?:https?|mailto):[^)\s]+\)/.test(trimmed)) score += 2;
  if (/`[^`\n]+`/.test(trimmed)) score += 1;
  if (/~~[^~\n]+~~/.test(trimmed)) score += 1;
  if (/^>\s+\S/m.test(trimmed)) score += 1;
  if ((trimmed.match(/^[ \t]*[-*+]\s+\S/gm)?.length ?? 0) >= 2) score += 1;
  if ((trimmed.match(/^[ \t]*\d+\.\s+\S/gm)?.length ?? 0) >= 2) score += 1;
  if (/^[ \t]*([-*_])\1{2,}[ \t]*$/m.test(trimmed)) score += 1;

  return score >= 2;
}

function extractLanguage(el: Element): string | null {
  const check = (node: Element | null): string | null => {
    if (!node) return null;
    for (const cls of Array.from(node.classList ?? [])) {
      if (cls.startsWith("language-")) return cls.slice(9) || null;
      if (cls.startsWith("lang-")) return cls.slice(5) || null;
      if (cls.startsWith("code-") && cls !== "code-object") return cls.slice(5) || null;
    }
    return null;
  };
  return check(el) ?? check(el.querySelector("code, pre"));
}

/** 递归提取 `<pre>` 内纯文本，保留 `<br>` 与子块级元素（`<div>`/`<p>`）带来的换行。 */
export function extractPreformattedText(node: Node): string {
  const parts: string[] = [];
  const walk = (cur: Node) => {
    if (cur.nodeType === 3) {
      parts.push(cur.textContent ?? "");
      return;
    }
    if (cur.nodeType !== 1) return;
    const el = cur as HTMLElement;
    const tag = el.tagName;
    if (tag === "BR") {
      parts.push("\n");
      return;
    }
    const isLineBlock = tag === "DIV" || tag === "P" || tag === "LI" || tag === "TR";
    if (isLineBlock && parts.length > 0 && !parts[parts.length - 1].endsWith("\n")) {
      parts.push("\n");
    }
    el.childNodes.forEach(walk);
    if (isLineBlock && parts.length > 0 && !parts[parts.length - 1].endsWith("\n")) {
      parts.push("\n");
    }
  };
  node.childNodes.forEach(walk);
  return parts.join("").replace(/\r\n?/g, "\n").replace(/\n$/, "");
}

function isPureMonospaceCodeFragment(root: ParentNode): boolean {
  const elements = Array.from(root.querySelectorAll("*"));
  if (elements.length === 0) return false;
  for (const el of elements) {
    if (["H1", "H2", "H3", "H4", "H5", "H6", "UL", "OL", "LI", "TABLE", "BLOCKQUOTE", "A", "HR"].includes(el.tagName)) {
      return false;
    }
  }
  const topElements = Array.from(root.childNodes).filter(
    (n) => n.nodeType === 1 || (n.nodeType === 3 && Boolean(n.textContent?.trim())),
  );
  if (topElements.length !== 1 || topElements[0].nodeType !== 1) return false;
  const container = topElements[0] as HTMLElement;
  if (container.tagName === "PRE") return false;
  const mono = isMonospaceFont(styleProp(container, "fontFamily", "font-family"));
  const ws = preservesNewlines(styleProp(container, "whiteSpace", "white-space"));
  if (!mono || !ws) return false;
  const text = extractPreformattedText(container);
  return text.includes("\n");
}

interface InlineStyleFlags {
  bold: boolean;
  italic: boolean;
  underline: boolean;
  strike: boolean;
  code: boolean;
  color: string | null;
}

function readInlineStyles(el: HTMLElement, target: PasteTarget, skipUnderline: boolean, skipColor: boolean): InlineStyleFlags {
  const tag = el.tagName;
  const fontFamily = styleProp(el, "fontFamily", "font-family");
  const fontWeight = styleProp(el, "fontWeight", "font-weight");
  const fontStyle = styleProp(el, "fontStyle", "font-style");
  const deco = styleProp(el, "textDecoration", "text-decoration");
  const decoLine = styleProp(el, "textDecorationLine", "text-decoration-line");
  const combinedDeco = `${deco} ${decoLine}`.toLowerCase();
  const rawColor = el.tagName === "FONT" ? (el.getAttribute("color") || styleProp(el, "color", "color")) : styleProp(el, "color", "color");
  const hex = target === "jira" && !skipColor ? parseCssColorToHex(rawColor) : null;
  const color = hex && isMeaningfulTextColor(hex) ? hex : null;

  return {
    bold: isBoldWeight(fontWeight),
    italic: isItalicStyle(fontStyle),
    underline: !skipUnderline && combinedDeco.includes("underline") && tag !== "A",
    strike: combinedDeco.includes("line-through"),
    code: isMonospaceFont(fontFamily) && tag !== "CODE" && tag !== "TT" && tag !== "PRE",
    color,
  };
}

function hasAnyInlineStyle(flags: InlineStyleFlags): boolean {
  return flags.bold || flags.italic || flags.underline || flags.strike || flags.code || flags.color !== null;
}

function wrapNodesWithStyles(doc: Document, nodes: Node[], flags: InlineStyleFlags, target: PasteTarget): Node[] {
  if (nodes.length === 0 || !hasAnyInlineStyle(flags)) return nodes;
  const wrap = (tag: string, attrs?: Record<string, string>) => {
    const el = doc.createElement(tag);
    if (attrs) {
      for (const [k, v] of Object.entries(attrs)) el.setAttribute(k, v);
    }
    nodes.forEach((n) => el.appendChild(n));
    nodes = [el];
  };
  if (flags.code) wrap("code");
  if (flags.strike) wrap(target === "confluence" ? "del" : "s");
  if (flags.underline) wrap("u");
  if (flags.italic) wrap("em");
  if (flags.bold) wrap("strong");
  if (flags.color && target === "jira") wrap("span", { style: `color: ${flags.color}` });
  return nodes;
}

function isJiraSpecialDiv(el: HTMLElement): boolean {
  const cls = el.classList;
  if (!cls) return false;
  return (cls.contains("code") && cls.contains("panel")) || (cls.contains("preformatted") && cls.contains("panel")) || cls.contains("panel");
}

function isTreatedAsInlineElement(el: HTMLElement, parentInline: boolean, parentHorizontalFlex: boolean): boolean {
  const tag = el.tagName;
  if (!BLOCK_ELEMENT_TAGS.has(tag)) {
    const display = styleProp(el, "display", "display").toLowerCase();
    if (display === "block" || display === "list-item" || display === "table") return false;
    return true;
  }
  if (tag === "DIV" || tag === "P") {
    if (isJiraSpecialDiv(el)) return false;
    const display = styleProp(el, "display", "display");
    if (isInlineDisplay(display)) return true;
    if (parentHorizontalFlex && !display) return true;
    if (parentInline && (!display || isInlineDisplay(display))) return true;
  }
  return false;
}

function containsBlockChildren(el: HTMLElement, parentHorizontalFlex: boolean): boolean {
  for (const child of Array.from(el.childNodes)) {
    if (child.nodeType !== 1) continue;
    const childEl = child as HTMLElement;
    if (!isTreatedAsInlineElement(childEl, false, parentHorizontalFlex)) return true;
  }
  return false;
}

interface NormalizeCtx {
  doc: Document;
  target: PasteTarget;
  inPre: boolean;
  inCode: boolean;
  inInline: boolean;
  preserveNewlines: boolean;
  parentHorizontalFlex: boolean;
}

function textToNodes(text: string, ctx: NormalizeCtx): Node[] {
  if (!text) return [];
  if (ctx.inPre || !ctx.preserveNewlines) {
    return [ctx.doc.createTextNode(text)];
  }
  const normalized = text.replace(/\r\n?/g, "\n");
  if (!normalized.includes("\n")) return [ctx.doc.createTextNode(normalized)];
  const lines = normalized.split("\n");
  const out: Node[] = [];
  for (let i = 0; i < lines.length; i++) {
    if (i > 0) out.push(ctx.doc.createElement("br"));
    const part = lines[i];
    if (part) out.push(ctx.doc.createTextNode(part));
  }
  return out;
}

function trimEdgeBreaks(nodes: Node[]) {
  while (nodes.length > 0) {
    const first = nodes[0];
    if (first.nodeType === 1 && (first as HTMLElement).tagName === "BR") {
      nodes.shift();
      continue;
    }
    if (first.nodeType === 3 && !first.textContent?.trim()) {
      if (nodes.length > 1 && nodes[1].nodeType === 1 && (nodes[1] as HTMLElement).tagName === "BR") {
        nodes.shift();
        continue;
      }
    }
    break;
  }
  while (nodes.length > 0) {
    const last = nodes[nodes.length - 1];
    if (last.nodeType === 1 && (last as HTMLElement).tagName === "BR") {
      nodes.pop();
      continue;
    }
    if (last.nodeType === 3 && !last.textContent?.trim()) {
      if (nodes.length > 1 && nodes[nodes.length - 2].nodeType === 1 && (nodes[nodes.length - 2] as HTMLElement).tagName === "BR") {
        nodes.pop();
        continue;
      }
    }
    break;
  }
}

function normalizeChildren(parent: Node, ctx: NormalizeCtx): Node[] {
  const out: Node[] = [];
  parent.childNodes.forEach((child) => {
    out.push(...normalizeNode(child, ctx));
  });
  return out;
}

function normalizeInlineContainer(el: HTMLElement, ctx: NormalizeCtx, wrapTag?: string): Node[] {
  const nextCtx: NormalizeCtx = {
    ...ctx,
    inInline: true,
    inCode: ctx.inCode || wrapTag === "code",
    preserveNewlines: ctx.preserveNewlines || preservesNewlines(styleProp(el, "whiteSpace", "white-space")),
    parentHorizontalFlex: isHorizontalFlex(styleProp(el, "display", "display"), styleProp(el, "flexDirection", "flex-direction")),
  };
  let children = normalizeChildren(el, nextCtx);
  const flags = readInlineStyles(el, ctx.target, wrapTag === "a", ctx.inCode || wrapTag === "code" || wrapTag === "a");
  if (wrapTag === "code") {
    const codeEl = ctx.doc.createElement("code");
    codeEl.textContent = extractPreformattedText(el);
    if (!codeEl.textContent) return [];
    const outerFlags = { ...flags, code: false };
    return wrapNodesWithStyles(ctx.doc, [codeEl], outerFlags, ctx.target);
  }
  if (wrapTag) {
    const wrapped = ctx.doc.createElement(wrapTag);
    children.forEach((n) => wrapped.appendChild(n));
    children = [wrapped];
  }
  return wrapNodesWithStyles(ctx.doc, children, flags, ctx.target);
}

function splitInlineNodesIntoParagraphs(doc: Document, nodes: Node[]): Node[] {
  // 把连续两个以上 <br> 拆为独立段落，单 <br> 保留为段内换行
  const paragraphs: Node[][] = [[]];
  let brRun = 0;
  for (const node of nodes) {
    if (node.nodeType === 1 && (node as HTMLElement).tagName === "BR") {
      brRun++;
      if (brRun === 2) {
        // 移除前一个 <br> 并开启新段落
        const cur = paragraphs[paragraphs.length - 1];
        if (cur.length > 0 && cur[cur.length - 1].nodeType === 1 && (cur[cur.length - 1] as HTMLElement).tagName === "BR") {
          cur.pop();
        }
        paragraphs.push([]);
      } else if (brRun === 1) {
        paragraphs[paragraphs.length - 1].push(node);
      }
      continue;
    }
    if (node.nodeType === 3 && !node.textContent?.trim() && brRun > 0) {
      continue;
    }
    brRun = 0;
    paragraphs[paragraphs.length - 1].push(node);
  }
  const result: Node[] = [];
  for (const group of paragraphs) {
    trimEdgeBreaks(group);
    const hasContent = group.some((n) => (n.nodeType === 3 ? Boolean(n.textContent?.trim()) : true));
    if (!hasContent) continue;
    const p = doc.createElement("p");
    group.forEach((n) => p.appendChild(n));
    result.push(p);
  }
  return result;
}

function wrapBlockResultsWithInlineStyles(doc: Document, nodes: Node[], flags: InlineStyleFlags, target: PasteTarget): Node[] {
  if (!hasAnyInlineStyle(flags)) return nodes;
  return nodes.map((node) => {
    if (node.nodeType === 1) {
      const el = node as HTMLElement;
      if (el.tagName === "P" || /^H[1-6]$/.test(el.tagName)) {
        const inner = Array.from(el.childNodes);
        const wrapped = wrapNodesWithStyles(doc, inner, flags, target);
        wrapped.forEach((n) => el.appendChild(n));
        return el;
      }
    }
    return node;
  });
}

function normalizeBlockWrapper(el: HTMLElement, ctx: NormalizeCtx): Node[] {
  const display = styleProp(el, "display", "display");
  const flexDir = styleProp(el, "flexDirection", "flex-direction");
  const horizontalFlex = isHorizontalFlex(display, flexDir);
  const preserve = ctx.preserveNewlines || preservesNewlines(styleProp(el, "whiteSpace", "white-space"));
  const flags = readInlineStyles(el, ctx.target, false, ctx.inCode);

  if (hasQuoteLeftBorder(el)) {
    const bq = ctx.doc.createElement("blockquote");
    const inner = normalizeBlockChildren(el, { ...ctx, preserveNewlines: preserve, parentHorizontalFlex: horizontalFlex });
    wrapBlockResultsWithInlineStyles(ctx.doc, inner, flags, ctx.target).forEach((n) => bq.appendChild(n));
    return bq.childNodes.length ? [bq] : [];
  }

  // 水平 flex 行或只含行内内容的块级容器：收敛为单个或多个 <p>
  if (horizontalFlex || !containsBlockChildren(el, horizontalFlex)) {
    const inlineCtx: NormalizeCtx = {
      ...ctx,
      inInline: true,
      preserveNewlines: preserve,
      parentHorizontalFlex: horizontalFlex,
    };
    const inlineNodes = normalizeChildren(el, inlineCtx);
    const paragraphs = splitInlineNodesIntoParagraphs(ctx.doc, inlineNodes);
    return wrapBlockResultsWithInlineStyles(ctx.doc, paragraphs, flags, ctx.target);
  }

  const blocks = normalizeBlockChildren(el, { ...ctx, preserveNewlines: preserve, parentHorizontalFlex: false });
  return wrapBlockResultsWithInlineStyles(ctx.doc, blocks, flags, ctx.target);
}

function normalizeBlockChildren(parent: Node, ctx: NormalizeCtx): Node[] {
  const out: Node[] = [];
  let pendingInline: Node[] = [];
  const flushInline = () => {
    if (pendingInline.length === 0) return;
    out.push(...splitInlineNodesIntoParagraphs(ctx.doc, pendingInline));
    pendingInline = [];
  };
  parent.childNodes.forEach((child) => {
    if (child.nodeType === 1 && !isTreatedAsInlineElement(child as HTMLElement, false, ctx.parentHorizontalFlex)) {
      flushInline();
      out.push(...normalizeNode(child, { ...ctx, inInline: false }));
    } else {
      pendingInline.push(...normalizeNode(child, { ...ctx, inInline: true }));
    }
  });
  flushInline();
  return out;
}

function normalizeNode(node: Node, ctx: NormalizeCtx): Node[] {
  if (node.nodeType === 3) {
    return textToNodes(node.textContent ?? "", ctx);
  }
  if (node.nodeType !== 1) return [];
  const el = node as HTMLElement;
  const tag = el.tagName;

  if (tag === "SCRIPT" || tag === "STYLE" || tag === "META" || tag === "LINK" || tag === "TITLE") return [];

  if (tag === "BR") return [ctx.doc.createElement("br")];
  if (tag === "HR") return [ctx.doc.createElement("hr")];

  if (tag === "PRE") {
    const text = extractPreformattedText(el);
    const lang = extractLanguage(el);
    const pre = ctx.doc.createElement("pre");
    if (ctx.target === "jira") {
      if (lang) pre.className = `code-${lang}`;
      pre.textContent = text;
    } else if (ctx.target === "tiptap") {
      const code = ctx.doc.createElement("code");
      if (lang) code.className = `language-${lang}`;
      code.textContent = text;
      pre.appendChild(code);
    } else {
      pre.textContent = text;
    }
    return [pre];
  }

  if (tag === "CODE" || tag === "TT" || tag === "KBD" || tag === "SAMP" || tag === "VAR") {
    return normalizeInlineContainer(el, ctx, "code");
  }

  if (tag === "B" || tag === "STRONG") return normalizeInlineContainer(el, ctx, "strong");
  if (tag === "I" || tag === "EM") return normalizeInlineContainer(el, ctx, "em");
  if (tag === "U" || tag === "INS") return normalizeInlineContainer(el, ctx, "u");
  if (tag === "S" || tag === "DEL" || tag === "STRIKE") {
    return normalizeInlineContainer(el, ctx, ctx.target === "confluence" ? "del" : "s");
  }
  if (tag === "SUP") return normalizeInlineContainer(el, ctx, "sup");
  if (tag === "SUB") return normalizeInlineContainer(el, ctx, "sub");
  if (tag === "CITE") return normalizeInlineContainer(el, ctx, ctx.target === "jira" ? "cite" : "em");

  if (tag === "A") {
    const href = el.getAttribute("href");
    const isJiraMention = ctx.target === "jira" && (el.classList.contains("user-hover") || Boolean(el.dataset?.username));
    const isJiraIssue = ctx.target === "jira" && el.classList.contains("issue-link") && Boolean(el.dataset?.issueKey);
    const isJiraAtt = ctx.target === "jira" && Boolean(el.dataset?.attachment);
    if (isJiraMention || isJiraIssue || isJiraAtt) {
      const a = ctx.doc.createElement("a");
      if (href) a.setAttribute("href", href);
      if (el.getAttribute("rel")) a.setAttribute("rel", el.getAttribute("rel")!);
      if (el.dataset?.username) a.dataset.username = el.dataset.username;
      if (el.dataset?.issueKey) a.dataset.issueKey = el.dataset.issueKey;
      if (el.dataset?.attachment) a.dataset.attachment = el.dataset.attachment;
      const keepClasses = Array.from(el.classList).filter((c) => JIRA_ALLOWED_CLASSES.has(c));
      if (keepClasses.length) a.className = keepClasses.join(" ");
      a.textContent = el.textContent ?? "";
      return [a];
    }
    const innerCtx: NormalizeCtx = {
      ...ctx,
      inInline: true,
      preserveNewlines: ctx.preserveNewlines || preservesNewlines(styleProp(el, "whiteSpace", "white-space")),
    };
    const children = normalizeChildren(el, innerCtx);
    const flags = readInlineStyles(el, ctx.target, true, true);
    if (href && /^(https?|mailto):/i.test(href.trim())) {
      const a = ctx.doc.createElement("a");
      a.setAttribute("href", href.trim());
      wrapNodesWithStyles(ctx.doc, children, { ...flags, color: null, underline: false }, ctx.target).forEach((n) => a.appendChild(n));
      return [a];
    }
    // 非 http/mailto 链接（例如 file://、vscode:// 被剥离 href 后）：保留语义内联样式（如等宽代码、加粗），去掉无意义的链接下划线与蓝色
    return wrapNodesWithStyles(ctx.doc, children, { ...flags, color: null, underline: false }, ctx.target);
  }

  if (tag === "IMG") {
    if (ctx.target !== "tiptap") return [];
    const src = el.getAttribute("src") ?? "";
    if (!/^(https?:|ws:\/\/)/i.test(src)) return [];
    const img = ctx.doc.createElement("img");
    img.setAttribute("src", src);
    if (el.getAttribute("alt")) img.setAttribute("alt", el.getAttribute("alt")!);
    return [img];
  }

  if (tag === "INPUT" && el.getAttribute("type")?.toLowerCase() === "checkbox") {
    if (ctx.target === "tiptap") {
      const input = ctx.doc.createElement("input");
      input.setAttribute("type", "checkbox");
      if (el.hasAttribute("checked")) input.setAttribute("checked", "");
      return [input];
    }
    return [ctx.doc.createTextNode(el.hasAttribute("checked") ? "☑ " : "☐ ")];
  }

  if (/^H[1-6]$/.test(tag)) {
    const h = ctx.doc.createElement(tag.toLowerCase());
    const children = normalizeChildren(el, {
      ...ctx,
      inInline: true,
      preserveNewlines: ctx.preserveNewlines || preservesNewlines(styleProp(el, "whiteSpace", "white-space")),
    });
    const flags = readInlineStyles(el, ctx.target, false, ctx.inCode);
    // 标题本身自带字重，不额外套一层 <strong>
    wrapNodesWithStyles(ctx.doc, children, { ...flags, bold: false }, ctx.target).forEach((n) => h.appendChild(n));
    return h.childNodes.length ? [h] : [];
  }

  if (tag === "BLOCKQUOTE") {
    const bq = ctx.doc.createElement("blockquote");
    const blocks = normalizeBlockChildren(el, {
      ...ctx,
      inInline: false,
      preserveNewlines: ctx.preserveNewlines || preservesNewlines(styleProp(el, "whiteSpace", "white-space")),
      parentHorizontalFlex: false,
    });
    blocks.forEach((n) => bq.appendChild(n));
    return bq.childNodes.length ? [bq] : [];
  }

  if (tag === "UL" || tag === "OL") {
    const list = ctx.doc.createElement(tag.toLowerCase());
    if (ctx.target === "jira" && el.classList.contains("alternate")) list.className = "alternate";
    el.childNodes.forEach((child) => {
      if (child.nodeType !== 1) return;
      const childEl = child as HTMLElement;
      if (childEl.tagName === "LI") {
        const li = ctx.doc.createElement("li");
        const preserve = ctx.preserveNewlines || preservesNewlines(styleProp(childEl, "whiteSpace", "white-space"));
        const liFlags = readInlineStyles(childEl, ctx.target, false, ctx.inCode);
        const rawChildren = normalizeListItemChildren(childEl, {
          ...ctx,
          inInline: false,
          preserveNewlines: preserve,
          parentHorizontalFlex: false,
        });
        wrapBlockResultsWithInlineStyles(ctx.doc, rawChildren, liFlags, ctx.target).forEach((n) => li.appendChild(n));
        if (li.childNodes.length) list.appendChild(li);
      } else if (childEl.tagName === "UL" || childEl.tagName === "OL") {
        normalizeNode(childEl, ctx).forEach((n) => list.appendChild(n));
      }
    });
    return list.childNodes.length ? [list] : [];
  }

  if (tag === "TABLE") {
    const table = ctx.doc.createElement("table");
    const tbody = ctx.doc.createElement("tbody");
    const rows = Array.from(el.querySelectorAll("tr")).filter((tr) => tr.closest("table") === el);
    for (const tr of rows) {
      const newTr = ctx.doc.createElement("tr");
      for (const cell of Array.from(tr.children)) {
        if (cell.tagName !== "TH" && cell.tagName !== "TD") continue;
        const cellEl = cell as HTMLElement;
        const newCell = ctx.doc.createElement(cellEl.tagName.toLowerCase());
        if (ctx.target === "confluence") {
          const colspan = cellEl.getAttribute("colspan");
          const rowspan = cellEl.getAttribute("rowspan");
          if (colspan) newCell.setAttribute("colspan", colspan);
          if (rowspan) newCell.setAttribute("rowspan", rowspan);
        }
        const blocks = normalizeBlockChildren(cellEl, {
          ...ctx,
          inInline: false,
          preserveNewlines: ctx.preserveNewlines || preservesNewlines(styleProp(cellEl, "whiteSpace", "white-space")),
          parentHorizontalFlex: false,
        });
        const flags = readInlineStyles(cellEl, ctx.target, false, ctx.inCode);
        wrapBlockResultsWithInlineStyles(ctx.doc, blocks, flags, ctx.target).forEach((n) => newCell.appendChild(n));
        newTr.appendChild(newCell);
      }
      if (newTr.childNodes.length) tbody.appendChild(newTr);
    }
    if (tbody.childNodes.length) table.appendChild(tbody);
    return table.childNodes.length ? [table] : [];
  }

  // Jira 自身复制出的 panel / code panel / preformatted panel
  if (tag === "DIV" && isJiraSpecialDiv(el)) {
    const cls = el.classList;
    if (cls.contains("code") && cls.contains("panel")) {
      const pre = el.querySelector("pre");
      const text = pre ? extractPreformattedText(pre) : extractPreformattedText(el);
      const lang = extractLanguage(pre ?? el);
      if (ctx.target === "jira") {
        const panel = ctx.doc.createElement("div");
        panel.className = "code panel";
        const newPre = ctx.doc.createElement("pre");
        if (lang) newPre.className = `code-${lang}`;
        newPre.textContent = text;
        panel.appendChild(newPre);
        return [panel];
      }
      const newPre = ctx.doc.createElement("pre");
      if (ctx.target === "tiptap") {
        const code = ctx.doc.createElement("code");
        if (lang) code.className = `language-${lang}`;
        code.textContent = text;
        newPre.appendChild(code);
      } else {
        newPre.textContent = text;
      }
      return [newPre];
    }
    if (cls.contains("preformatted") && cls.contains("panel")) {
      const pre = el.querySelector("pre");
      const newPre = ctx.doc.createElement("pre");
      newPre.textContent = pre ? extractPreformattedText(pre) : extractPreformattedText(el);
      return [newPre];
    }
    if (cls.contains("panel") && ctx.target === "jira") {
      const panel = ctx.doc.createElement("div");
      panel.className = "panel";
      const header = el.querySelector(":scope > .panelHeader");
      const content = (el.querySelector(":scope > .panelContent") ?? el) as HTMLElement;
      if (header?.textContent?.trim()) {
        const newHeader = ctx.doc.createElement("div");
        newHeader.className = "panelHeader";
        newHeader.textContent = header.textContent.trim();
        panel.appendChild(newHeader);
      }
      const newContent = ctx.doc.createElement("div");
      newContent.className = "panelContent";
      normalizeBlockChildren(content, { ...ctx, inInline: false, parentHorizontalFlex: false }).forEach((n) => newContent.appendChild(n));
      panel.appendChild(newContent);
      return [panel];
    }
  }

  // 行内显示的 <div> / <p>（例如 display: inline / inline-block / inline-flex 或水平 flex 子项）降级为行内语义节点，不再拆段
  if ((tag === "DIV" || tag === "P") && isTreatedAsInlineElement(el, ctx.inInline, ctx.parentHorizontalFlex)) {
    return normalizeInlineContainer(el, ctx);
  }

  if (tag === "DIV" || tag === "P" || tag === "SECTION" || tag === "ARTICLE" || tag === "HEADER" || tag === "FOOTER" || tag === "MAIN" || tag === "ASIDE" || tag === "FIGURE" || tag === "FIGCAPTION" || tag === "DL" || tag === "DT" || tag === "DD") {
    return normalizeBlockWrapper(el, ctx);
  }

  // 其余行内元素（SPAN / FONT / MARK / ABBR 等）
  return normalizeInlineContainer(el, ctx);
}

function normalizeListItemChildren(li: HTMLElement, ctx: NormalizeCtx): Node[] {
  const out: Node[] = [];
  let inlineBuf: Node[] = [];
  const flushInline = () => {
    trimEdgeBreaks(inlineBuf);
    const hasContent = inlineBuf.some((n) => (n.nodeType === 3 ? Boolean(n.textContent?.trim()) : true));
    if (!hasContent) {
      inlineBuf = [];
      return;
    }
    if (out.length === 0) {
      inlineBuf.forEach((n) => out.push(n));
    } else {
      const p = ctx.doc.createElement("p");
      inlineBuf.forEach((n) => p.appendChild(n));
      out.push(p);
    }
    inlineBuf = [];
  };

  li.childNodes.forEach((child) => {
    if (child.nodeType === 1) {
      const el = child as HTMLElement;
      if (el.tagName === "UL" || el.tagName === "OL" || el.tagName === "PRE" || el.tagName === "BLOCKQUOTE" || el.tagName === "TABLE") {
        flushInline();
        out.push(...normalizeNode(el, ctx));
        return;
      }
      if (!isTreatedAsInlineElement(el, false, false)) {
        const normalized = normalizeNode(el, ctx);
        for (const item of normalized) {
          if (item.nodeType === 1 && (item as HTMLElement).tagName === "P" && out.length === 0 && inlineBuf.length === 0) {
            Array.from(item.childNodes).forEach((n) => inlineBuf.push(n));
            flushInline();
          } else {
            flushInline();
            out.push(item);
          }
        }
        return;
      }
    }
    inlineBuf.push(...normalizeNode(child, { ...ctx, inInline: true }));
  });
  flushInline();
  return out;
}

/**
 * 规范化已经清洗并解析好的 DOM 容器节点，返回标准语义 HTML 字符串。
 * 拆分为独立纯 DOM 入口，方便在 Node 单元测试中直接测试完整转换逻辑。
 */
export function normalizeHtmlRoot(root: ParentNode, doc: Document, target: PasteTarget): string {
  // 纯等宽预格式化代码片段（如直接从 VS Code / 编辑器复制代码）整体归一为 <pre>
  if (isPureMonospaceCodeFragment(root)) {
    const text = extractPreformattedText(root);
    const pre = doc.createElement("pre");
    if (target === "tiptap") {
      const code = doc.createElement("code");
      code.textContent = text;
      pre.appendChild(code);
    } else {
      pre.textContent = text;
    }
    const wrapper = doc.createElement("div");
    wrapper.appendChild(pre);
    return wrapper.innerHTML;
  }

  const ctx: NormalizeCtx = {
    doc,
    target,
    inPre: false,
    inCode: false,
    inInline: false,
    preserveNewlines: false,
    parentHorizontalFlex: false,
  };

  // 若剪贴板本身仅包含行内碎片（例如在段落中间粘贴一段加粗词或行内代码），不要强行包一层 <p> 打断当前段落
  const hasTopLevelBlock = Array.from(root.childNodes).some(
    (child) => child.nodeType === 1 && !isTreatedAsInlineElement(child as HTMLElement, false, false),
  );
  const out = doc.createElement("div");
  if (!hasTopLevelBlock) {
    const inlineNodes = normalizeChildren(root as unknown as Node, { ...ctx, inInline: true });
    const hasDoubleBr = inlineNodes.some(
      (n, idx) =>
        n.nodeType === 1 &&
        (n as HTMLElement).tagName === "BR" &&
        idx + 1 < inlineNodes.length &&
        inlineNodes[idx + 1].nodeType === 1 &&
        (inlineNodes[idx + 1] as HTMLElement).tagName === "BR",
    );
    const result = hasDoubleBr ? splitInlineNodesIntoParagraphs(doc, inlineNodes) : inlineNodes;
    result.forEach((n) => out.appendChild(n));
    return out.innerHTML;
  }

  const normalized = normalizeBlockChildren(root as unknown as Node, ctx);
  normalized.forEach((n) => out.appendChild(n));
  return out.innerHTML;
}

const SANITIZE_TAGS = [
  "p",
  "div",
  "br",
  "b",
  "strong",
  "i",
  "em",
  "u",
  "ins",
  "s",
  "del",
  "strike",
  "sup",
  "sub",
  "code",
  "tt",
  "kbd",
  "samp",
  "var",
  "cite",
  "pre",
  "h1",
  "h2",
  "h3",
  "h4",
  "h5",
  "h6",
  "ul",
  "ol",
  "li",
  "table",
  "thead",
  "tbody",
  "tfoot",
  "tr",
  "th",
  "td",
  "a",
  "blockquote",
  "hr",
  "span",
  "font",
  "mark",
  "section",
  "article",
  "header",
  "footer",
  "main",
  "aside",
  "figure",
  "figcaption",
  "dl",
  "dt",
  "dd",
  "input",
];

/**
 * 清洗并规范化剪贴板中的 `text/html`，输出干净、语义对齐的 HTML：
 * - 保留结构、粗体、斜体、下划线、删除线、行内代码、代码块、列表、表格、引用、链接与有意义的文字颜色；
 * - 消除外部 `white-space: pre`、行内 `<div>`、flex 排版等造成的“编辑器内看似正常、提交后乱换行/丢样式”失真。
 */
export function normalizePastedHtml(html: string, options: { target: PasteTarget }): string {
  const allowedTags = options.target === "tiptap" ? [...SANITIZE_TAGS, "img"] : SANITIZE_TAGS;
  const fragment = DOMPurify.sanitize(html, {
    RETURN_DOM_FRAGMENT: true,
    ALLOWED_TAGS: allowedTags,
    ALLOWED_ATTR: [
      "href",
      "style",
      "color",
      "class",
      "colspan",
      "rowspan",
      "type",
      "checked",
      "rel",
      "data-username",
      "data-issue-key",
      "data-attachment",
      ...(options.target === "tiptap" ? ["src", "alt"] : []),
    ],
  });
  return normalizeHtmlRoot(fragment, document, options.target);
}

/** 将纯文本 GFM Markdown 解析并规范化为适合目标编辑器的干净 HTML。 */
export function markdownToCleanHtml(markdown: string, options: { target: PasteTarget; breaks?: boolean }): string {
  const rawHtml = marked.parse(markdown, { async: false, gfm: true, breaks: options.breaks ?? true }) as string;
  return normalizePastedHtml(rawHtml, { target: options.target });
}

function hasSemanticFormatting(root: ParentNode): boolean {
  const elements = Array.from(root.querySelectorAll("*"));
  return elements.some((el) => {
    if (el.tagName === "A") return Boolean(el.getAttribute("href"));
    return SEMANTIC_RICH_TAGS.has(el.tagName);
  });
}

/**
 * 将剪贴板 `text/html` 转换为干净的 GFM Markdown（供 GitLab / Confluence Markdown 评论框与 MR 描述粘贴使用）。
 * 若输入是纯代码复制（无富文本结构）或不含任何富文本格式，返回 `null` 以便回退到原生 `text/plain` 粘贴。
 */
export function htmlClipboardToMarkdown(html: string): string | null {
  const fragment = DOMPurify.sanitize(html, {
    RETURN_DOM_FRAGMENT: true,
    ALLOWED_TAGS: SANITIZE_TAGS,
    ALLOWED_ATTR: ["href", "style", "color", "class", "type", "checked"],
  });
  // 纯代码复制（如 VS Code 直接复制多行代码）回退为纯文本，避免破坏缩进或误包格式
  if (isPureMonospaceCodeFragment(fragment)) return null;

  const cleanHtml = normalizeHtmlRoot(fragment, document, "tiptap");
  const container = document.createElement("div");
  container.innerHTML = cleanHtml;
  if (!hasSemanticFormatting(container)) return null;

  const service = new TurndownService({ headingStyle: "atx", codeBlockStyle: "fenced", bulletListMarker: "-", emDelimiter: "*" });
  service.use(gfm);
  service.addRule("codeBlockWithLang", {
    filter: (node) => node.nodeName === "PRE",
    replacement: (_content, node) => {
      const el = node as HTMLElement;
      const code = el.querySelector("code");
      const lang = extractLanguage(code ?? el) ?? "";
      const body = extractPreformattedText(code ?? el);
      return `\n\n\`\`\`${lang}\n${body}\n\`\`\`\n\n`;
    },
  });
  const md = service.turndown(container).trim();
  return md || null;
}

/** 在受控 `<textarea>` 光标处插入文本，并保持光标落在插入内容末尾。 */
export function insertTextareaText(
  area: HTMLTextAreaElement,
  inserted: string,
  onChange: (next: string) => void,
) {
  const start = area.selectionStart ?? area.value.length;
  const end = area.selectionEnd ?? start;
  const next = `${area.value.slice(0, start)}${inserted}${area.value.slice(end)}`;
  onChange(next);
  const caret = start + inserted.length;
  requestAnimationFrame(() => {
    area.focus();
    area.setSelectionRange(caret, caret);
  });
}

/** Markdown `<textarea>` 的通用富文本粘贴处理器：剪贴板含富文本 HTML 时转为 GFM Markdown 插入，否则回退默认纯文本粘贴。 */
export function handleMarkdownTextareaPaste(
  event: ClipboardEvent<HTMLTextAreaElement>,
  onChange: (next: string) => void,
): boolean {
  const html = event.clipboardData.getData("text/html");
  if (!html) return false;
  const markdown = htmlClipboardToMarkdown(html);
  if (!markdown) return false;
  event.preventDefault();
  insertTextareaText(event.currentTarget, markdown, onChange);
  return true;
}
