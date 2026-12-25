import assert from "node:assert/strict";
import test from "node:test";
import {
  extractPreformattedText,
  isMeaningfulTextColor,
  looksLikeMarkdown,
  normalizeHtmlRoot,
  parseCssColorToHex,
} from "../src/lib/richPaste.ts";
import { htmlToWiki } from "../src/pages/jira/wiki/htmlToWiki.ts";

// ---------- 轻量 DOM 模拟器（仅用于 Node 单测验证真实 DOM 树遍历与序列化） ----------

const VOID_TAGS = new Set(["BR", "HR", "IMG", "INPUT"]);

function escapeHtmlText(s) {
  return s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
}

function escapeHtmlAttr(s) {
  return escapeHtmlText(s).replace(/"/g, "&quot;");
}

function decodeHtmlEntities(s) {
  return s
    .replace(/&lt;/g, "<")
    .replace(/&gt;/g, ">")
    .replace(/&quot;/g, '"')
    .replace(/&#39;/g, "'")
    .replace(/&nbsp;/g, "\u00a0")
    .replace(/&amp;/g, "&");
}

function kebabToCamel(s) {
  return s.replace(/-([a-z])/g, (_, c) => c.toUpperCase());
}

function camelToKebab(s) {
  return s.replace(/[A-Z]/g, (c) => `-${c.toLowerCase()}`);
}

class FakeNode {
  constructor(nodeType, ownerDocument) {
    this.nodeType = nodeType;
    this.ownerDocument = ownerDocument;
    this.parentNode = null;
    this.childNodes = [];
  }
  get firstChild() {
    return this.childNodes[0] ?? null;
  }
  get nextSibling() {
    if (!this.parentNode) return null;
    const idx = this.parentNode.childNodes.indexOf(this);
    return idx >= 0 ? (this.parentNode.childNodes[idx + 1] ?? null) : null;
  }
  remove() {
    if (!this.parentNode) return;
    const idx = this.parentNode.childNodes.indexOf(this);
    if (idx >= 0) this.parentNode.childNodes.splice(idx, 1);
    this.parentNode = null;
  }
}

class FakeText extends FakeNode {
  constructor(text, doc) {
    super(3, doc);
    this.textContent = String(text);
  }
  cloneNode() {
    return new FakeText(this.textContent, this.ownerDocument);
  }
}

class FakeElement extends FakeNode {
  constructor(tagName, doc) {
    super(1, doc);
    this.tagName = tagName.toUpperCase();
    this._attrs = new Map();
    this._style = {};
    this.dataset = new Proxy(
      {},
      {
        get: (_, prop) => this._attrs.get(`data-${camelToKebab(String(prop))}`),
        set: (_, prop, val) => {
          this._attrs.set(`data-${camelToKebab(String(prop))}`, String(val));
          return true;
        },
      },
    );
    this.style = new Proxy(this._style, {
      get: (target, prop) => target[String(prop)] ?? "",
      set: (target, prop, val) => {
        target[String(prop)] = String(val);
        this._syncStyleAttr();
        return true;
      },
    });
    this.classList = {
      contains: (c) => this._classes().includes(c),
      [Symbol.iterator]: () => this._classes()[Symbol.iterator](),
    };
  }
  _classes() {
    return (this._attrs.get("class") ?? "").split(/\s+/).filter(Boolean);
  }
  _syncStyleAttr() {
    const entries = Object.entries(this._style).filter(([, v]) => v);
    if (entries.length) {
      this._attrs.set("style", entries.map(([k, v]) => `${camelToKebab(k)}: ${v}`).join("; "));
    } else {
      this._attrs.delete("style");
    }
  }
  _parseStyleAttr(raw) {
    for (const k of Object.keys(this._style)) delete this._style[k];
    for (const decl of raw.split(";")) {
      const idx = decl.indexOf(":");
      if (idx < 0) continue;
      const k = kebabToCamel(decl.slice(0, idx).trim().toLowerCase());
      const v = decl.slice(idx + 1).trim();
      if (k && v) this._style[k] = v;
    }
  }
  get className() {
    return this._attrs.get("class") ?? "";
  }
  set className(v) {
    if (v) this._attrs.set("class", String(v));
    else this._attrs.delete("class");
  }
  get children() {
    return this.childNodes.filter((n) => n.nodeType === 1);
  }
  getAttribute(name) {
    return this._attrs.has(name.toLowerCase()) ? this._attrs.get(name.toLowerCase()) : null;
  }
  setAttribute(name, val) {
    const key = name.toLowerCase();
    this._attrs.set(key, String(val));
    if (key === "style") this._parseStyleAttr(String(val));
  }
  hasAttribute(name) {
    return this._attrs.has(name.toLowerCase());
  }
  appendChild(node) {
    if (node.parentNode) node.remove();
    node.parentNode = this;
    this.childNodes.push(node);
    return node;
  }
  get textContent() {
    return this.childNodes.map((c) => c.textContent).join("");
  }
  set textContent(v) {
    this.childNodes = [];
    if (v) this.appendChild(new FakeText(v, this.ownerDocument));
  }
  get innerHTML() {
    return this.childNodes.map((n) => serializeNode(n)).join("");
  }
  matches(selector) {
    const parts = selector.split(",").map((s) => s.trim());
    return parts.some((part) => {
      if (part.startsWith(":scope > ")) return this.matches(part.slice(9));
      if (part === "*") return true;
      if (part.startsWith(".")) return this.classList.contains(part.slice(1));
      return this.tagName === part.toUpperCase();
    });
  }
  closest(selector) {
    let cur = this;
    while (cur && cur.nodeType === 1) {
      if (cur.matches(selector)) return cur;
      cur = cur.parentNode;
    }
    return null;
  }
  querySelectorAll(selector) {
    const res = [];
    const directOnly = selector.startsWith(":scope > ");
    const cleanSel = directOnly ? selector.slice(9) : selector;
    const walk = (node, depth) => {
      for (const child of node.childNodes) {
        if (child.nodeType !== 1) continue;
        if (child.matches(cleanSel)) res.push(child);
        if (!directOnly || depth === 0) walk(child, depth + 1);
      }
    };
    if (directOnly) {
      for (const child of this.children) {
        if (child.matches(cleanSel)) res.push(child);
      }
      return res;
    }
    walk(this, 0);
    return res;
  }
  querySelector(selector) {
    return this.querySelectorAll(selector)[0] ?? null;
  }
  cloneNode(deep = false) {
    const copy = new FakeElement(this.tagName, this.ownerDocument);
    for (const [k, v] of this._attrs.entries()) copy.setAttribute(k, v);
    if (deep) {
      for (const c of this.childNodes) copy.appendChild(c.cloneNode(true));
    }
    return copy;
  }
}

function serializeNode(node) {
  if (node.nodeType === 3) return escapeHtmlText(node.textContent);
  const tag = node.tagName.toLowerCase();
  const attrs = [...node._attrs.entries()]
    .map(([k, v]) => (v === "" && k === "checked" ? ` ${k}` : ` ${k}="${escapeHtmlAttr(v)}"`))
    .join("");
  if (VOID_TAGS.has(node.tagName)) return `<${tag}${attrs}>`;
  return `<${tag}${attrs}>${node.innerHTML}</${tag}>`;
}

function createFakeDoc() {
  const doc = {
    createElement(tag) {
      return new FakeElement(tag, doc);
    },
    createTextNode(text) {
      return new FakeText(text, doc);
    },
  };
  return doc;
}

function parseHtml(html) {
  const doc = createFakeDoc();
  const root = doc.createElement("div");
  const stack = [root];
  const tokenRe = /<(\/)?([a-zA-Z][a-zA-Z0-9-]*)([^>]*?)(\/)?>|([^<]+)/g;
  let m;
  while ((m = tokenRe.exec(html)) !== null) {
    const [, closing, rawTag, rawAttrs, selfClose, text] = m;
    const parent = stack[stack.length - 1];
    if (text !== undefined) {
      parent.appendChild(doc.createTextNode(decodeHtmlEntities(text)));
      continue;
    }
    const tag = rawTag.toUpperCase();
    if (closing) {
      for (let i = stack.length - 1; i > 0; i--) {
        if (stack[i].tagName === tag) {
          stack.length = i;
          break;
        }
      }
      continue;
    }
    const el = doc.createElement(tag);
    const attrRe = /([a-zA-Z0-9_-]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+)))?/g;
    let am;
    while ((am = attrRe.exec(rawAttrs)) !== null) {
      const val = am[2] ?? am[3] ?? am[4] ?? "";
      el.setAttribute(am[1], decodeHtmlEntities(val));
    }
    parent.appendChild(el);
    if (!selfClose && !VOID_TAGS.has(tag)) stack.push(el);
  }
  return { doc, root };
}

