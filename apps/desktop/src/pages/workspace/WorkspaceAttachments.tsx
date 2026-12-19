import { useCallback, useEffect, useRef, useState } from "react";
import { Download, ExternalLink, Paperclip, X } from "lucide-react";
import { api, errorMessage, type AttachmentPreview, type FileAttachment } from "../../api";
import { AttachmentPreviewView } from "../../components/AttachmentViewer";
import { ErrorBox, FilenameText, Modal, Spinner } from "../../components/common";
import { guarded, toast } from "../../components/Toast";
import { wsAssetUrl } from "../../lib/asset";
import { formatSize } from "../../lib/format";

export async function uploadWorkspaceFiles(files: File[]): Promise<FileAttachment[]> {
  const added: FileAttachment[] = [];
  for (const file of files) {
    const buf = await file.arrayBuffer();
    const bytes = new Uint8Array(buf);
    let bin = "";
    for (let i = 0; i < bytes.length; i += 0x8000) {
      bin += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
    }
    const meta = await api.wsSaveAsset(btoa(bin), file.type || "application/octet-stream");
    added.push({
      id: meta.id,
      name: file.name,
      mime: meta.mime,
      size: file.size,
      createdAt: meta.createdAt,
    });
  }
  return added;
}

function isImageAttachment(att: FileAttachment): boolean {
  const ext = att.name.includes(".") ? att.name.split(".").pop()!.toLowerCase() : "";
  if (ext === "psd") return false;
  return att.mime.startsWith("image/") || ["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg"].includes(ext);
}

function isPdfAttachment(att: FileAttachment): boolean {
  const ext = att.name.includes(".") ? att.name.split(".").pop()!.toLowerCase() : "";
  return att.mime === "application/pdf" || ext === "pdf";
}

function isHtmlAttachment(att: FileAttachment): boolean {
  const ext = att.name.includes(".") ? att.name.split(".").pop()!.toLowerCase() : "";
  return att.mime === "text/html" || ext === "html" || ext === "htm";
}

async function openWorkspaceAsset(att: FileAttachment) {
  await api.wsOpenAsset(att.id, att.name);
}

async function downloadWorkspaceAsset(att: FileAttachment) {
  const savedPath = await api.wsDownloadAsset(att.id, att.name);
  toast(`已保存到 ${savedPath}`);
}

export function WorkspaceAttachments({
  attachments,
  onAdd,
  onRemove,
  onError,
}: {
  attachments: FileAttachment[];
  onAdd: (added: FileAttachment[]) => void;
  onRemove: (id: string) => void;
  onError?: (message: string) => void;
}) {
  const fileInputRef = useRef<HTMLInputElement>(null);
  const [uploading, setUploading] = useState(false);
  const [dragging, setDragging] = useState(false);
  const [previewing, setPreviewing] = useState<FileAttachment | null>(null);

  const handleFiles = async (files: File[]) => {
    if (files.length === 0 || uploading) return;
    setUploading(true);
    try {
      const added = await uploadWorkspaceFiles(files);
      if (added.length > 0) onAdd(added);
    } catch (err) {
      const msg = errorMessage(err);
      if (onError) onError(msg);
      else toast(msg, true);
    } finally {
      setUploading(false);
    }
  };

  return (
    <div
      className={`form-field ws-attachments-drop${dragging ? " dragging" : ""}`}
      onDragOver={(e) => {
        if (e.dataTransfer?.types.includes("Files")) {
          e.preventDefault();
          if (!dragging) setDragging(true);
        }
      }}
      onDragLeave={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget as Node | null)) {
          setDragging(false);
        }
      }}
      onDrop={(e) => {
        setDragging(false);
        const files = Array.from(e.dataTransfer?.files ?? []);
        if (files.length > 0) {
          e.preventDefault();
          void handleFiles(files);
        }
      }}
    >
      <div className="form-field-head">
        <span>
          附件 {attachments.length > 0 && <span className="muted small">{attachments.length}</span>}
        </span>
        <button type="button" className="btn subtle small-btn" disabled={uploading} onClick={() => fileInputRef.current?.click()}>
          <Paperclip size={13} /> {uploading ? "上传中…" : "添加附件"}
        </button>
        <input
          ref={fileInputRef}
          type="file"
          multiple
          hidden
          onChange={(e) => {
            const files = Array.from(e.target.files ?? []);
            e.target.value = "";
            void handleFiles(files);
          }}
        />
      </div>
      {attachments.length > 0 && (
        <ul className="links">
          {attachments.map((att) => (
            <li key={att.id} className="ws-attachment-row">
              <Paperclip size={13} className="muted" />
              <button
                type="button"
                className="link-plain ws-attachment-name"
                title={`点击预览：${att.name}`}
                onClick={() => setPreviewing(att)}
              >
                <FilenameText name={att.name} />
              </button>
              <span className="muted small nowrap">{formatSize(att.size)}</span>
              <span className="ws-attachment-actions">
                <button
                  type="button"
                  className="btn subtle small-btn"
                  title="用系统应用打开"
                  onClick={guarded(() => openWorkspaceAsset(att))}
                >
                  <ExternalLink size={12} /> 打开
                </button>
                <button
                  type="button"
                  className="btn subtle small-btn"
                  title="下载到“下载”文件夹"
                  onClick={guarded(() => downloadWorkspaceAsset(att))}
                >
                  <Download size={12} /> 下载
                </button>
                <button
                  type="button"
                  className="btn subtle icon"
                  title="移除附件"
                  aria-label={`移除附件 ${att.name}`}
                  onClick={() => onRemove(att.id)}
                >
                  <X size={13} />
                </button>
              </span>
            </li>
          ))}
        </ul>
      )}
      {previewing && <WorkspaceAssetPreviewModal attachment={previewing} onClose={() => setPreviewing(null)} />}
    </div>
  );
}

