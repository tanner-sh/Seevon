// 工作空间文档协议常量与辅助 HTML → Markdown 文本提取。
import TurndownService from "turndown";
import { gfm } from "turndown-plugin-gfm";
import DOMPurify from "dompurify";

/** 正文中引用的本地图片：`ws://asset/<id>` */
export const ASSET_PREFIX = "ws://asset/";
/** 正文中链接到其他文档：`ws://doc/<id>` */
export const DOC_PREFIX = "ws://doc/";

/**
 * HTML → Markdown。相对地址补全为 `baseUrl` 下的完整地址，图片在编辑器中经代理显示。
 * Jira 缩略图换成外层链接指向的原图。
 */
export function htmlToMarkdown(html: string, baseUrl: string): string {
  const fragment = DOMPurify.sanitize(html, { RETURN_DOM_FRAGMENT: true, ADD_ATTR: ["file-preview-title"] });
  const absolute = (url: string) => (url.startsWith("/") && !url.startsWith("//") ? `${baseUrl}${url}` : url);
  fragment.querySelectorAll("img").forEach((img) => {
    const anchor = img.closest("a");
    const href = anchor?.getAttribute("href") ?? "";
    const original = img.getAttribute("data-image-src") ?? (/\.(png|jpe?g|gif|bmp|webp)(\?|$)/i.test(href) ? href : null);
    img.setAttribute("src", absolute(original ?? img.getAttribute("src") ?? ""));
    // 去掉外层的预览链接，避免生成“图片套链接”
    if (anchor && anchor.childElementCount === 1) anchor.replaceWith(img);
  });
  fragment.querySelectorAll("a[href]").forEach((a) => a.setAttribute("href", absolute(a.getAttribute("href")!)));
  // 标题锚点、表情图标等无意义的内容
  fragment.querySelectorAll("a[name]:not([href]), .aui-icon, script, style").forEach((el) => el.remove());

  const service = new TurndownService({ headingStyle: "atx", codeBlockStyle: "fenced", bulletListMarker: "-", emDelimiter: "*" });
  service.use(gfm);
  // Jira 的代码块：<div class="code panel"><pre class="code-java">
  service.addRule("jiraCode", {
    filter: (node) => node.nodeName === "PRE",
    replacement: (_content, node) => {
      const el = node as HTMLElement;
      const lang = [...el.classList].find((c) => c.startsWith("code-"))?.slice(5) ?? el.querySelector("code")?.className.replace("language-", "") ?? "";
      return `\n\n\`\`\`${lang}\n${(el.textContent ?? "").replace(/\n$/, "")}\n\`\`\`\n\n`;
    },
  });
  const container = document.createElement("div");
  container.appendChild(fragment);
  return service.turndown(container).trim();
}
