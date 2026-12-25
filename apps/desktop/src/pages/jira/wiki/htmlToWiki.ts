// 可视化编辑器的 HTML → Jira wiki 标记转换。
// 输入是 Jira 渲染出的 HTML（经编辑器修改后），也可能是从网页、Office、IDE、终端或 AI 客户端粘贴进来的 HTML。
import {
  extractPreformattedText,
  isBoldWeight,
  isHorizontalFlex,
  isInlineDisplay,
  isItalicStyle,
  isMeaningfulTextColor,
  isMonospaceFont,
  markdownToCleanHtml,
  parseCssColorToHex,
  preservesNewlines,
  styleProp,
} from "../../../lib/richPaste.ts";

const BLOCK_TAGS = new Set(["P", "DIV", "H1", "H2", "H3", "H4", "H5", "H6", "UL", "OL", "TABLE", "BLOCKQUOTE", "PRE", "HR"]);

/** Jira 表情图标 → wiki 写法 */
const EMOTICONS: Record<string, string> = {
  smile: ":)",
  sad: ":(",
  tongue: ":P",
  biggrin: ":D",
  wink: ";)",
  thumbs_up: "(y)",
  thumbs_down: "(n)",
  information: "(i)",
  check: "(/)",
  error: "(x)",
  warning: "(!)",
  add: "(+)",
  forbidden: "(-)",
  help_16: "(?)",
  lightbulb_on: "(on)",
  lightbulb: "(off)",
  star_yellow: "(*)",
  star_red: "(*r)",
  star_green: "(*g)",
  star_blue: "(*b)",
  flag: "(flag)",
  flag_grey: "(flagoff)",
};

// 行内格式标记先用占位符表示，最后根据前后字符决定写成 *x* 还是 {*}x{*}（等宽为 {{{}x{}}}）：
// Jira Server 的 PhraseRendererComponent 仅将 ASCII 空白与 ASCII 标点视为词边界；
// 两侧紧邻汉字、字母、数字、全角中文标点（如 （），：。）、NBSP 或 Emoji 时均须升级为花括号形式。
const OPEN = "\uE000";
const CLOSE = "\uE001";

interface Ctx {
  inTable: boolean;
  preserveNewlines: boolean;
  parentHorizontalFlex: boolean;
}

const DEFAULT_CTX: Ctx = { inTable: false, preserveNewlines: false, parentHorizontalFlex: false };

export function htmlToWiki(root: Node): string {
  const blocks = convertBlocks(root, DEFAULT_CTX);
  return resolveMarks(blocks.join("\n\n")).replace(/\n{3,}/g, "\n\n").trim();
}

/** 将 GFM Markdown 直接转为 Jira Server / Data Center Wiki Markup（供待办/笔记创建 Jira 问题复用）。 */
export function markdownToJiraWiki(markdown: string): string {
  if (!markdown.trim()) return "";
  const cleanHtml = markdownToCleanHtml(markdown, { target: "jira", breaks: false });
  const container = document.createElement("div");
  container.innerHTML = cleanHtml;
  return htmlToWiki(container);
}

function isElement(node: Node): node is HTMLElement {
  return node.nodeType === 1;
}

function isJiraSpecialDiv(el: HTMLElement): boolean {
  const cls = el.classList;
  if (!cls) return false;
  return (cls.contains("code") && cls.contains("panel")) || (cls.contains("preformatted") && cls.contains("panel")) || cls.contains("panel");
}

function isBlockElement(el: HTMLElement, ctx: Ctx): boolean {
  const tag = el.tagName;
  if (!BLOCK_TAGS.has(tag)) {
    const display = styleProp(el, "display", "display").toLowerCase();
    return display === "block" || display === "list-item" || display === "table";
  }
  if (tag === "DIV" || tag === "P") {
    if (isJiraSpecialDiv(el)) return true;
    const display = styleProp(el, "display", "display");
    if (isInlineDisplay(display)) return false;
    if (ctx.parentHorizontalFlex && !display) return false;
  }
  return true;
}

