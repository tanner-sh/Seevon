import { useEffect, useRef, useState, type ReactNode } from "react";
import { EditorContent, useEditor, type Editor } from "@tiptap/react";
import { mergeAttributes } from "@tiptap/core";
import { DOMSerializer } from "@tiptap/pm/model";
import StarterKit from "@tiptap/starter-kit";
import { Markdown } from "@tiptap/markdown";
import { TaskItem, TaskList } from "@tiptap/extension-list";
import { TableKit } from "@tiptap/extension-table";
import Image from "@tiptap/extension-image";
import { Placeholder } from "@tiptap/extensions";
import { openLink } from "../../../lib/links";
import { useNav } from "../../../state/nav";
import {
  Bold,
  CheckSquare,
  CircleDot,
  Code,
  Heading1,
  Heading2,
  Heading3,
  Italic,
  Link2,
  List,
  ListChecks,
  ListOrdered,
  Minus,
  Quote,
  Redo2,
  Sparkles,
  SquareCode,
  Strikethrough,
  Table,
  Undo2,
  X,
} from "lucide-react";
import { api, errorMessage } from "../../../api";
import { ErrorBox } from "../../../components/common";
import { FILE_DROP_EVENT } from "../../../components/FileDropLayer";
import { DELEGATE_SELECTION_EVENT } from "../../../components/menuTargets";
import { assetUrl, systemPath, wsAssetUrl } from "../../../lib/asset";
import { looksLikeMarkdown, normalizePastedHtml } from "../../../lib/richPaste";
import { useSettings } from "../../../state/settings";
import { htmlToWiki } from "../../jira/wiki/htmlToWiki";
import { ASSET_PREFIX, DOC_PREFIX } from "./convert";
import { DocLinks } from "./docLinks";
import { IssueRefs, setIssueLookupEnabled } from "./issueRefs";

const IMAGE_PATH_EXT = /\.(png|jpe?g|gif|webp|bmp)$/i;

interface Props {
  /** 当前文档 id，[[ 链接列表中排除自己 */
  docId: string | null;
  /** 初始内容（Markdown）；之后外部内容变化（例如同步）且未在编辑时也会更新 */
  value: string;
  onChange: (markdown: string) => void;
  placeholder?: string;
  /** 选中文字后“转为待办” */
  onCreateTodos?: (lines: string[]) => void;
  /** 选中文字后“创建 Jira 问题” */
  onCreateIssue?: (draft: { summary: string; description: string }, insertKey: (key: string) => void) => void;
  /** 选中文字后“交给 Seevon 执行” */
  onDelegateSelection?: (text: string) => void;
  /** 拖入非图片文件时追加到通用附件 */
  onAttachFiles?: (files: File[]) => void;
  /** ⌘+点击内部链接、问题键时打开 */
  onOpenDoc: (id: string) => void;
  onOpenIssue: (key: string) => void;
  /** 紧凑模式（用于待办备注等嵌入场景，降低默认最小高度） */
  compact?: boolean;
  footer?: ReactNode;
}

