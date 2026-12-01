import { useContext, useEffect, useRef, useState, type ReactNode } from "react";
import DOMPurify from "dompurify";
import { Bold, Code, Heading1, Heading2, Heading3, Italic, Link2, List, ListOrdered, Minus, Paperclip, Pilcrow, Quote, Redo2, Save, Strikethrough, Table, Underline, Undo2, Upload, X } from "lucide-react";
import { api, errorMessage, type Attachment, type WikiDraftAttachment, type WikiEditSession, type WikiSavePreview } from "../../api";
import { ErrorBox, Modal, Skeleton } from "../../components/common";
import { DetailWindowContext } from "../../components/DetailWindowActions";
import { FILE_DROP_EVENT } from "../../components/FileDropLayer";
import { toast } from "../../components/Toast";
import { assetUrl } from "../../lib/asset";
import { formatSize } from "../../lib/format";
import { fetchIssues } from "../../lib/wiki";
import { usePageActive } from "../../state/nav";
import { useSettings } from "../../state/settings";
import { WikiDiff } from "./HistoryDialog";
import type { NewPageRequest } from "./NewPageDialog";
import { attachmentNode, fillAttachmentImage, pickWikiFiles, serializeWikiEditor, stageClipboardImage } from "./attachments";

type Target = { kind: "edit"; pageId: string } | { kind: "new"; request: NewPageRequest };
type SerializedPage = ReturnType<typeof serializeWikiEditor>;

interface Draft {
  title: string;
  html: string;
  /** 草稿基于的页面版本 */
  version: number;
  savedAt: number;
  files?: WikiDraftAttachment[];
  fragments?: string[];
  createdPage?: string | null;
}

const DRAFT_PREFIX = "seevon.wiki.draft.";
const FORMAT_KEYS: Record<string, string> = { b: "bold", i: "italic", u: "underline" };

function draftKey(target: Target, standalone: boolean): string {
  const page = target.kind === "edit" ? target.pageId : `new:${target.request.space}:${target.request.parent ?? ""}`;
  return `${DRAFT_PREFIX}${standalone ? "window:" : ""}${page}`;
}

function readDraft(key: string): Draft | null {
  try {
    const raw = localStorage.getItem(key);
    return raw ? (JSON.parse(raw) as Draft) : null;
  } catch {
    return null;
  }
}

function writeDraft(key: string, draft: Draft | null) {
  try {
    if (draft) localStorage.setItem(key, JSON.stringify(draft));
    else localStorage.removeItem(key);
  } catch {
    // 不保存草稿
  }
}

function discardFiles(files: WikiDraftAttachment[]) {
  const ids = [...new Set(files.map((file) => file.id))];
  if (ids.length) void api.wikiDiscardAttachments(ids).catch(() => {});
}

/**
 * Wiki 页面编辑器：普通内容（段落、标题、列表、表格、文字格式）可视化编辑；
 * 宏、图片、页面链接、任务列表等显示为不可编辑的块，保存时原样保留。
 * 自动保存草稿；保存前显示改动，页面在编辑期间被别人改过时不覆盖。
 */