function convertBlocks(parent: Node, ctx: Ctx): string[] {
  const blocks: string[] = [];
  let inline = "";
  const flush = () => {
    const text = inline.replace(/^[ \t]*\n+/, "").replace(/\s+$/, "");
    if (text.trim()) blocks.push(escapeLineStarts(text.replace(/^ +/, "").replace(/ *\n */g, "\n")));
    inline = "";
  };
  parent.childNodes.forEach((child) => {
    if (isElement(child) && isBlockElement(child, ctx)) {
      flush();
      blocks.push(...blockToWiki(child, ctx));
    } else {
      inline += inlineToWiki(child, ctx);
    }
  });
  flush();
  return blocks;
}

function codeLangOf(el: Element | null): string | undefined {
  if (!el) return undefined;
  const from = (node: Element | null): string | undefined => {
    if (!node) return undefined;
    for (const cls of Array.from(node.classList ?? [])) {
      if (cls.startsWith("code-") && cls !== "code-object") return cls.slice(5) || undefined;
      if (cls.startsWith("language-")) return cls.slice(9) || undefined;
      if (cls.startsWith("lang-")) return cls.slice(5) || undefined;
    }
    return undefined;
  };
  return from(el) ?? from(el.querySelector("code"));
}

function blockToWiki(el: HTMLElement, ctx: Ctx): string[] {
  const tag = el.tagName;
  const preserve = ctx.preserveNewlines || preservesNewlines(styleProp(el, "whiteSpace", "white-space"));
  const horizontalFlex = isHorizontalFlex(styleProp(el, "display", "display"), styleProp(el, "flexDirection", "flex-direction"));
  const childCtx: Ctx = { ...ctx, preserveNewlines: preserve, parentHorizontalFlex: horizontalFlex };

  if (/^H[1-6]$/.test(tag)) {
    const text = inlineChildren(el, childCtx).trim();
    return text ? [`h${tag[1]}. ${styled(el, text, { skipBold: true })}`] : [];
  }
  switch (tag) {
    case "HR":
      return ["----"];
    case "UL":
    case "OL":
      return [listToWiki(el, "", { ...childCtx, parentHorizontalFlex: false })];
    case "TABLE":
      return [tableToWiki(el)];
    case "PRE": {
      const lang = codeLangOf(el);
      const body = extractPreformattedText(el);
      return lang ? [`{code:${lang}}\n${body}\n{code}`] : [`{noformat}\n${body}\n{noformat}`];
    }
    case "BLOCKQUOTE": {
      const inner = convertBlocks(el, { ...childCtx, parentHorizontalFlex: false }).join("\n\n");
      if (!inner.trim()) return [];
      return inner.includes("\n") ? [`{quote}\n${inner}\n{quote}`] : [`bq. ${inner}`];
    }
    case "DIV": {
      const cls = el.classList;
      if (cls?.contains("code") && cls.contains("panel")) {
        const pre = el.querySelector("pre");
        const lang = codeLangOf(pre ?? el);
        const body = pre ? extractPreformattedText(pre) : extractPreformattedText(el);
        return [`{code${lang ? `:${lang}` : ""}}\n${body}\n{code}`];
      }
      if (cls?.contains("preformatted") && cls.contains("panel")) {
        const pre = el.querySelector("pre");
        const body = pre ? extractPreformattedText(pre) : extractPreformattedText(el);
        return [`{noformat}\n${body}\n{noformat}`];
      }
      if (cls?.contains("panel")) {
        const header = el.querySelector(":scope > .panelHeader");
        const content = el.querySelector(":scope > .panelContent") ?? el;
        const title = header?.textContent?.trim();
        const inner = convertBlocks(content, { ...childCtx, parentHorizontalFlex: false }).join("\n\n");
        return [`{panel${title ? `:title=${title}` : ""}}\n${inner}\n{panel}`];
      }
      const blocks = convertBlocks(el, childCtx);
      return applyBlockStyles(el, blocks);
    }
    default: {
      const blocks = convertBlocks(el, childCtx);
      return applyBlockStyles(el, blocks);
    }
  }
}

