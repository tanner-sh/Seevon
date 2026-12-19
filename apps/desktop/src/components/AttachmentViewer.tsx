import { showTransfers, useDownloadLabel } from "../lib/transfers";
import { useEffect, useMemo, useState } from "react";
import { Copy, Download, ExternalLink, Eye, Files, Trash2 } from "lucide-react";
import { api, errorMessage, type Attachment, type AttachmentPreview, type Service } from "../api";
import { assetUrl } from "../lib/asset";
import { formatSize, formatTime } from "../lib/format";
import { runWithTransferProgress } from "../lib/transfer";
import { useSettings } from "../state/settings";
import { copyText } from "../lib/clipboard";
import { FilenameText, Spinner } from "./common";
import type { MenuInput } from "./ContextMenu";
import { guarded, toast } from "./Toast";
import { ImageViewport, ViewerNavigation, useViewerKeys } from "./ImageViewer";

const MAX_COPY_BYTES = 200 * 1024 * 1024;
const PROGRESS_THRESHOLD_BYTES = 1024 * 1024;

export function openAttachmentPreview(service: Service, attachments: Attachment[], index: number, source = "") {
  void guarded(() => api.openViewerWindow({ kind: "attachments", service, attachments, index, source }))();
}

export async function downloadAttachment(a: Pick<Attachment, "contentUrl" | "filename"> & { id?: string }, service: Service, source = "") {
  const [id, duplicate] = await api.transport.request<[string, boolean]>("transfer_download", {
    service, source, url: a.contentUrl, name: a.filename, attachmentId: a.id,
  });
  if (duplicate) return showTransfers(id);
  toast("已开始下载", false, { label: "查看传输", run: guarded(() => showTransfers(id)) });
}

export function DownloadButton({ file, service, source, className = "btn subtle" }: {
  file: Attachment; service: Service; source: string; className?: string;
}) {
  const status = useDownloadLabel(service, source, file.id, file.filename);
  const label = status || "下载附件";
  return <button type="button" className={className} title={label} aria-label={label}
    onClick={(e) => { e.stopPropagation(); void guarded(() => downloadAttachment(file, service, source))(); }}>
    {status ? <small className="tabular-nums">{label}</small> : <Download size={14} />}
  </button>;
}

/** 下载附件并写入系统剪贴板（图片同时写入文件 URL 与图片表示）。 */
export async function copyAttachmentFile(a: Attachment, service: Service = "jira") {
  if (a.size > MAX_COPY_BYTES) {
    toast(`文件过大（${formatSize(a.size)}），超过 200 MB 暂不支持直接复制到剪贴板`, true);
    return;
  }
  const showToast = a.size === 0 || a.size > PROGRESS_THRESHOLD_BYTES;
  await runWithTransferProgress(
    { prefix: "copy-att", label: `正在复制 ${a.filename}`, showToast },
    (transferId) => api.jiraCopyAttachment(a.contentUrl, a.filename, service, transferId),
  );
  toast(`已复制 ${a.filename}`);
}

/** 附件的右键菜单（Jira 问题、Wiki 页面共用）。 */
export function attachmentMenu(
  a: Attachment,
  preview: () => void,
  openExternal: (a: Attachment) => unknown,
  options?: { source?: string; service?: Service; onDelete?: (a: Attachment) => unknown; busy?: boolean },
): MenuInput[] {
  const service = options?.service ?? "jira";
  const serviceName = service === "confluence" ? "Confluence" : service === "gitlab" ? "GitLab" : "Jira";
  return [
    { label: "下载附件", icon: <Download size={14} />, onSelect: guarded(() => downloadAttachment(a, service, options?.source)) },
    { label: "预览", icon: <Eye size={14} />, onSelect: preview },
    {
      label: "复制文件",
      icon: <Files size={14} />,
      onSelect: guarded(() => copyAttachmentFile(a, service)),
    },
    { label: "用系统应用打开", icon: <ExternalLink size={14} />, onSelect: () => openExternal(a) },
    "separator",
    {
      label: "复制文件名",
      icon: <Copy size={14} />,
      onSelect: guarded(async () => {
        await copyText(a.filename);
        toast("已复制");
      }),
    },
    options?.onDelete && "separator",
    options?.onDelete && {
      label: "删除",
      icon: <Trash2 size={14} />,
      danger: true,
      disabled: options.busy,
      confirm: `确认从 ${serviceName} 删除附件“${a.filename}”？删除后无法恢复。`,
      onSelect: () => options.onDelete?.(a),
    },
  ];
}

type Kind = "image" | "pdf" | "media" | "html" | "converted" | "none";