function WorkspaceAssetPreviewModal({ attachment, onClose }: { attachment: FileAttachment; onClose: () => void }) {
  const isImage = isImageAttachment(attachment);
  const isPdf = isPdfAttachment(attachment);
  const isHtml = isHtmlAttachment(attachment);
  const isMedia = attachment.mime.startsWith("audio/") || attachment.mime.startsWith("video/");
  const directPreview = isImage || isPdf || isMedia;
  const src = wsAssetUrl(attachment.id);

  const [preview, setPreview] = useState<AttachmentPreview | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [retryCount, setRetryCount] = useState(0);
  const reloadPreview = useCallback(() => setRetryCount((n) => n + 1), []);

  useEffect(() => {
    if (directPreview) return;
    let active = true;
    setPreview(null);
    setError(null);
    api.wsPreviewAsset(attachment.id, attachment.name).then(
      (res) => {
        if (active) setPreview(res);
      },
      (err) => {
        if (active) setError(errorMessage(err));
      },
    );
    return () => {
      active = false;
    };
  }, [attachment.id, attachment.name, directPreview, retryCount]);

  return (
    <Modal
      title={`${attachment.name}（${formatSize(attachment.size)}）`}
      wide
      onClose={onClose}
      footer={
        <>
          <button type="button" className="btn" onClick={guarded(() => openWorkspaceAsset(attachment))}>
            <ExternalLink size={14} /> 用系统应用打开
          </button>
          <button type="button" className="btn" onClick={guarded(() => downloadWorkspaceAsset(attachment))}>
            <Download size={14} /> 下载
          </button>
          <span className="spacer" />
          <button type="button" className="btn primary" onClick={onClose}>
            关闭
          </button>
        </>
      }
    >
      <div className="ws-preview-body">
        {isImage ? (
          <div className="ws-preview-center">
            <img src={src} alt={attachment.name} className="ws-preview-img" />
          </div>
        ) : isPdf ? (
          <embed src={src} type="application/pdf" title={attachment.name} className="ws-preview-pdf" />
        ) : isMedia ? (
          <div className="ws-preview-media">
            {attachment.mime.startsWith("audio/") ? (
              <audio src={src} controls />
            ) : (
              <video src={src} controls className="ws-preview-video" />
            )}
          </div>
        ) : error ? (
          <ErrorBox message={error} onRetry={reloadPreview} />
        ) : !preview ? (
          <div className="ws-preview-loading">
            <Spinner label="正在加载预览…" />
          </div>
        ) : (
          <AttachmentPreviewView
            preview={preview}
            html={isHtml}
            onOpenExternal={guarded(() => openWorkspaceAsset(attachment))}
          />
        )}
      </div>
    </Modal>
  );
}