function isBlockMacroOrStructure(block: string): boolean {
  return (
    /^\{(?:code|noformat|quote|panel)\b/.test(block) ||
    /^(?:h[1-6]\.|bq\.|\|\||\|)|^----$/.test(block) ||
    /^(?:\*+|#+|-+)\s/.test(block)
  );
}

/** 块级容器（`<div>`/`<p>`）自身携带的 `style` 同样需映射到内容行上，避免粘贴的样式段落退化成纯文本。 */
function applyBlockStyles(el: HTMLElement, blocks: string[]): string[] {
  if (blocks.length === 0) return blocks;
  return blocks.map((block) => (isBlockMacroOrStructure(block) ? block : styled(el, block)));
}

function extractNestedLists(node: Node, holder: HTMLElement, nested: HTMLElement[]) {
  node.childNodes.forEach((child) => {
    if (isElement(child) && (child.tagName === "UL" || child.tagName === "OL")) {
      nested.push(child);
      return;
    }
    if (isElement(child) && (child.tagName === "DIV" || child.tagName === "P") && !isJiraSpecialDiv(child) && child.querySelector("ul, ol")) {
      extractNestedLists(child, holder, nested);
      return;
    }
    holder.appendChild(child.cloneNode(true));
  });
}

function joinListItemBlocks(blocks: string[]): string {
  if (blocks.length === 0) return "";
  let out = "";
  for (let i = 0; i < blocks.length; i++) {
    const part = blocks[i];
    const isCodeLike = /^\{(?:code|noformat)\b/.test(part);
    const cleaned = isCodeLike ? part : part.replace(/\n\s*\n/g, "\n");
    if (i === 0) {
      out = cleaned;
    } else if (isBlockMacroOrStructure(part) || isBlockMacroOrStructure(blocks[i - 1])) {
      out += `\n${cleaned}`;
    } else {
      out += ` ${cleaned}`;
    }
  }
  return out;
}

function listToWiki(list: HTMLElement, prefix: string, ctx: Ctx): string {
  // class="alternate" 是用“-”写的列表（显示为短横线）
  const marker = prefix + (list.tagName === "OL" ? "#" : list.classList?.contains("alternate") && !prefix ? "-" : "*");
  const lines: string[] = [];
  for (const li of Array.from(list.children)) {
    if (li.tagName === "UL" || li.tagName === "OL") {
      // 不规范的嵌套：列表直接放在列表下
      lines.push(listToWiki(li as HTMLElement, marker, ctx));
      continue;
    }
    const nested: HTMLElement[] = [];
    const ownerDoc = list.ownerDocument ?? document;
    const holder = ownerDoc.createElement("div");
    extractNestedLists(li, holder, nested);
    const liEl = li as HTMLElement;
    const blocks = applyBlockStyles(liEl, convertBlocks(holder, ctx));
    const text = joinListItemBlocks(blocks);
    if (text.trim() || nested.length === 0) {
      lines.push(`${marker} ${text}`);
    }
    for (const sub of nested) lines.push(listToWiki(sub, marker, ctx));
  }
  return lines.join("\n");
}

function tableToWiki(table: HTMLElement): string {
  const rows = Array.from(table.querySelectorAll("tr")).filter((tr) => tr.closest("table") === table);
  return rows
    .map((tr) => {
      let line = "";
      let lastSep = "|";
      for (const cell of Array.from(tr.children)) {
        if (cell.tagName !== "TD" && cell.tagName !== "TH") continue;
        const sep = cell.tagName === "TH" ? "||" : "|";
        // 单元格内可以续行，但不能有空行（会结束表格）
        const cellEl = cell as HTMLElement;
        const blocks = applyBlockStyles(cellEl, convertBlocks(cellEl, { inTable: true, preserveNewlines: false, parentHorizontalFlex: false }));
        const content = blocks.join("\n").replace(/\n\s*\n/g, "\n").trim();
        line += `${sep}${content || " "}`;
        lastSep = sep;
      }
      return line ? line + lastSep : "";
    })
    .filter(Boolean)
    .join("\n");
}

function inlineChildren(el: Node, ctx: Ctx): string {
  let out = "";
  el.childNodes.forEach((child) => (out += inlineToWiki(child, ctx)));
  return out;
}

function inlineToWiki(node: Node, ctx: Ctx): string {
  if (node.nodeType === 3) {
    const raw = node.textContent ?? "";
    if (ctx.preserveNewlines) {
      const normalized = raw.replace(/\r\n?/g, "\n").replace(/[ \t\f]+/g, " ");
      return escapeText(normalized, ctx);
    }
    // 只合并普通空白；不间断空格（&nbsp;）原样保留
    return escapeText(raw.replace(/[ \t\r\n\f]+/g, " "), ctx);
  }
  if (!isElement(node)) return "";
  const el = node;
  const tag = el.tagName;
  const preserve = ctx.preserveNewlines || preservesNewlines(styleProp(el, "whiteSpace", "white-space"));
  const horizontalFlex = isHorizontalFlex(styleProp(el, "display", "display"), styleProp(el, "flexDirection", "flex-direction"));
  const childCtx: Ctx = { ...ctx, preserveNewlines: preserve, parentHorizontalFlex: horizontalFlex };

  // 块级元素出现在行内上下文时按文本处理；行内显示的 <div>/<p> 直接按行内容器处理并保留其样式
  if (BLOCK_TAGS.has(tag)) {
    if (!isBlockElement(el, ctx)) {
      return styled(el, inlineChildren(el, childCtx));
    }
    return " " + applyBlockStyles(el, convertBlocks(el, childCtx)).join(" ") + " ";
  }

  switch (tag) {
    case "BR":
      return "\n";
    case "B":
    case "STRONG":
      return styled(el, wrap("*", inlineChildren(el, childCtx)), { skipBold: true });
    case "EM":
    case "I":
      return styled(el, wrap("_", inlineChildren(el, childCtx)), { skipItalic: true });
    case "INS":
    case "U":
      return styled(el, wrap("+", inlineChildren(el, childCtx)), { skipUnderline: true });
    case "DEL":
    case "S":
    case "STRIKE":
      return styled(el, wrap("-", inlineChildren(el, childCtx)), { skipStrike: true });
    case "SUP":
      return wrap("^", inlineChildren(el, childCtx));
    case "SUB":
      return wrap("~", inlineChildren(el, childCtx));
    case "CITE":
      return wrap("??", inlineChildren(el, childCtx));
    case "TT":
    case "CODE":
    case "KBD":
    case "SAMP":
    case "VAR": {
      const rawCode = extractPreformattedText(el).replace(/[{}]/g, (c) => `\\${c}`);
      const safeCode = ctx.inTable ? rawCode.replace(/\|/g, "\\|") : rawCode;
      return styled(el, wrap("{{", safeCode), { skipCode: true, skipColor: true });
    }
    case "FONT":
      return styled(el, colored(el.getAttribute("color"), inlineChildren(el, childCtx)), { skipColor: true });
    case "IMG":
      return imageToWiki(el as HTMLImageElement);
    case "A":
      return linkToWiki(el as HTMLAnchorElement, childCtx);
    case "INPUT":
      if (el.getAttribute("type")?.toLowerCase() === "checkbox") {
        return el.hasAttribute("checked") ? "☑ " : "☐ ";
      }
      return "";
    case "SCRIPT":
    case "STYLE":
      return "";
    default:
      return styled(el, inlineChildren(el, childCtx));
  }
}

interface StyleSkip {
  skipBold?: boolean;
  skipItalic?: boolean;
  skipUnderline?: boolean;
  skipStrike?: boolean;
  skipCode?: boolean;
  skipColor?: boolean;
}

/** 粘贴进来的内容常用 style 表达格式（如 `<span style="font-weight:bold">` 或 `<div style="font-family:Menlo">`）。 */
function styled(el: HTMLElement, inner: string, skip: StyleSkip = {}): string {
  if (!inner.trim()) return inner;
  let out = inner;
  const fontFamily = styleProp(el, "fontFamily", "font-family");
  const fontWeight = styleProp(el, "fontWeight", "font-weight");
  const fontStyle = styleProp(el, "fontStyle", "font-style");
  const deco = `${styleProp(el, "textDecorationLine", "text-decoration-line")} ${styleProp(el, "textDecoration", "text-decoration")}`.toLowerCase();
  const color = styleProp(el, "color", "color");

  if (!skip.skipCode && isMonospaceFont(fontFamily)) {
    out = wrap("{{", out);
  }
  if (!skip.skipStrike && deco.includes("line-through")) out = wrap("-", out);
  if (!skip.skipUnderline && deco.includes("underline")) out = wrap("+", out);
  if (!skip.skipItalic && isItalicStyle(fontStyle)) out = wrap("_", out);
  if (!skip.skipBold && isBoldWeight(fontWeight)) out = wrap("*", out);
  if (!skip.skipColor && color) out = colored(color, out);
  return out;
}

function colored(color: string | null, inner: string): string {
  const hex = parseCssColorToHex(color);
  if (!hex || !inner.trim() || !isMeaningfulTextColor(hex)) return inner;
  return `{color:${hex}}${inner}{color}`;
}

function linkToWiki(a: HTMLAnchorElement, ctx: Ctx): string {
  // @提及
  if (a.classList?.contains("user-hover") && a.getAttribute("rel")) return `[~${a.getAttribute("rel")}]`;
  if (a.dataset?.username) return `[~${a.dataset.username}]`;
  // 拖进编辑器、待上传的附件
  if (a.dataset?.attachment) return `[^${a.dataset.attachment}]`;
  // 问题键会被 Jira 自动链接
  if (a.classList?.contains("issue-link") && a.dataset?.issueKey && (a.textContent ?? "").trim() === a.dataset.issueKey) return a.dataset.issueKey;
  // 附件图片外面包着的预览链接
  if (a.querySelector("img")) return inlineChildren(a, ctx);
  const href = a.getAttribute("href");
  const text = inlineChildren(a, ctx).trim();
  if (!href || href.startsWith("#") || href.startsWith("ws://")) {
    return styled(a, text, { skipUnderline: true, skipColor: true });
  }
  // 自动识别的网址：链接文字就是地址本身
  const raw = (a.textContent ?? "").trim();
  if (!raw || raw === href || safeDecode(raw) === safeDecode(href)) return `[${href}]`;
  return `[${text.replace(/[|\]]/g, (c) => `\\${c}`)}|${href}]`;
}

function safeDecode(url: string): string {
  try {
    return decodeURI(url);
  } catch {
    return url;
  }
}

function imageToWiki(img: HTMLImageElement): string {
  const filename = img.dataset?.filename;
  const src = img.getAttribute("src") ?? "";
  // 缩略图，或 !图片|width=…,height=…! 指定的尺寸
  const params = img.dataset?.thumb
    ? ["thumbnail"]
    : (["width", "height"] as const).flatMap((k) => (img.getAttribute(k) ? [`${k}=${img.getAttribute(k)}`] : []));
  const suffix = params.length ? `|${params.join(",")}` : "";
  if (filename) return `!${filename}${suffix}!`;
  const emoticon = src.match(/\/images\/icons\/emoticons\/([a-z_0-9]+)\.(png|gif)/);
  if (emoticon && EMOTICONS[emoticon[1]]) return EMOTICONS[emoticon[1]];
  if (/^https?:\/\//.test(src)) return `!${src}${suffix}!`;
  return "";
}

function wrapSingleLine(mark: string, text: string): string {
  if (!text.trim()) return text;
  const lead = text.match(/^\s*/)![0];
  const trail = text.match(/\s*$/)![0];
  const core = text.slice(lead.length, text.length - trail.length);
  return `${lead}${OPEN}${mark}${OPEN}${core}${CLOSE}${mark}${CLOSE}${trail}`;
}

function wrap(mark: string, inner: string): string {
  if (!inner.trim()) return inner;
  if (!inner.includes("\n")) return wrapSingleLine(mark, inner);
  // Jira 行内修饰符跨行易失效，按行分别包裹
  return inner
    .split("\n")
    .map((line) => (line.trim() ? wrapSingleLine(mark, line) : line))
    .join("\n");
}

/** Jira Server 词边界：仅 ASCII 空白与 ASCII 标点可省略花括号；汉字、全角中文标点、NBSP、Emoji 等均需升级 `{*}`。 */
const ASCII_BOUNDARY = /^[ \t\r\n\f!"#$%&'()*+,\-./:;<=>?@[\\\]^_`{|}~]$/;

function needsBracesAdjacent(ch: string): boolean {
  return ch !== "" && !ASCII_BOUNDARY.test(ch);
}

/** 起止符号不同的标记：{{等宽}} */
const CLOSING: Record<string, string> = { "{{": "}}" };

/** 把占位的格式标记落实为 *x*，或在紧挨非 ASCII 边界字符时写成 {*}x{*}。 */
function resolveMarks(text: string): string {
  const pattern = new RegExp(`${OPEN}([^${OPEN}]+?)${OPEN}`, "g");
  let out = text;
  for (;;) {
    const open = pattern.exec(out);
    if (!open) break;
    const mark = open[1];
    const closeToken = `${CLOSE}${mark}${CLOSE}`;
    const closeAt = findClose(out, open.index + open[0].length, mark);
    if (closeAt < 0) {
      out = out.slice(0, open.index) + out.slice(open.index + open[0].length);
      pattern.lastIndex = 0;
      continue;
    }
    const before = visibleBefore(out, open.index);
    const after = visibleAfter(out, closeAt + closeToken.length);
    const braces = needsBracesAdjacent(before) || needsBracesAdjacent(after);
    const closing = CLOSING[mark] ?? mark;
    const left = braces ? `{${mark}}` : mark;
    const right = braces ? `{${closing}}` : closing;
    out = out.slice(0, open.index) + left + out.slice(open.index + open[0].length, closeAt) + right + out.slice(closeAt + closeToken.length);
    pattern.lastIndex = 0;
  }
  return out.replace(new RegExp(`[${OPEN}${CLOSE}]`, "g"), "");
}

function findClose(text: string, from: number, mark: string): number {
  const openToken = `${OPEN}${mark}${OPEN}`;
  const closeToken = `${CLOSE}${mark}${CLOSE}`;
  let depth = 0;
  for (let i = from; i < text.length; i++) {
    if (text.startsWith(openToken, i)) depth++;
    else if (text.startsWith(closeToken, i)) {
      if (depth === 0) return i;
      depth--;
    }
  }
  return -1;
}

/** 前一个实际可见的字符（跳过其他占位标记）。 */
function visibleBefore(text: string, index: number): string {
  const head = text.slice(0, index).replace(new RegExp(`${OPEN}[^${OPEN}]+${OPEN}|${CLOSE}[^${CLOSE}]+${CLOSE}`, "g"), "");
  return head.slice(-1);
}

function visibleAfter(text: string, index: number): string {
  const tail = text.slice(index).replace(new RegExp(`${OPEN}[^${OPEN}]+${OPEN}|${CLOSE}[^${CLOSE}]+${CLOSE}`, "g"), "");
  return tail.slice(0, 1);
}

/**
 * 转义会被 Jira 当作标记的字符。格式符号只在可能构成格式时转义（例如日期 2026-07-17 中的“-”不转义），
 * 避免文本模式下满屏反斜杠。
 */
function escapeText(text: string, ctx: Ctx): string {
  let out = "";
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    const prevSpace = i === 0 || /\s/.test(text[i - 1]);
    const nextSpace = i === text.length - 1 || /\s/.test(text[i + 1]);
    if ("\\{}[]".includes(c) || (c === "|" && ctx.inTable) || (c === "!" && !nextSpace)) {
      out += `\\${c}`;
    } else if ("*_+-^~?".includes(c) && prevSpace !== nextSpace) {
      // 一侧是空白、另一侧是文字：可能成为格式的起止标记
      out += `\\${c}`;
    } else {
      out += c;
    }
  }
  return out;
}

/** 段落中以列表、标题、引用、分隔线写法开头的行需要转义，否则会被当作对应的块。 */
function escapeLineStarts(text: string): string {
  return text
    .split("\n")
    .map((line) => (/^(\*+|#+|-+)\s|^(h[1-6]|bq)\.\s|^-{4}/.test(line) ? `\\${line}` : line))
    .join("\n");
}