/** 工作空间文档编辑器：Markdown 存储，所见即所得编辑，支持任务列表、表格、图片、问题键识别和 [[ 文档链接。 */
export function NoteEditor(props: Props) {
  const { baseUrl, isReady, sessionVersion, intelligenceEnabled } = useSettings();
  const [error, setError] = useState<string | null>(null);
  /** 正在编辑的链接地址（工具栏中的输入框） */
  const [linkDraft, setLinkDraft] = useState<string | null>(null);
  const containerRef = useRef<HTMLDivElement>(null);
  const editorRef = useRef<Editor | null>(null);
  const emitted = useRef(props.value);
  const timer = useRef<number | null>(null);
  const propsRef = useRef(props);
  propsRef.current = props;
  setIssueLookupEnabled(isReady("jira"));

  /** 图片显示地址：本地图片和需要认证的系统图片都经由代理。 */
  const displaySrc = (src: string): string => {
    if (src.startsWith(ASSET_PREFIX)) return wsAssetUrl(src.slice(ASSET_PREFIX.length));
    for (const service of ["jira", "confluence", "gitlab"] as const) {
      const path = systemPath(src, baseUrl(service));
      if (path && baseUrl(service)) return assetUrl(service, path, sessionVersion);
    }
    return src;
  };
  const displayRef = useRef(displaySrc);
  displayRef.current = displaySrc;
  const { navigate } = useNav();
  const navigateRef = useRef(navigate);
  navigateRef.current = navigate;
  const baseUrlRef = useRef(baseUrl);
  baseUrlRef.current = baseUrl;

  const editor = useEditor({
    shouldRerenderOnTransaction: true,
    extensions: [
      StarterKit.configure({
        link: {
          openOnClick: false,
          autolink: true,
          isAllowedUri: (url, ctx) => url.startsWith("ws://") || ctx.defaultValidate(url),
        },
      }),
      Markdown,
      TaskList,
      TaskItem.configure({ nested: true }),
      TableKit.configure({ table: { resizable: false } }),
      Image.extend({
        renderHTML({ HTMLAttributes }) {
          return ["img", mergeAttributes(HTMLAttributes, { src: displayRef.current(String(HTMLAttributes.src ?? "")) })];
        },
      }),
      Placeholder.configure({ placeholder: props.placeholder ?? "开始记录…  输入 [[ 链接其他文档，粘贴截图，写问题键自动关联" }),
      IssueRefs,
      DocLinks.configure({ currentId: () => propsRef.current.docId }),
    ],
    content: props.value,
    contentType: "markdown",
    onUpdate: ({ editor }) => {
      if (timer.current) window.clearTimeout(timer.current);
      timer.current = window.setTimeout(() => flush(editor), 400);
    },
    editorProps: {
      handlePaste: (_view, event) => {
        const files = Array.from(event.clipboardData?.files ?? []);
        if (files.length > 0) {
          const images = files.filter((f) => f.type.startsWith("image/"));
          const others = files.filter((f) => !f.type.startsWith("image/"));
          if (images.length > 0 || (others.length > 0 && propsRef.current.onAttachFiles)) {
            event.preventDefault();
            if (images.length > 0) void pasteImages(images);
            if (others.length > 0) propsRef.current.onAttachFiles?.(others);
            return true;
          }
        }
        const ed = editorRef.current;
        if (!ed) return false;
        const html = event.clipboardData?.getData("text/html") ?? "";
        if (html) {
          // 编辑器内部复制粘贴直接走 ProseMirror 原生切片，保留 [[ 文档链接与本地图片
          if (html.includes("data-pm-slice")) return false;
          // 仅对包含外部样式/布局（如等宽字体、white-space: pre、display: inline/flex、border-left、块级 style）的 HTML 做语义规范化
          const needsStyleNormalize =
            /style\s*=\s*["'][^"']*(?:font-family|white-space|display\s*:\s*(?:inline|flex)|border-left|font-weight)/i.test(html);
          if (needsStyleNormalize) {
            const clean = normalizePastedHtml(html, { target: "tiptap" });
            if (clean) {
              event.preventDefault();
              ed.commands.insertContent(clean);
              return true;
            }
          }
          return false;
        }
        const plain = event.clipboardData?.getData("text/plain") ?? "";
        if (plain && looksLikeMarkdown(plain)) {
          event.preventDefault();
          ed.commands.insertContent(plain, { contentType: "markdown" });
          return true;
        }
        return false;
      },
      handleDrop: (_view, event) => {
        const files = Array.from((event as DragEvent).dataTransfer?.files ?? []);
        if (files.length === 0) return false;
        const images = files.filter((f) => f.type.startsWith("image/"));
        const others = files.filter((f) => !f.type.startsWith("image/"));
        if (images.length === 0 && (others.length === 0 || !propsRef.current.onAttachFiles)) return false;
        event.preventDefault();
        if (images.length > 0) void pasteImages(images);
        if (others.length > 0) propsRef.current.onAttachFiles?.(others);
        return true;
      },
      handleDOMEvents: {
        click: (_view, event) => {
          const target = event.target as HTMLElement;
          const issue = target.closest<HTMLElement>("[data-issue-key]");
          const anchor = target.closest("a");
          const mod = event.metaKey || event.ctrlKey;
          if (issue && mod) {
            event.preventDefault();
            propsRef.current.onOpenIssue(issue.dataset.issueKey!);
            return true;
          }
          if (anchor) {
            event.preventDefault();
            const href = anchor.getAttribute("href") ?? "";
            if (!mod) return true;
            if (href.startsWith(DOC_PREFIX)) propsRef.current.onOpenDoc(href.slice(DOC_PREFIX.length));
            // Jira、Wiki、GitLab 的地址在应用内打开
            else if (/^(https?|mailto):/.test(href)) void openLink(href, baseUrlRef.current, navigateRef.current);
            return true;
          }
          return false;
        },
      },
    },
  });

  editorRef.current = editor;

  const flush = (ed: Editor) => {
    timer.current = null;
    const markdown = ed.getMarkdown();
    if (markdown === emitted.current) return;
    emitted.current = markdown;
    propsRef.current.onChange(markdown);
  };

  // 离开前提交未保存的输入
  useEffect(
    () => () => {
      if (timer.current && editor) {
        window.clearTimeout(timer.current);
        flush(editor);
      }
    },
    [editor],
  );

  // 外部内容变化（同步、另一处修改）且当前没在编辑时更新编辑器
  useEffect(() => {
    if (!editor || props.value === emitted.current || editor.isFocused) return;
    emitted.current = props.value;
    editor.commands.setContent(props.value, { contentType: "markdown", emitUpdate: false });
  }, [editor, props.value]);

  const pasteImages = async (files: File[]) => {
    for (const file of files) {
      try {
        const data = await new Promise<string>((resolve, reject) => {
          const reader = new FileReader();
          reader.onload = () => resolve(String(reader.result).replace(/^data:[^,]*,/, ""));
          reader.onerror = () => reject(reader.error);
          reader.readAsDataURL(file);
        });
        const asset = await api.wsSaveAsset(data, file.type);
        editor?.chain().focus().setImage({ src: `${ASSET_PREFIX}${asset.id}` }).run();
      } catch (e) {
        setError(`图片保存失败：${errorMessage(e)}`);
      }
    }
  };

  const dropPaths = async (paths: string[]) => {
    let nonImageCount = 0;
    for (const path of paths) {
      if (!IMAGE_PATH_EXT.test(path)) {
        nonImageCount++;
        continue;
      }
      try {
        const dataUrl = await api.localImagePreview(path);
        const match = dataUrl?.match(/^data:([^;]+);base64,(.+)$/);
        if (!match) {
          setError(`无法读取图片（可能超过 10 MB）：${path.split(/[\\/]/).pop() ?? path}`);
          continue;
        }
        const asset = await api.wsSaveAsset(match[2], match[1]);
        editor?.chain().focus().setImage({ src: `${ASSET_PREFIX}${asset.id}` }).run();
      } catch (e) {
        setError(`图片保存失败：${errorMessage(e)}`);
      }
    }
    if (nonImageCount > 0) {
      setError("非图片文件请点击下方附件区的「添加附件」选择上传");
    }
  };
  const dropPathsRef = useRef(dropPaths);
  dropPathsRef.current = dropPaths;

  useEffect(() => {
    const el = containerRef.current;
    if (!el) return;
    const onFileDrop = (event: Event) => {
      const paths = (event as CustomEvent<string[]>).detail;
      if (Array.isArray(paths) && paths.length > 0) {
        void dropPathsRef.current(paths);
      }
    };
    const onDelegate = (event: Event) => {
      const handler = propsRef.current.onDelegateSelection;
      if (!handler) return;
      const text = (event as CustomEvent<string>).detail?.trim();
      if (text) {
        event.preventDefault();
        handler(text);
      }
    };
    el.addEventListener(FILE_DROP_EVENT, onFileDrop);
    if (intelligenceEnabled) el.addEventListener(DELEGATE_SELECTION_EVENT, onDelegate);
    return () => {
      el.removeEventListener(FILE_DROP_EVENT, onFileDrop);
      if (intelligenceEnabled) el.removeEventListener(DELEGATE_SELECTION_EVENT, onDelegate);
    };
  }, [editor, intelligenceEnabled]);

  if (!editor) return null;

  const { from, to, empty } = editor.state.selection;
  const selectedText = empty ? "" : editor.state.doc.textBetween(from, to, "\n");

  const setLink = () => setLinkDraft((editor.getAttributes("link").href as string | undefined) ?? "https://");
  const applyLink = () => {
    const url = (linkDraft ?? "").trim();
    setLinkDraft(null);
    if (!url || url === "https://") editor.chain().focus().extendMarkRange("link").unsetLink().run();
    else editor.chain().focus().extendMarkRange("link").setLink({ href: url }).run();
  };

  const tools: { icon: ReactNode; title: string; active?: boolean; run: () => void; disabled?: boolean }[][] = [
    [
      { icon: <Heading1 size={15} />, title: "标题 1", active: editor.isActive("heading", { level: 1 }), run: () => editor.chain().focus().toggleHeading({ level: 1 }).run() },
      { icon: <Heading2 size={15} />, title: "标题 2", active: editor.isActive("heading", { level: 2 }), run: () => editor.chain().focus().toggleHeading({ level: 2 }).run() },
      { icon: <Heading3 size={15} />, title: "标题 3", active: editor.isActive("heading", { level: 3 }), run: () => editor.chain().focus().toggleHeading({ level: 3 }).run() },
    ],
    [
      { icon: <Bold size={15} />, title: "粗体（⌘B）", active: editor.isActive("bold"), run: () => editor.chain().focus().toggleBold().run() },
      { icon: <Italic size={15} />, title: "斜体（⌘I）", active: editor.isActive("italic"), run: () => editor.chain().focus().toggleItalic().run() },
      { icon: <Strikethrough size={15} />, title: "删除线", active: editor.isActive("strike"), run: () => editor.chain().focus().toggleStrike().run() },
      { icon: <Code size={15} />, title: "行内代码", active: editor.isActive("code"), run: () => editor.chain().focus().toggleCode().run() },
      { icon: <Link2 size={15} />, title: "链接（输入 [[ 链接文档）", active: editor.isActive("link"), run: setLink },
    ],
    [
      { icon: <List size={15} />, title: "无序列表", active: editor.isActive("bulletList"), run: () => editor.chain().focus().toggleBulletList().run() },
      { icon: <ListOrdered size={15} />, title: "有序列表", active: editor.isActive("orderedList"), run: () => editor.chain().focus().toggleOrderedList().run() },
      { icon: <ListChecks size={15} />, title: "任务列表", active: editor.isActive("taskList"), run: () => editor.chain().focus().toggleTaskList().run() },
      { icon: <Quote size={15} />, title: "引用", active: editor.isActive("blockquote"), run: () => editor.chain().focus().toggleBlockquote().run() },
      { icon: <SquareCode size={15} />, title: "代码块", active: editor.isActive("codeBlock"), run: () => editor.chain().focus().toggleCodeBlock().run() },
      { icon: <Table size={15} />, title: "插入表格", run: () => editor.chain().focus().insertTable({ rows: 3, cols: 3, withHeaderRow: true }).run() },
      { icon: <Minus size={15} />, title: "分隔线", run: () => editor.chain().focus().setHorizontalRule().run() },
    ],
    [
      { icon: <Undo2 size={15} />, title: "撤销（⌘Z）", disabled: !editor.can().undo(), run: () => editor.chain().focus().undo().run() },
      { icon: <Redo2 size={15} />, title: "重做（⇧⌘Z）", disabled: !editor.can().redo(), run: () => editor.chain().focus().redo().run() },
    ],
  ];

  return (
    <div ref={containerRef} className={props.compact ? "note-editor compact" : "note-editor"} data-file-drop="插入图片到正文">
      <div className="note-toolbar" role="toolbar" aria-label="文档格式工具栏" onMouseDown={(e) => (e.target as HTMLElement).closest(".tool") && e.preventDefault()}>
        {tools.map((group, i) => (
          <span className="tool-group" key={i}>
            {group.map((t) => (
              <button
                key={t.title}
                type="button"
                className={`tool${t.active ? " active" : ""}`}
                title={t.title}
                aria-label={t.title}
                aria-pressed={t.active !== undefined ? t.active : undefined}
                disabled={t.disabled}
                onClick={t.run}
              >
                {t.icon}
              </button>
            ))}
          </span>
        ))}
        {editor.isActive("table") && (
          <span className="tool-group">
            <button type="button" className="tool text" aria-label="在下方插入行" onClick={() => editor.chain().focus().addRowAfter().run()}>
              +行
            </button>
            <button type="button" className="tool text" aria-label="在右侧插入列" onClick={() => editor.chain().focus().addColumnAfter().run()}>
              +列
            </button>
            <button type="button" className="tool text" aria-label="删除当前行" onClick={() => editor.chain().focus().deleteRow().run()}>
              −行
            </button>
            <button type="button" className="tool text" aria-label="删除当前列" onClick={() => editor.chain().focus().deleteColumn().run()}>
              −列
            </button>
            <button type="button" className="tool text" aria-label="删除表格" onClick={() => editor.chain().focus().deleteTable().run()}>
              删表
            </button>
          </span>
        )}
        {linkDraft !== null && (
          <span className="tool-group link-edit">
            <input
              autoFocus
              value={linkDraft}
              aria-label="链接地址"
              placeholder="链接地址，留空则移除链接"
              onChange={(e) => setLinkDraft(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  e.preventDefault();
                  applyLink();
                } else if (e.key === "Escape") {
                  e.preventDefault();
                  setLinkDraft(null);
                  editor.commands.focus();
                }
              }}
            />
            <button type="button" className="btn small-btn" onClick={applyLink}>
              确定
            </button>
          </span>
        )}
        <span className="spacer" />
        {intelligenceEnabled && selectedText.trim() && props.onDelegateSelection && (
          <button
            type="button"
            className="btn small-btn"
            title="将选中内容作为自主任务委托给 Seevon"
            onClick={() => props.onDelegateSelection!(selectedText.trim())}
          >
            <Sparkles size={13} />
            交给 Seevon 执行
          </button>
        )}
        {selectedText.trim() && props.onCreateTodos && (
          <button type="button" className="btn small-btn" title="每行一条待办" onClick={() => props.onCreateTodos!(selectedText.split("\n").map((l) => l.trim()).filter(Boolean))}>
            <CheckSquare size={13} />
            转为待办
          </button>
        )}
        {selectedText.trim() && props.onCreateIssue && isReady("jira") && (
          <button
            type="button"
            className="btn small-btn"
            onClick={() =>
              props.onCreateIssue!(selectedJiraDraft(editor, selectedText), (key) => {
                editor.chain().focus().setTextSelection(to).insertContent(` ${key}`).run();
              })
            }
          >
            <CircleDot size={13} />
            创建 Jira 问题
          </button>
        )}
      </div>
      <EditorContent editor={editor} className="note-content rich" />
      {error && (
        <div className="note-editor-error">
          <ErrorBox message={error} compact />
          <button type="button" className="btn subtle icon" onClick={() => setError(null)} aria-label="关闭错误提示" title="关闭">
            <X size={13} />
          </button>
        </div>
      )}
      <div className="note-footer muted small">
        <span className="grow">⌘+点击打开链接和问题 · 输入 [[ 链接文档 · 可粘贴或拖入截图</span>
        {props.footer}
      </div>
    </div>
  );
}

/** 从当前选区提取 Jira 概要（首行纯文本）与格式化描述（保留粗体、列表、代码块、表格与链接的 Jira Wiki 标记）。 */
function selectedJiraDraft(editor: Editor, selectedText: string): { summary: string; description: string } {
  const lines = selectedText.split("\n");
  const firstIdx = lines.findIndex((line) => line.trim().length > 0);
  const summary = (firstIdx >= 0 ? lines[firstIdx] : "").trim();
  const hasMoreLines = firstIdx >= 0 && lines.slice(firstIdx + 1).some((line) => line.trim().length > 0);
  if (!hasMoreLines) return { summary, description: "" };

  const serializer = DOMSerializer.fromSchema(editor.schema);
  const dom = serializer.serializeFragment(editor.state.selection.content().content);
  const container = document.createElement("div");
  container.appendChild(dom);
  // 去掉已用作概要的首个块元素，避免正文开头重复一行标题
  const firstEl = container.firstElementChild;
  if (firstEl && (firstEl.textContent ?? "").trim() === summary && container.childElementCount > 1) {
    firstEl.remove();
  } else if (firstEl && firstEl.querySelector("br")) {
    // 单段内以 Shift+Enter 换行的选区：移除第一个 <br> 之前的首行
    const br = firstEl.querySelector("br");
    if (br) {
      let cur: ChildNode | null = firstEl.firstChild;
      while (cur && cur !== br) {
        const next: ChildNode | null = cur.nextSibling;
        cur.remove();
        cur = next;
      }
      br.remove();
    }
  }
  const description = htmlToWiki(container);
  return { summary, description };
}