/** 由后端转换后预览的文件类型（与 crates/preview 一致）。 */
const CONVERTED = new Set(
  "xlsx xlsm xlsb xls ods csv tsv docx zip jar war txt log out err trace md json xml yaml yml sql ini conf cfg properties java js ts tsx jsx py rs go c h cpp cs kt sh bat cmd ps1 css vue toml gradle jsp".split(" "),
);

/** 超过这个大小的文件不在应用内预览（需要先整个下载）。 */
const MAX_PREVIEW_BYTES = 30 * 1024 * 1024;

function kindOf(a: Attachment): Kind {
  const ext = a.filename.includes(".") ? a.filename.split(".").pop()!.toLowerCase() : "";
  if (a.mimeType.startsWith("image/") && ext !== "psd") return "image";
  if (a.mimeType === "application/pdf" || ext === "pdf") return "pdf";
  if (a.mimeType.startsWith("video/") || a.mimeType.startsWith("audio/")) return "media";
  if (a.size > MAX_PREVIEW_BYTES) return "none";
  if (ext === "html" || ext === "htm" || a.mimeType === "text/html") return "html";
  if (CONVERTED.has(ext) || a.mimeType.startsWith("text/")) return "converted";
  return "none";
}

/**
 * 附件预览：图片、PDF、音视频直接显示；表格、Word、文本由后端转换后显示。
 * ← → 切换附件，Esc 关闭。
 */
export function AttachmentViewer({
  attachments,
  index: initial,
  onClose,
  onOpenExternal,
  service = "jira",
  source = "",
  onIndexChange,
}: {
  attachments: Attachment[];
  index: number;
  onClose: () => void;
  onOpenExternal: (a: Attachment) => void;
  service?: Service;
  source?: string;
  onIndexChange?: (index: number) => void;
}) {
  const [index, setIndex] = useState(initial);
  const { sessionVersion } = useSettings();
  const a = attachments[index];
  const count = attachments.length;
  const go = (step: number) => setIndex((i) => (i + step + count) % count);
  const dialog = useViewerKeys(onClose, count > 1 ? go : undefined);
  useEffect(() => {
    onIndexChange?.(index);
  }, [index, onIndexChange]);
  if (!a) return null;

  const isImage = kindOf(a) === "image";
  const src = assetUrl(service, a.contentUrl, sessionVersion);
  const navigation = count > 1 && <ViewerNavigation index={index} count={count} onMove={go} />;

  return (
    <main ref={dialog} tabIndex={-1} className={`image-viewer dark-surface attachment-viewer${isImage ? " photo-viewer" : ""}`} aria-label="附件查看器">
      <header className="image-viewer-bar">
        {!isImage && navigation}
        <FilenameText name={a.filename} className="attachment-viewer-name" />
        {(a.size > 0 || a.author || a.created) && (
          <span className="small nowrap viewer-meta">
            {[a.size > 0 ? formatSize(a.size) : null, a.author || null, a.created ? formatTime(a.created) : null].filter(Boolean).join(" · ")}
          </span>
        )}
        <span className="spacer" />
        <button type="button" className="btn subtle" title="复制文件到剪贴板" onClick={guarded(() => copyAttachmentFile(a, service))}>
          <Files size={15} />
          复制
        </button>
        <DownloadButton file={a} service={service} source={source} />
        <button type="button" className="btn subtle" onClick={guarded(() => showTransfers())}>查看传输</button>
        <button type="button" className="btn subtle" title="下载到“下载”文件夹并用系统应用打开" onClick={() => onOpenExternal(a)}>
          <ExternalLink size={15} />
          用系统应用打开
        </button>
      </header>
      {isImage ? (
        <ImageViewport key={src} src={src} alt={a.filename}>{navigation}</ImageViewport>
      ) : (
        <AttachmentBody key={a.id} attachment={a} service={service} src={src} onOpenExternal={() => onOpenExternal(a)} />
      )}
    </main>
  );
}

function AttachmentBody({ attachment: a, service, src, onOpenExternal }: { attachment: Attachment; service: Service; src: string; onOpenExternal: () => void }) {
  const kind = kindOf(a);
  // WKWebView 在 iframe 中不显示 PDF，embed 可以（自带缩放工具条）
  if (kind === "pdf") return <embed className="viewer-frame" type="application/pdf" src={src} title={a.filename} />;
  if (kind === "none") {
    return (
      <div className="image-viewer-stage">
        <div className="viewer-unsupported">
          <p>{a.size > MAX_PREVIEW_BYTES ? `文件较大（${formatSize(a.size)}），不在应用内预览` : "这种文件暂不支持在应用内预览"}</p>
          <button type="button" className="btn primary" onClick={onOpenExternal}>
            <ExternalLink size={14} />
            用系统应用打开
          </button>
        </div>
      </div>
    );
  }
  if (kind === "media") {
    return (
      <div className="image-viewer-stage">
        {a.mimeType.startsWith("audio/") ? <audio src={src} controls /> : <video src={src} controls className="viewer-video" />}
      </div>
    );
  }
  return <ConvertedPreview attachment={a} service={service} html={kind === "html"} onOpenExternal={onOpenExternal} />;
}

