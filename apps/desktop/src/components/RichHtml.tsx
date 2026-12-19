import { useEffect, useMemo, useRef, type KeyboardEvent, type MouseEvent, type ReactNode } from "react";
import DOMPurify from "dompurify";
import { Copy, Eye } from "lucide-react";
import { api, errorMessage, type Service } from "../api";
import { assetUrl, ATTACHMENT_PATH, systemPath } from "../lib/asset";
import { openLink } from "../lib/links";
import { useNav } from "../state/nav";
import { useSettings } from "../state/settings";
import { openAttachmentPreview } from "./AttachmentViewer";
import { useContextMenu } from "./ContextMenu";
import { guarded, toast } from "./Toast";

const IMAGE_FILE = /\.(png|jpe?g|gif|bmp|webp|svg)(\?|#|$)/i;

function attachmentName(path: string, fallback: string): string {
  const name = path.split(/[?#]/)[0].split("/").pop() || fallback;
  try {
    return decodeURIComponent(name);
  } catch {
    return name;
  }
}

/** 按扩展名推测文件类型，用于预览只有地址的附件链接。 */
function guessMime(filename: string): string {
  const ext = filename.split(".").pop()?.toLowerCase() ?? "";
  if (["png", "jpg", "jpeg", "gif", "bmp", "webp", "svg"].includes(ext)) return `image/${ext === "jpg" ? "jpeg" : ext === "svg" ? "svg+xml" : ext}`;
  if (ext === "pdf") return "application/pdf";
  if (["mp4", "mov", "webm"].includes(ext)) return `video/${ext === "mov" ? "quicktime" : ext}`;
  return "application/octet-stream";
}

/**
 * 显示系统渲染好的 HTML（Jira 描述与评论、Wiki 页面等）：
 * 先清洗掉脚本等危险内容，再把需要认证的图片改为经 Rust 代理加载。
 * 指向 Jira 问题、Wiki 页面、GitLab 项目的链接在应用内打开，附件在应用内预览，其他链接用浏览器打开。
 * `enhance` 在内容插入后调用，用于补充交互（例如 Wiki 的 Jira 宏状态、任务勾选）。
 */
export function RichHtml({ html, service, className, enhance, onClickCapture, children }: { html: string; service: Service; className?: string; enhance?: (root: HTMLDivElement) => void | (() => void); onClickCapture?: (event: MouseEvent<HTMLDivElement>) => boolean; children?: ReactNode }) {
  const { baseUrl: baseUrlOf, sessionVersion } = useSettings();
  const { navigate } = useNav();
  const baseUrl = baseUrlOf(service);

  const clean = useMemo(() => {
    const fragment = DOMPurify.sanitize(html, { RETURN_DOM_FRAGMENT: true });
    fragment.querySelectorAll("img").forEach((img) => {
      const src = img.getAttribute("src") ?? "";
      const path = systemPath(src, baseUrl);
      if (path) {
        img.dataset.rawSrc = path;
        img.setAttribute("src", assetUrl(service, path, sessionVersion));
      }
      img.setAttribute("loading", "lazy");
    });
    fragment.querySelectorAll("a[href]").forEach((a) => {
      const href = a.getAttribute("href") ?? "";
      if (href.startsWith("/") && !href.startsWith("//")) a.setAttribute("href", `${baseUrl}${href}`);
    });
    const container = document.createElement("div");
    container.appendChild(fragment);
    return container.innerHTML;
  }, [html, service, baseUrl, sessionVersion]);

  // 加载失败的图片（通常是尚未网页登录）用文字占位代替破损图标，并保留 alt 信息；同时为折叠块补齐键盘语义
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const root = ref.current;
    if (!root) return;
    const replace = (img: HTMLImageElement) => {
      const placeholder = document.createElement("span");
      placeholder.className = "img-placeholder";
      const alt = img.alt.trim();
      placeholder.textContent = alt ? `[图片：${alt}]` : "[图片]";
      img.replaceWith(placeholder);
    };
    root.querySelectorAll("img").forEach((img) => {
      if (img.complete && img.naturalWidth === 0) replace(img);
      else img.addEventListener("error", () => replace(img), { once: true });
    });
    root.querySelectorAll<HTMLElement>(".expand-control").forEach((expander) => {
      if (!expander.hasAttribute("tabindex")) expander.setAttribute("tabindex", "0");
      if (!expander.hasAttribute("role")) expander.setAttribute("role", "button");
      const content = expander.parentElement?.querySelector(":scope > .expand-content");
      expander.setAttribute("aria-expanded", String(!content?.classList.contains("expand-hidden")));
    });
  }, [clean]);

  useEffect(() => {
    if (ref.current && enhance) return enhance(ref.current) ?? undefined;
  }, [clean, enhance]);

  const imgMenu = useContextMenu();

  /** 原始系统路径（供复制图片与原图放大使用）。 */
  const originalPath = (img: HTMLImageElement): string | null => {
    const anchor = img.closest("a");
    const candidate =
      img.dataset.imageSrc ??
      (anchor?.getAttribute("href") && IMAGE_FILE.test(anchor.getAttribute("href")!) ? anchor.getAttribute("href")! : null) ??
      img.dataset.rawSrc ??
      null;
    return candidate ? systemPath(candidate, baseUrl) : null;
  };

  const copyInlineImage = async (rawPath: string) => {
    await api.copyAssetImage(service, rawPath);
    toast("已复制图片");
  };

  const openImage = (img: HTMLImageElement) => {
    const peers = Array.from(ref.current?.querySelectorAll<HTMLImageElement>("img[src]") ?? [])
      .filter((candidate) => candidate === img || candidate.getClientRects().length > 0);
    const gallery = peers.includes(img) ? peers : [img];
    void guarded(() => api.openViewerWindow({
      kind: "images",
      service,
      index: gallery.indexOf(img),
      images: gallery.map((item) => {
        const path = originalPath(item);
        const filename = path ? attachmentName(path, "图片") : "";
        return {
          source: path ?? (item.currentSrc || item.src),
          title: item.alt || item.closest("a")?.getAttribute("title") || filename,
          filename: path ? filename : undefined,
        };
      }),
    }))();
  };

  const onContextMenu = (event: MouseEvent<HTMLDivElement>) => {
    if (event.target instanceof HTMLImageElement) {
      const img = event.target;
      const raw = originalPath(img);
      imgMenu.open(event, [
        { label: "查看大图", icon: <Eye size={14} />, onSelect: () => openImage(img) },
        raw && { label: "复制图片", icon: <Copy size={14} />, onSelect: guarded(() => copyInlineImage(raw)) },
      ]);
    }
  };

  const toggleExpander = (expander: Element) => {
    const content = expander.parentElement?.querySelector(":scope > .expand-content");
    content?.classList.toggle("expand-hidden");
    expander.setAttribute("aria-expanded", String(!content?.classList.contains("expand-hidden")));
  };

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key !== "Enter" && event.key !== " ") return;
    const target = event.target as HTMLElement;
    const expander = target.closest(".expand-control");
    if (expander) {
      event.preventDefault();
      toggleExpander(expander);
    }
  };

  const onClick = (event: MouseEvent<HTMLDivElement>) => {
    if (onClickCapture?.(event)) return;
    const target = event.target as HTMLElement;
    // Wiki 的折叠块：点击标题展开或收起
    const expander = target.closest(".expand-control");
    if (expander) {
      toggleExpander(expander);
      return;
    }
    if (target instanceof HTMLImageElement) {
      event.preventDefault();
      openImage(target);
      return;
    }
    const anchor = target.closest("a");
    const href = anchor?.getAttribute("href");
    if (!href || href.startsWith("#")) return;
    event.preventDefault();
    if (/^mailto:/.test(href)) {
      void openLink(href, baseUrlOf, navigate);
      return;
    }
    if (!/^https?:/.test(href)) return;
    const path = systemPath(href, baseUrl);
    if (path && ATTACHMENT_PATH.test(path)) {
      const filename = attachmentName(path, "附件");
      openAttachmentPreview(service, [{ id: path, filename, size: 0, mimeType: guessMime(filename), contentUrl: path, thumbnailUrl: null, author: "", created: "" }], 0);
      return;
    }
    openLink(href, baseUrlOf, navigate).catch((e) => toast(errorMessage(e), true));
  };

  return (
    <>
      <div
        ref={ref}
        className={`rich ${className ?? ""}`}
        onClick={onClick}
        onKeyDown={onKeyDown}
        onContextMenu={onContextMenu}
        dangerouslySetInnerHTML={{ __html: clean }}
      />
      {children}
      {imgMenu.menu}
    </>
  );
}