export function PageEditor({ target, onClose, onSaved }: { target: Target; onClose: () => void; onSaved: (pageId: string) => void }) {
  const { sessionVersion } = useSettings();
  const [session, setSession] = useState<WikiEditSession | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [title, setTitle] = useState("");
  const [dirty, setDirty] = useState(false);
  const [draft, setDraft] = useState<Draft | null>(null);
  const [preview, setPreview] = useState<{ doc: SerializedPage; initial?: SerializedPage; result: WikiSavePreview } | null>(null);
  const [checking, setChecking] = useState(false);
  const [confirmClose, setConfirmClose] = useState(false);
  const [linkOpen, setLinkOpen] = useState(false);
  const [attachmentPicker, setAttachmentPicker] = useState(false);
  const [inserting, setInserting] = useState(false);
  const editorRef = useRef<HTMLDivElement>(null);
  const savedRange = useRef<Range | null>(null);
  const draftTimer = useRef<number | null>(null);
  const pendingDraft = useRef<Draft | null>(null);
  const stagedFiles = useRef<WikiDraftAttachment[]>([]);
  const fragments = useRef<string[]>([]);
  const createdPage = useRef<string | null>(null);
  const currentTitle = useRef("");
  const staging = useRef(false);
  const mounted = useRef(false);
  const key = draftKey(target, useContext(DetailWindowContext)?.kind === "wiki");
  const pageId = target.kind === "edit" ? target.pageId : null;

  useEffect(() => {
    let alive = true;
    const load = target.kind === "edit" ? api.wikiEdit(target.pageId) : api.wikiNewPage(target.request.space, target.request.template, target.request.storage);
    load.then(
      (s) => {
        if (!alive) return;
        setSession(s);
        currentTitle.current = target.kind === "new" ? target.request.title : s.title;
        setTitle(currentTitle.current);
        fragments.current = s.fragments;
        const saved = readDraft(key);
        // 草稿基于的版本与当前一致时才能恢复，否则会覆盖别人的修改
        if (saved && saved.version === s.version) setDraft(saved);
      },
      (e) => alive && setError(errorMessage(e)),
    );
    return () => {
      alive = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // 内容放进编辑器后，补上图片、用户名、问题状态等显示
  const fill = (html: string) => {
    const editor = editorRef.current;
    if (!editor || !session) return;
    editor.innerHTML = DOMPurify.sanitize(html, { ADD_ATTR: ["contenteditable", "data-sv", "data-sv-open", "data-sv-close", "data-sv-attachment", "data-sv-url", "data-sv-user", "data-jira-key", "data-wiki-file", "data-wiki-draft", "data-wiki-download"] }) || "<p><br></p>";
    savedRange.current = null;
    loadAttachmentImages(editor);
    editor.querySelectorAll<HTMLImageElement>("img[data-sv-url]").forEach((img) => {
      if (/^https?:/.test(img.dataset.svUrl ?? "")) img.src = img.dataset.svUrl!;
    });
    if (session.users.length > 0) {
      api.wikiUsers(session.users).then((names) => {
        editor.querySelectorAll<HTMLElement>("[data-sv-user]").forEach((el) => {
          const name = names[el.dataset.svUser!];
          if (name) el.textContent = `@${name}`;
        });
      }, () => {});
    }
    const keys = [...new Set(Array.from(editor.querySelectorAll<HTMLElement>(".sv-jira[data-jira-key]")).map((el) => el.dataset.jiraKey!))];
    if (keys.length > 0) {
      void fetchIssues(keys).then((map) => {
        editor.querySelectorAll<HTMLElement>(".sv-jira[data-jira-key]").forEach((el) => {
          const issue = map.get(el.dataset.jiraKey!);
          if (issue) el.textContent = `${issue.key} ${issue.summary} · ${issue.status.name}`;
        });
      });
    }
  };

  const loadAttachmentImages = (editor: HTMLElement) => {
    const id = pageId ?? createdPage.current;
    if (id) editor.querySelectorAll<HTMLImageElement>("img[data-sv-attachment]").forEach((img) => {
      img.src = assetUrl("confluence", `/download/attachments/${id}/${encodeURIComponent(img.dataset.svAttachment!)}`, sessionVersion);
    });
    editor.querySelectorAll<HTMLElement>("[data-wiki-file]").forEach((node) => {
      node.contentEditable = "false";
      fillAttachmentImage(node, sessionVersion);
    });
  };

  useEffect(() => {
    if (session) fill(session.html);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [session]);

  useEffect(() => {
    if (editorRef.current) loadAttachmentImages(editorRef.current);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sessionVersion]);

  const flushDraft = () => {
    if (draftTimer.current !== null) window.clearTimeout(draftTimer.current);
    draftTimer.current = null;
    if (pendingDraft.current) writeDraft(key, pendingDraft.current);
  };

  const changed = () => {
    const editor = editorRef.current;
    if (!editor || !session) return;
    // 直接插入 contenteditable=false 会让 WebKit 把调整格式也记录成一个撤销步骤。
    editor.querySelectorAll<HTMLElement>('[data-wiki-file]:not([contenteditable="false"])').forEach((node) => {
      node.contentEditable = "false";
    });
    setDirty(true);
    pendingDraft.current = {
      title: currentTitle.current, html: editor.innerHTML, version: session.version, savedAt: Date.now(),
      files: [...stagedFiles.current], fragments: fragments.current, createdPage: createdPage.current,
    };
    if (draftTimer.current !== null) window.clearTimeout(draftTimer.current);
    draftTimer.current = window.setTimeout(flushDraft, 800);
  };

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      flushDraft();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const clearDraft = () => {
    pendingDraft.current = null;
    flushDraft();
    writeDraft(key, null);
    discardFiles([...stagedFiles.current, ...(draft?.files ?? [])]);
    stagedFiles.current = [];
  };

  // ---------- 编辑命令 ----------

  const rememberSelection = () => {
    const sel = window.getSelection();
    if (sel && sel.rangeCount > 0 && editorRef.current?.contains(sel.anchorNode)) savedRange.current = sel.getRangeAt(0).cloneRange();
  };

  const restoreSelection = () => {
    const range = savedRange.current;
    if (!range || !editorRef.current?.contains(range.commonAncestorContainer)) return;
    const sel = window.getSelection();
    sel?.removeAllRanges();
    sel?.addRange(range);
  };

  const insertAttachments = (files: (WikiDraftAttachment | Attachment)[], position: Range | null) => {
    const editor = editorRef.current;
    if (!editor || files.length === 0) return;
    const range = position && editor.contains(position.commonAncestorContainer) ? position : document.createRange();
    if (range !== position) {
      range.selectNodeContents(editor);
      range.collapse(false);
    }
    // WebKit 需要段落里有可落光标的位置，才能用原生编辑命令记录撤销。
    if (range.collapsed && range.startContainer === editor) {
      const previous = editor.childNodes[range.startOffset - 1];
      if (previous instanceof HTMLParagraphElement && !previous.hasChildNodes()) {
        const placeholder = document.createElement("br");
        placeholder.dataset.wikiEmptyLine = "";
        previous.append(placeholder);
        range.setStart(previous, 0);
      }
    }
    const nodes = files.map((file) => attachmentNode(file, sessionVersion));
    if (editor.getClientRects().length > 0) {
      editor.focus();
      const selection = window.getSelection();
      selection?.removeAllRanges();
      selection?.addRange(range);
      if (document.execCommand("insertHTML", false, nodes.map((node) => `${node.outerHTML}&nbsp;`).join(""))) {
        rememberSelection();
        changed();
        return;
      }
    }
    range.deleteContents();
    const content = document.createDocumentFragment();
    for (const node of nodes) content.append(node, "\u00a0");
    range.insertNode(content);
    changed();
  };

  const addLocalFiles = async (read: (() => Promise<WikiDraftAttachment>)[], position: Range | null) => {
    if (!session || !mounted.current || staging.current || read.length === 0) return;
    staging.current = true;
    setInserting(true);
    const added: WikiDraftAttachment[] = [];
    try {
      for (const stage of read) {
        if (!mounted.current) break;
        try {
          added.push(await stage());
        } catch (e) {
          if (mounted.current) toast(errorMessage(e), true);
        }
      }
      if (!mounted.current) {
        discardFiles(added);
        return;
      }
      stagedFiles.current.push(...added);
      insertAttachments(added, position);
      if (added.length) flushDraft();
    } finally {
      staging.current = false;
      if (mounted.current) setInserting(false);
    }
  };

  const addPaths = (paths: string[], position = savedRange.current?.cloneRange() ?? null) =>
    addLocalFiles(paths.map((path) => () => api.wikiStageAttachment({ kind: "file", path })), position);
  const dropFiles = useRef(addPaths);
  dropFiles.current = addPaths;

  useEffect(() => {
    const editor = editorRef.current;
    if (!editor) return;
    const onDrop = (event: Event) => void dropFiles.current((event as CustomEvent<string[]>).detail);
    editor.addEventListener(FILE_DROP_EVENT, onDrop);
    return () => editor.removeEventListener(FILE_DROP_EVENT, onDrop);
  }, []);

  const chooseLocalFiles = async () => {
    rememberSelection();
    const position = savedRange.current?.cloneRange() ?? null;
    try {
      await addPaths(await pickWikiFiles(), position);
    } catch (e) {
      toast(errorMessage(e), true);
    }
  };

  const exec = (command: string, arg?: string) => {
    if (!editorRef.current?.contains(document.activeElement)) restoreSelection();
    editorRef.current?.focus();
    document.execCommand(command, false, arg);
    changed();
  };

  const wrapInline = (tag: string) => {
    if (!editorRef.current?.contains(document.activeElement)) restoreSelection();
    const sel = window.getSelection();
    if (!sel || sel.rangeCount === 0 || sel.isCollapsed) return;
    const range = sel.getRangeAt(0);
    const el = document.createElement(tag);
    el.appendChild(range.extractContents());
    range.insertNode(el);
    sel.removeAllRanges();
    changed();
  };

  const insertTable = () => {
    const cells = (tag: string) => Array.from({ length: 3 }, () => `<${tag}><p><br></p></${tag}>`).join("");
    exec("insertHTML", `<table><tbody><tr>${cells("th")}</tr><tr>${cells("td")}</tr><tr>${cells("td")}</tr></tbody></table><p><br></p>`);
  };

  const onKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (!(e.metaKey || e.ctrlKey)) return;
    const format = FORMAT_KEYS[e.key.toLowerCase()];
    if (format && !e.shiftKey && !e.altKey) {
      e.preventDefault();
      exec(format);
    }
  };

  const onPaste = (e: React.ClipboardEvent<HTMLDivElement>) => {
    const files = e.clipboardData.files.length
      ? Array.from(e.clipboardData.files)
      : Array.from(e.clipboardData.items).flatMap((item) => item.getAsFile() ?? []);
    const images = files.filter((file) => file.type.startsWith("image/"));
    if (images.length) {
      e.preventDefault();
      if (staging.current) {
        toast("正在准备前一个附件，请稍后重试");
        return;
      }
      rememberSelection();
      void addLocalFiles(images.map((file) => () => stageClipboardImage(file)), savedRange.current?.cloneRange() ?? null);
      return;
    }
    const html = e.clipboardData.getData("text/html");
    if (html) {
      e.preventDefault();
      // 只保留结构和基本格式，去掉网页、Office 带来的样式和脚本
      const clean = DOMPurify.sanitize(html, {
        ALLOWED_TAGS: ["p", "br", "b", "strong", "i", "em", "u", "s", "del", "sup", "sub", "code", "pre", "h1", "h2", "h3", "h4", "h5", "h6", "ul", "ol", "li", "table", "thead", "tbody", "tr", "th", "td", "a", "blockquote", "hr"],
        ALLOWED_ATTR: ["href", "colspan", "rowspan"],
      });
      document.execCommand("insertHTML", false, clean);
      changed();
    }
  };

  // ⌘S 保存（切到其他页面时不响应）
  const active = usePageActive();
  useEffect(() => {
    if (!active) return;
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "s") {
        e.preventDefault();
        void review();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  // ---------- 保存 ----------

  const review = async () => {
    if (!editorRef.current || !session || checking || staging.current || preview || attachmentPicker || confirmClose) return;
    setChecking(true);
    setError(null);
    try {
      const doc = serializeWikiEditor(editorRef.current, fragments.current);
      const initial = target.kind === "new" && !createdPage.current && doc.attachmentIds.length
        ? serializeWikiEditor(editorRef.current, fragments.current, true)
        : undefined;
      const result = await api.wikiPreviewSave(pageId, doc.xhtml, doc.fragments);
      setPreview({ doc, initial, result });
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setChecking(false);
    }
  };

  const close = () => {
    if (staging.current) return;
    if (dirty) setConfirmClose(true);
    else onClose();
  };

  if (error && !session) {
    return (
      <div className="detail-body">
        <ErrorBox message={error} />
        <div>
          <button className="btn" onClick={onClose}>
            返回
          </button>
        </div>
      </div>
    );
  }

  const attachmentPage = pageId ?? createdPage.current;
  const tools: { icon: ReactNode; title: string; run: () => void }[] = [
    { icon: <Undo2 size={15} />, title: "撤销（⌘Z）", run: () => exec("undo") },
    { icon: <Redo2 size={15} />, title: "重做（⇧⌘Z）", run: () => exec("redo") },
    { icon: <Pilcrow size={15} />, title: "正文", run: () => exec("formatBlock", "<p>") },
    { icon: <Heading1 size={15} />, title: "一级标题", run: () => exec("formatBlock", "<h1>") },
    { icon: <Heading2 size={15} />, title: "二级标题", run: () => exec("formatBlock", "<h2>") },
    { icon: <Heading3 size={15} />, title: "三级标题", run: () => exec("formatBlock", "<h3>") },
    { icon: <Bold size={15} />, title: "粗体（⌘B）", run: () => exec("bold") },
    { icon: <Italic size={15} />, title: "斜体（⌘I）", run: () => exec("italic") },
    { icon: <Underline size={15} />, title: "下划线（⌘U）", run: () => exec("underline") },
    { icon: <Strikethrough size={15} />, title: "删除线", run: () => exec("strikeThrough") },
    { icon: <Code size={15} />, title: "行内代码", run: () => wrapInline("code") },
    { icon: <List size={15} />, title: "无序列表", run: () => exec("insertUnorderedList") },
    { icon: <ListOrdered size={15} />, title: "有序列表", run: () => exec("insertOrderedList") },
    { icon: <Quote size={15} />, title: "引用", run: () => exec("formatBlock", "<blockquote>") },
    { icon: <Table size={15} />, title: "插入表格", run: insertTable },
    { icon: <Minus size={15} />, title: "分隔线", run: () => exec("insertHorizontalRule") },
  ];

  return (
    <div className="detail-body wiki-editor-page">
      <header className="wiki-editor-head">
        <input className="wiki-title-input" value={title} placeholder="页面标题" readOnly={!session || checking} onChange={(e) => {
          currentTitle.current = e.target.value;
          setTitle(currentTitle.current);
          changed();
        }} />
        <span className="muted small nowrap">{target.kind === "edit" ? (session ? `基于第 ${session.version} 版编辑` : "") : "新页面"}{dirty && " · 已自动保存草稿"}</span>
        <button className="btn subtle" onClick={close} disabled={inserting}>
          <X size={14} />
          取消
        </button>
        <button className="btn primary" disabled={!session || checking || inserting} onClick={() => void review()} title="⌘S">
          <Save size={14} />
          {checking ? "检查中…" : target.kind === "edit" ? "保存…" : "创建…"}
        </button>
      </header>
      {draft && (
        <div className="notice warn">
          <span className="grow">有一份 {new Date(draft.savedAt).toLocaleString()} 未保存的草稿。</span>
          <button
            className="btn"
            onClick={() => {
              stagedFiles.current = draft.files ?? [];
              fragments.current = draft.fragments ?? fragments.current;
              createdPage.current = draft.createdPage ?? null;
              fill(draft.html);
              currentTitle.current = draft.title;
              setTitle(draft.title);
              setDraft(null);
              changed();
            }}
          >
            恢复草稿
          </button>
          <button
            className="btn subtle"
            onClick={() => {
              discardFiles(draft.files ?? []);
              if (!pendingDraft.current) writeDraft(key, null);
              setDraft(null);
            }}
          >
            丢弃
          </button>
        </div>
      )}
      {error && <ErrorBox message={error} />}
      <div className="wiki-editor">
        <div className="wiki-toolbar" onMouseDown={(e) => e.preventDefault()}>
          {tools.map((t) => (
            <button key={t.title} className="btn subtle icon" title={t.title} onClick={t.run}>
              {t.icon}
            </button>
          ))}
          <span className="wiki-toolbar-link">
            <button
              className="btn subtle icon"
              title="链接"
              onClick={() => {
                rememberSelection();
                setLinkOpen((v) => !v);
              }}
            >
              <Link2 size={15} />
            </button>
            {linkOpen && (
              <LinkPopover
                onClose={() => setLinkOpen(false)}
                onInsert={(url) => {
                  setLinkOpen(false);
                  restoreSelection();
                  const sel = window.getSelection();
                  if (sel && !sel.isCollapsed) exec("createLink", url);
                  else exec("insertHTML", `<a href="${url.replace(/"/g, "&quot;")}">${url.replace(/</g, "&lt;")}</a>`);
                }}
              />
            )}
          </span>
          <button type="button" className="btn subtle icon" title="插入本机文件" aria-label="插入本机文件" disabled={!session || checking || inserting} onClick={() => void chooseLocalFiles()}>
            <Upload size={15} />
          </button>
          {attachmentPage && (
            <button type="button" className="btn subtle icon" title="插入页面已有附件" aria-label="插入页面已有附件" disabled={!session || checking || inserting} onClick={() => {
              rememberSelection();
              setAttachmentPicker(true);
            }}>
              <Paperclip size={15} />
            </button>
          )}
        </div>
        {!session && <Skeleton lines={10} />}
        <div
          ref={editorRef}
          className="rich wiki-content wiki-editable"
          contentEditable={Boolean(session) && !checking}
          suppressContentEditableWarning
          data-file-drop={session && !checking && !inserting ? "插入到 Wiki 正文" : undefined}
          onInput={() => queueMicrotask(changed)}
          onKeyDown={onKeyDown}
          onKeyUp={rememberSelection}
          onMouseUp={rememberSelection}
          onPaste={onPaste}
          style={session ? undefined : { display: "none" }}
        />
      </div>
      <p className="muted small" role="status">{inserting ? "正在准备附件…" : "可粘贴截图或拖入文件。保存时上传正文中新增的附件。"}</p>

      {attachmentPicker && attachmentPage && (
        <AttachmentPicker page={attachmentPage} onClose={() => setAttachmentPicker(false)} onPick={(file) => {
          setAttachmentPicker(false);
          insertAttachments([file], savedRange.current);
        }} />
      )}

      {preview && session && (
        <SaveDialog
          target={target}
          session={session}
          title={title}
          preview={preview}
          createdPage={createdPage.current}
          onCreated={(id) => {
            createdPage.current = id;
            changed();
            flushDraft();
          }}
          onClose={() => setPreview(null)}
          onSaved={(id) => {
            clearDraft();
            setPreview(null);
            setDirty(false);
            onSaved(id);
          }}
        />
      )}
      {confirmClose && (
        <Modal
          title="放弃编辑？"
          onClose={() => setConfirmClose(false)}
          footer={
            <>
              <button className="btn" onClick={() => setConfirmClose(false)}>
                继续编辑
              </button>
              <button className="btn" onClick={onClose}>
                保留草稿并退出
              </button>
              <button
                className="btn danger"
                onClick={() => {
                  clearDraft();
                  if (createdPage.current) onSaved(createdPage.current);
                  else onClose();
                }}
              >
                丢弃修改
              </button>
            </>
          }
        >
          <p>{createdPage.current
            ? "页面已在 Wiki 创建。保留草稿可以继续上传附件和保存正文。"
            : "修改尚未保存到 Wiki。草稿保留在本机，下次编辑同一页面时可以恢复。"}</p>
        </Modal>
      )}
    </div>
  );
}

function AttachmentPicker({ page, onClose, onPick }: { page: string; onClose: () => void; onPick: (file: Attachment) => void }) {
  const [files, setFiles] = useState<Attachment[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let active = true;
    api.wikiAttachments(page).then(
      (list) => { if (active) setFiles(list); },
      (e) => { if (active) setError(errorMessage(e)); },
    );
    return () => { active = false; };
  }, [page]);
  return (
    <Modal title="插入页面已有附件" onClose={onClose}>
      {error && <ErrorBox message={error} />}
      {!error && !files && <Skeleton lines={3} />}
      {files?.length === 0 && <p className="muted">此页面还没有附件。</p>}
      {files && files.length > 0 && (
        <ul className="wiki-attachment-picker">
          {files.map((file) => (
            <li key={file.id}>
              <button className="btn subtle" type="button" onClick={() => onPick(file)}>
                <Paperclip size={14} />
                <span className="grow ellipsis">{file.filename}</span>
                <span className="muted small">{formatSize(file.size)}</span>
              </button>
            </li>
          ))}
        </ul>
      )}
    </Modal>
  );
}

function LinkPopover({ onInsert, onClose }: { onInsert: (url: string) => void; onClose: () => void }) {
  const [url, setUrl] = useState("");
  return (
    <div className="wiki-link-popover" onMouseDown={(e) => e.stopPropagation()}>
      <input
        autoFocus
        value={url}
        placeholder="粘贴链接地址，回车插入"
        onChange={(e) => setUrl(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter" && url.trim()) {
            e.preventDefault();
            onInsert(url.trim());
          } else if (e.key === "Escape") {
            onClose();
          }
        }}
      />
    </div>
  );
}

/** 保存前确认：显示改动、填写修改说明，选择是否为小修改（不通知关注者）。 */
function SaveDialog(props: {
  target: Target;
  session: WikiEditSession;
  title: string;
  preview: { doc: SerializedPage; initial?: SerializedPage; result: WikiSavePreview };
  createdPage: string | null;
  onCreated: (id: string) => void;
  onClose: () => void;
  onSaved: (pageId: string) => void;
}) {
  const { target, session, title, preview: { doc, initial, result } } = props;
  const [message, setMessage] = useState("");
  const [minor, setMinor] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [created, setCreated] = useState(props.createdPage);
  const titleChanged = target.kind === "edit" && title.trim() !== session.title;
  const nothing = target.kind === "edit" && !result.changed && !titleChanged;

  const save = async () => {
    setSaving(true);
    setError(null);
    try {
      if (target.kind === "edit") {
        await api.wikiSave({ page: target.pageId, title, ...doc, baseVersion: session.version, minorEdit: minor, message });
        toast("已保存到 Wiki");
        props.onSaved(target.pageId);
      } else {
        const first = initial ?? doc;
        const id = created ?? await api.wikiCreate({
          space: target.request.space, parent: target.request.parent, title, xhtml: first.xhtml, fragments: first.fragments,
        });
        if (initial || created) {
          if (!created) {
            setCreated(id);
            props.onCreated(id);
          }
          await api.wikiSave({ page: id, title, ...doc, baseVersion: 1, minorEdit: true, message: "" });
        }
        toast("已创建页面");
        props.onSaved(id);
      }
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setSaving(false);
    }
  };

  return (
    <Modal
      title={target.kind === "edit" ? "保存到 Wiki" : "创建 Wiki 页面"}
      wide
      onClose={props.onClose}
      busy={saving}
      footer={
        <>
          <button className="btn" onClick={props.onClose} disabled={saving}>
            返回编辑
          </button>
          <button className="btn primary" disabled={saving || nothing || !title.trim()} onClick={save}>
            {saving ? "保存中…" : created ? "继续保存" : target.kind === "edit" ? "保存" : "创建"}
          </button>
        </>
      }
    >
      {!title.trim() && <ErrorBox message="请填写页面标题" />}
      {created && <p className="notice warn">页面已创建，再次保存会继续写入同一页面。</p>}
      {doc.attachmentIds.length > 0 && <p className="muted small">保存时上传 {doc.attachmentIds.length} 个文件。</p>}
      {nothing ? (
        <p className="muted">内容没有变化。</p>
      ) : target.kind === "edit" ? (
        <>
          {titleChanged && (
            <p>
              标题：<span className="strike muted">{session.title}</span> → {title}
            </p>
          )}
          <div className="wiki-save-diff">
            <WikiDiff diff={result.diff} />
          </div>
          <label className="form-field">
            <span>修改说明（可选）</span>
            <input value={message} onChange={(e) => setMessage(e.target.value)} placeholder="例如：补充部署步骤" />
          </label>
          <label className="checkbox">
            <input type="checkbox" checked={minor} onChange={(e) => setMinor(e.target.checked)} />
            小修改（不通知关注这个页面的人）
          </label>
          <p className="muted small">保存时会检查页面是否在你开始编辑后被别人修改过；如果是，不会覆盖，请刷新后重新编辑。</p>
        </>
      ) : (
        <p>
          将在 <strong>{target.request.space}</strong> 空间{target.request.parentTitle ? <>的「{target.request.parentTitle}」下</> : "顶层"}创建页面「{title}」。
        </p>
      )}
      {error && <ErrorBox message={error} />}
    </Modal>
  );
}