function ConvertedPreview({ attachment: a, service, html, onOpenExternal }: { attachment: Attachment; service: Service; html: boolean; onOpenExternal: () => void }) {
  const [preview, setPreview] = useState<AttachmentPreview | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [fraction, setFraction] = useState<number | null>(null);
  useEffect(() => {
    let alive = true;
    setFraction(null);
    runWithTransferProgress(
      {
        prefix: "preview-att",
        label: `正在加载 ${a.filename}`,
        showToast: false,
        onProgress: (p) => alive && setFraction(p.total > 0 ? p.fraction : null),
      },
      (transferId) => api.jiraPreviewAttachment(a.contentUrl, a.filename, a.mimeType, service, transferId),
    ).then(
      (p) => alive && setPreview(p),
      (e) => alive && setError(errorMessage(e)),
    );
    return () => {
      alive = false;
    };
  }, [a.contentUrl, a.filename, a.mimeType, service]);

  if (error || preview?.kind === "unsupported") {
    return (
      <div className="image-viewer-stage">
        <div className="viewer-unsupported">
          <p>{error ?? (preview as { reason: string }).reason}</p>
          <button type="button" className="btn primary" onClick={onOpenExternal}>
            <ExternalLink size={14} />
            用系统应用打开
          </button>
        </div>
      </div>
    );
  }
  if (!preview)
    return (
      <div className="image-viewer-stage">
        <div className="viewer-paper viewer-loading">
          <Spinner label={fraction !== null ? `正在加载预览… ${Math.round(fraction * 100)}%` : "正在加载预览…"} />
          {fraction !== null && (
            <div className="inline-progress">
              <div className="inline-progress-fill" style={{ width: `${Math.round(fraction * 100)}%` }} />
            </div>
          )}
        </div>
      </div>
    );
  return <AttachmentPreviewView preview={preview} html={html} onOpenExternal={onOpenExternal} />;
}

/** 渲染已解析的 `AttachmentPreview`（供远端附件预览与本地工作空间附件预览复用）。 */
export function AttachmentPreviewView({
  preview,
  html = false,
  onOpenExternal,
}: {
  preview: AttachmentPreview;
  html?: boolean;
  onOpenExternal?: () => void;
}) {
  if (preview.kind === "unsupported") {
    return (
      <div className="image-viewer-stage">
        <div className="viewer-unsupported">
          <p>{preview.reason}</p>
          {onOpenExternal && (
            <button type="button" className="btn primary" onClick={onOpenExternal}>
              <ExternalLink size={14} />
              用系统应用打开
            </button>
          )}
        </div>
      </div>
    );
  }
  if (preview.kind === "text" && html) return <HtmlPreview html={preview.text} />;
  if (preview.kind === "text") return <TextPreview text={preview.text} truncated={preview.truncated} encoding={preview.encoding} />;
  if (preview.kind === "archive") return <ArchivePreview entries={preview.entries} truncated={preview.truncated} />;
  if (preview.kind === "sheet") return <SheetPreview sheets={preview.sheets} />;
  return (
    <div className="viewer-scroll">
      <div className="viewer-paper document-preview">
        {preview.paragraphs.map((p, i) => (p.trim() ? <p key={i}>{p}</p> : <br key={i} />))}
        {preview.truncated && <p className="muted small">文档较长，只显示了前面一部分。</p>}
      </div>
    </div>
  );
}

/** 网页报告：在禁止脚本的沙箱中显示，可切换查看源码。 */
function HtmlPreview({ html }: { html: string }) {
  const [source, setSource] = useState(false);
  if (source) {
    return (
      <div className="viewer-column">
        <button type="button" className="btn subtle viewer-toggle" onClick={() => setSource(false)}>
          显示网页
        </button>
        <TextPreview text={html} truncated={false} encoding="HTML" />
      </div>
    );
  }
  return (
    <div className="viewer-column">
      <button type="button" className="btn subtle viewer-toggle" onClick={() => setSource(true)}>
        查看源码
      </button>
      {/* sandbox 不含 allow-scripts：附件里的脚本不会运行 */}
      <iframe className="viewer-frame" sandbox="" srcDoc={html} title="网页附件" />
    </div>
  );
}