function normalizeAndConvertToJira(rawHtml) {
  const { doc, root } = parseHtml(rawHtml);
  const normalized = normalizeHtmlRoot(root, doc, "jira");
  const parsed = parseHtml(normalized);
  return { normalized, wiki: htmlToWiki(parsed.root) };
}

// ---------- 1. Jira 粘贴 + htmlToWiki 回归（精准覆盖截图同款问题） ----------

test("Jira 粘贴：white-space:pre 内嵌行内 <div>、style 加粗/等宽与非 HTTP 链接不再碎段或丢格式", () => {
  const pasted = `
    <div style="white-space: pre; color: #1f2328">
      <div style="display: inline; font-weight: 700">一、问题 1：查询报错原因</div>\n
      1. <div style="display: inline; font-weight: 600">完整报错信息</div>（文档里报错末尾被截断）：\n
      • <div style="display: inline; font-weight: 600">后端代码是旧版（标准版 </div><div style="display: inline; font-family: Menlo, monospace">origin/main</div><div style="display: inline; font-weight: 600">）</div>：\n
        • 数据提供者 <a style="font-family: Menlo; color: #0065ff; text-decoration: underline">src/provider/DataProvider.java:145-163</a> 继承基类
    </div>
  `;
  const { normalized, wiki } = normalizeAndConvertToJira(pasted);
  assert.ok(!normalized.includes("white-space"), `规范化后不应残留外部 white-space：${normalized}`);
  assert.ok(wiki.includes("*一、问题 1：查询报错原因*"), `标题粗体丢失：${wiki}`);
  assert.ok(wiki.includes("1. {*}完整报错信息{*}（文档里报错末尾被截断）："), `行内加粗或中文标点边界异常：${wiki}`);
  assert.ok(wiki.includes("{{{}" + "origin/main" + "{}}}"), `等宽行内代码丢失：${wiki}`);
  assert.ok(wiki.includes("{{src/provider/DataProvider.java:145-163}}"), `文件路径等宽样式丢失：${wiki}`);
  assert.ok(!wiki.includes("：• 数据提供者") && !wiki.includes("： • 数据提供者"), `冒号与下一行项目符号被压成同一行：${wiki}`);
  assert.ok(!wiki.includes("\n\norigin/main\n\n"), `行内代码被错误拆成独立段落：${wiki}`);
});