function ArchivePreview({ entries, truncated }: { entries: { name: string; size: number; dir: boolean }[]; truncated: boolean }) {
  const files = entries.filter((e) => !e.dir);
  return (
    <div className="viewer-scroll">
      <div className="viewer-paper archive-preview">
        <p className="muted small">
          共 {files.length} 个文件{truncated && "（只列出了前 5000 项）"}，合计 {formatSize(files.reduce((n, e) => n + e.size, 0))}
        </p>
        <ul className="archive-list">
          {entries.map((e) => (
            <li key={e.name} className={e.dir ? "dir" : ""}>
              <span className="ellipsis" style={{ paddingLeft: (e.name.replace(/\/$/, "").split("/").length - 1) * 16 }}>
                {e.name.replace(/\/$/, "").split("/").pop()}
                {e.dir && "/"}
              </span>
              {!e.dir && <span className="muted small nowrap">{formatSize(e.size)}</span>}
            </li>
          ))}
        </ul>
      </div>
    </div>
  );
}

/** 最多显示的行数，避免超大日志卡住界面。 */
const MAX_LINES = 20000;

function TextPreview({ text, truncated, encoding }: { text: string; truncated: boolean; encoding: string }) {
  const [filter, setFilter] = useState("");
  const [wrap, setWrap] = useState(true);
  const lines = useMemo(() => text.split(/\r?\n/), [text]);
  const q = filter.trim().toLowerCase();
  const shown = useMemo(() => {
    const all = lines.map((line, i) => ({ line, no: i + 1 }));
    return (q ? all.filter((l) => l.line.toLowerCase().includes(q)) : all).slice(0, MAX_LINES);
  }, [lines, q]);

  return (
    <div className="viewer-scroll">
      <div className="viewer-paper text-preview">
        <div className="text-preview-bar">
          <input value={filter} aria-label="筛选文本行" placeholder="只看包含这段文字的行，例如 ERROR、Exception" onChange={(e) => setFilter(e.target.value)} />
          <label className="checkbox small">
            <input type="checkbox" checked={wrap} onChange={(e) => setWrap(e.target.checked)} />
            自动换行
          </label>
          <span className="muted small nowrap tabular-nums">
            {q ? `${shown.length} / ${lines.length} 行` : `${lines.length} 行`} · {encoding}
          </span>
        </div>
        {truncated && <p className="notice warn small">文件较大，只显示了前 2 MB。</p>}
        <pre className={`text-lines${wrap ? " wrap" : ""}`}>
          {shown.map((l) => (
            <div key={l.no} className="text-line">
              <span className="line-no">{l.no}</span>
              <span>{q ? highlight(l.line, q) : l.line || " "}</span>
            </div>
          ))}
        </pre>
      </div>
    </div>
  );
}

function highlight(line: string, q: string) {
  const parts: React.ReactNode[] = [];
  const lower = line.toLowerCase();
  let from = 0;
  for (let at = lower.indexOf(q); at >= 0; at = lower.indexOf(q, from)) {
    parts.push(line.slice(from, at), <mark key={at}>{line.slice(at, at + q.length)}</mark>);
    from = at + q.length;
  }
  parts.push(line.slice(from));
  return parts;
}

/** A、B … Z、AA … */
function columnName(i: number): string {
  let name = "";
  for (let n = i + 1; n > 0; n = Math.floor((n - 1) / 26)) name = String.fromCharCode(65 + ((n - 1) % 26)) + name;
  return name;
}

function SheetPreview({ sheets }: { sheets: { name: string; rows: string[][]; totalRows: number; totalCols: number }[] }) {
  const [active, setActive] = useState(0);
  const sheet = sheets[active];
  const width = Math.max(0, ...sheet.rows.map((r) => r.length));
  return (
    <div className="viewer-scroll sheet-scroll">
      <div className="viewer-paper sheet-preview">
        {sheets.length > 1 && (
          <div className="segmented sheet-tabs">
            {sheets.map((s, i) => (
              <button type="button" key={s.name} className={i === active ? "active" : ""} onClick={() => setActive(i)}>
                {s.name}
              </button>
            ))}
          </div>
        )}
        {(sheet.totalRows > sheet.rows.length || sheet.totalCols > width) && sheet.rows.length > 0 && (
          <p className="notice warn small">
            表格较大（{sheet.totalRows} 行 × {sheet.totalCols} 列），只显示了前 {sheet.rows.length} 行。
          </p>
        )}
        {sheet.rows.length === 0 ? (
          <p className="muted">这个工作表是空的</p>
        ) : (
          <div className="sheet-table-wrap">
            <table className="sheet-table">
              <thead>
                <tr>
                  <th />
                  {Array.from({ length: width }, (_, i) => (
                    <th key={i}>{columnName(i)}</th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {sheet.rows.map((row, r) => (
                  <tr key={r}>
                    <th>{r + 1}</th>
                    {Array.from({ length: width }, (_, c) => (
                      <td key={c} title={row[c] && row[c].length > 40 ? row[c] : undefined}>
                        {row[c] ?? ""}
                      </td>
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>
    </div>
  );
}