test("Jira 粘贴：水平 flex 行内 <div>、块级 <div style=font-weight> 与左边框引用块正确保留语义", () => {
  const pasted = `
    <div style="display: flex"><div>1. </div><div style="font-weight: 590">要点标题</div><div>（补充说明）</div></div>
    <div style="font-weight: bold">二、下一步排查</div>
    <div style="border-left: 3px solid #999; padding-left: 10px">附注：这是探测逻辑</div>
  `;
  const { wiki } = normalizeAndConvertToJira(pasted);
  assert.ok(wiki.includes("1. {*}要点标题{*}（补充说明）"), `水平 flex 行被拆段或丢字重：${wiki}`);
  assert.ok(wiki.includes("*二、下一步排查*"), `块级 div 加粗丢失：${wiki}`);
  assert.ok(wiki.includes("bq. 附注：这是探测逻辑"), `左边框引用块未转换为 bq.：${wiki}`);
});

test("htmlToWiki：中文标点边界升级花括号，ASCII 边界保持简洁，跨行加粗按行包裹", () => {
  const { root } = parseHtml(`
    <p><strong>核心原因</strong>（详见说明）：</p>
    <p>English <strong>bold</strong> and <code>ok</code>.</p>
    <p><strong>第一行<br>第二行</strong></p>
    <table><tr><th>列</th><td><code>a | {b}</code></td></tr></table>
  `);
  const wiki = htmlToWiki(root);
  assert.ok(wiki.includes("{*}核心原因{*}（详见说明）："), wiki);
  assert.ok(wiki.includes("English *bold* and {{ok}}."), wiki);
  assert.ok(wiki.includes("*第一行*\n*第二行*"), wiki);
  assert.ok(wiki.includes("|{{a \\| \\{b\\}}}|"), wiki);
});

test("htmlToWiki：<pre> 保留 <br>/<div> 换行并识别 language-*，<li> 支持嵌套块与包在 <div> 中的子列表", () => {
  const { root } = parseHtml(`
    <pre><code class="language-sql">SELECT *<br>FROM t</code></pre>
    <ol>
      <li>
        <p>步骤一</p>
        <pre><div>line 1</div><div>line 2</div></pre>
        <div><ul><li>子项 A</li></ul></div>
      </li>
    </ol>
  `);
  const wiki = htmlToWiki(root);
  assert.ok(wiki.includes("{code:sql}\nSELECT *\nFROM t\n{code}"), wiki);
  assert.ok(wiki.includes("# 步骤一\n{noformat}\nline 1\nline 2\n{noformat}\n#* 子项 A"), wiki);
});

test("Jira 粘贴：保留 Jira 自身代码块 panel 语言，忽略默认黑白主题色并保留真实强调色", () => {
  const pasted = `
    <div class="code panel"><pre class="code-java">int x = 1;</pre></div>
    <p><span style="color: rgb(31 35 40 / 1)">默认正文</span> <span style="color: rgb(222 53 11 / 1)">报错</span> <span style="color: #97a0af">灰字</span></p>
  `;
  const { wiki } = normalizeAndConvertToJira(pasted);
  assert.ok(wiki.includes("{code:java}\nint x = 1;\n{code}"), wiki);
  assert.ok(!wiki.includes("#1f2328"), `不应把默认黑字转成 color 宏：${wiki}`);
  assert.ok(wiki.includes("{color:#de350b}报错{color}"), wiki);
  assert.ok(wiki.includes("{color:#97a0af}灰字{color}"), wiki);
});

// ---------- 2. Confluence 粘贴与行内片段保护 ----------

test("Confluence 粘贴：<div> 分行不再黏连成一段，style 转为语义标签，行内粘贴不强包 <p>", () => {
  const multi = parseHtml(`
    <div style="font-weight: bold">标题行</div>
    <div>普通行含 <span style="font-family: Consolas; text-decoration: line-through">old_fn</span></div>
  `);
  const outMulti = normalizeHtmlRoot(multi.root, multi.doc, "confluence");
  assert.equal(outMulti, "<p><strong>标题行</strong></p><p>普通行含 <del><code>old_fn</code></del></p>");

  const inline = parseHtml(`<span style="font-weight: 600">行内加粗词</span>`);
  const outInline = normalizeHtmlRoot(inline.root, inline.doc, "confluence");
  assert.equal(outInline, "<strong>行内加粗词</strong>");
});

test("纯等宽预格式化多行代码（如 IDE 复制含语法高亮 span）归一为 <pre> 并保留缩进与换行", () => {
  const vscode = parseHtml(
    `<div style="font-family: Menlo, monospace; white-space: pre"><div><span style="color: #569cd6">fn</span> main() {</div><div>    println!("hi");</div><div>}</div></div>`,
  );
  const outJira = normalizeHtmlRoot(vscode.root, vscode.doc, "jira");
  assert.equal(outJira, `<pre>fn main() {\n    println!("hi");\n}</pre>`);

  const outTiptap = normalizeHtmlRoot(vscode.root, vscode.doc, "tiptap");
  assert.equal(outTiptap, `<pre><code>fn main() {\n    println!("hi");\n}</code></pre>`);

  assert.equal(extractPreformattedText(parseHtml(`<pre>a<br>b</pre>`).root.firstChild), "a\nb");
});

// ---------- 3. 颜色解析与 Markdown 识别启发式 ----------

test("parseCssColorToHex 与 isMeaningfulTextColor 覆盖现代 CSS 语法与深浅主题色过滤", () => {
  assert.equal(parseCssColorToHex("#de350b"), "#de350b");
  assert.equal(parseCssColorToHex("#f0a"), "#ff00aa");
  assert.equal(parseCssColorToHex("rgb(222, 53, 11)"), "#de350b");
  assert.equal(parseCssColorToHex("rgb(0 101 255 / 0.9)"), "#0065ff");
  assert.equal(parseCssColorToHex("rgba(0, 0, 0, 0)"), null);
  assert.equal(parseCssColorToHex("hsl(120 100% 25%)"), "#008000");

  assert.equal(isMeaningfulTextColor("#1f2328"), false);
  assert.equal(isMeaningfulTextColor("#333333"), false);
  assert.equal(isMeaningfulTextColor("#f0f0f0"), false);
  assert.equal(isMeaningfulTextColor("#97a0af"), true);
  assert.equal(isMeaningfulTextColor("#de350b"), true);
});

test("looksLikeMarkdown 准确识别常见 GFM Markdown 且不误伤普通文本或 Jira Wiki 原文", () => {
  assert.equal(looksLikeMarkdown("## 排查结论\n\n修复 **核心** 逻辑"), true);
  assert.equal(looksLikeMarkdown("```sql\nSELECT 1;\n```"), true);
  assert.equal(looksLikeMarkdown("| 字段 | 值 |\n| --- | --- |\n| a | 1 |"), true);
  assert.equal(looksLikeMarkdown("- [x] 已验证"), true);
  assert.equal(looksLikeMarkdown("- 第一项\n- 第二项\n\n详见 `config.json`"), true);

  assert.equal(looksLikeMarkdown("普通的一句回复"), false);
  assert.equal(looksLikeMarkdown("h2. 已有标题\n\n{code:java}\nint a = 1;\n{code}"), false);
  assert.equal(looksLikeMarkdown("{quote}\n引用内容\n{quote}\n[~alice] 请查看"), false);
  assert.equal(looksLikeMarkdown("||表头||值||\n|a|1|"), false);
});
