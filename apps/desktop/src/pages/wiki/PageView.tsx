import { enqueueUploads, useUploaded } from "../../lib/transfers";
import { Time } from "../../components/Time";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { ChevronDown, ChevronRight, CircleDot, FilePlus2, FileText, History, ListTree, MoreHorizontal, Paperclip, Pencil, RefreshCw, Star, Upload, WifiOff } from "lucide-react";
import { api, errorMessage, WIKI_PAGE_CHANGED_EVENT, type Attachment, type IssueSummary, type WikiNode, type WikiPageDetail } from "../../api";
import { useDetailRowOpen, useDetailWindowTitle, useOwnDetailWindow } from "../../components/DetailWindowActions";
import { FILE_DROP_EVENT } from "../../components/FileDropLayer";
import type { MenuInput } from "../../components/ContextMenu";
import { DownloadButton, attachmentMenu, openAttachmentPreview } from "../../components/AttachmentViewer";
import { contributeMenu, useMenus } from "../../components/MenuHost";
import { ErrorBox, Skeleton, StatusPill, useNetworkRetry, WebLoginHint } from "../../components/common";
import { RichHtml } from "../../components/RichHtml";
import { toast } from "../../components/Toast";
import { formatSize } from "../../lib/format";
import { fetchIssues, fillJiraMacros, headingsOf, issueKeysIn, refreshFavorite, toggleFavorite, useFavorites, type TocItem } from "../../lib/wiki";
import { useNav } from "../../state/nav";
import { useSettings } from "../../state/settings";
import { Backlinks } from "../workspace/Backlinks";
import { HistoryDialog } from "./HistoryDialog";
import { WikiComments } from "./WikiComments";
import { pickWikiFiles } from "./attachments";

/** 目录至少有这么多标题时才显示。 */
const TOC_MIN = 3;

export function PageView(props: {
  pageId: string;
  anchor?: string;
  onOpen: (id: string) => void;
  onLoaded: (page: WikiPageDetail) => void;
  onEdit: () => void;
  onNewChild: () => void;
}) {
  const { pageId, onLoaded } = props;
  const { baseUrl } = useSettings();
  const favorites = useFavorites();
  const [page, setPage] = useState<WikiPageDetail | null>(null);
  const windowTarget = { kind: "wiki", id: pageId, anchor: props.anchor } as const;
  const standalone = useOwnDetailWindow(windowTarget);
  useDetailWindowTitle(windowTarget, page ? `${page.title} · Wiki` : undefined);
  const [error, setError] = useState<string | null>(null);
  const [toc, setToc] = useState<TocItem[]>([]);
  const [tocOpen, setTocOpen] = useState(false);
  const [issues, setIssues] = useState<{ keys: string[]; map: Map<string, IssueSummary> } | null>(null);
  const [history, setHistory] = useState(false);
  const menus = useMenus();

  // 只采用最近一次请求的结果：快速切换页面时，已离开的页面晚到的结果不能再把选中项改回去
  const requestId = useRef(0);
  // 重试时保留当前的错误提示或离线内容，结果回来再替换，避免每次自动重试都闪一下骨架屏
  const load = useCallback(async () => {
    const current = ++requestId.current;
    try {
      const detail = await api.wikiPage(pageId);
      if (current !== requestId.current) return;
      setError(null);
      setPage(detail);
      onLoaded(detail);
      refreshFavorite({ id: detail.id, title: detail.title, space: detail.spaceName });
    } catch (e) {
      if (current === requestId.current) setError(errorMessage(e));
    }
  }, [pageId, onLoaded]);

  useEffect(() => {
    setError(null);
    void load();
    return () => {
      requestId.current++;
    };
  }, [load]);

  // 显示的是离线缓存时，网络恢复后自动换成最新内容
  useNetworkRetry(Boolean(page?.offline) && !error, () => void load());

  useEffect(() => api.subscribe<string>(WIKI_PAGE_CHANGED_EVENT, (id) => {
    if (id === pageId) void load();
  }), [pageId, load]);

  const jiraBase = baseUrl("jira");
  const jiraReady = Boolean(jiraBase);

  // 页面内容插入后：目录、Jira 宏的状态、任务勾选、跳到锚点
  const enhance = useCallback(
    (root: HTMLDivElement) => {
      if (!page) return;
      const headings = headingsOf(root);
      setToc(headings);
      // Confluence 的目录宏在网页端由脚本生成，这里直接填上
      root.querySelectorAll(".toc-macro").forEach((el) => {
        const list = document.createElement("ul");
        list.className = "wiki-inline-toc";
        headings.forEach((h) => {
          const li = document.createElement("li");
          li.style.paddingLeft = `${(h.level - 1) * 14}px`;
          const a = document.createElement("a");
          a.href = `#${h.id}`;
          a.textContent = h.text;
          li.appendChild(a);
          list.appendChild(li);
        });
        el.replaceChildren(list);
      });
      // 页面中的任务：可以直接勾选
      root.querySelectorAll<HTMLLIElement>("ul.inline-task-list > li[data-inline-task-id]").forEach((li) => {
        li.classList.add("wiki-task");
        li.title = "点击勾选或取消";
      });
      const keys = issueKeysIn(root, jiraBase);
      let alive = true;
      if (keys.length > 0 && jiraReady) {
        void fetchIssues(keys).then((map) => {
          if (!alive) return;
          fillJiraMacros(root, map);
          setIssues({ keys, map });
        });
      } else {
        setIssues({ keys, map: new Map() });
      }
      if (props.anchor) {
        const target = document.getElementById(props.anchor) ?? root.querySelector(`[name="${CSS.escape(props.anchor)}"]`);
        target?.scrollIntoView({ block: "start" });
      }
      return () => {
        alive = false;
      };
    },
    [page, jiraBase, jiraReady, props.anchor],
  );

  /** 点击任务的勾选框位置：勾选或取消（写入 Wiki）。 */
  const onClickCapture = (event: React.MouseEvent<HTMLDivElement>): boolean => {
    const li = (event.target as HTMLElement).closest<HTMLLIElement>("li.wiki-task");
    if (!li || !page || (event.target as HTMLElement).closest("a")) return false;
    // 只响应左侧勾选框区域，避免选中文字时误触
    const rect = li.getBoundingClientRect();
    if (event.clientX - rect.left > 24) return false;
    const taskId = li.dataset.inlineTaskId!;
    const done = !li.classList.contains("checked");
    li.classList.toggle("checked", done);
    api.wikiSetTask(page.id, taskId, done).then(
      () => toast(done ? "已完成任务" : "已取消完成"),
      (e) => {
        li.classList.toggle("checked", !done);
        toast(`修改任务失败：${errorMessage(e)}`, true);
      },
    );
    return true;
  };

  if (error) {
    return (
      <div className="detail-body">
        <ErrorBox message={error} onRetry={load} />
      </div>
    );
  }
  if (!page) {
    return (
      <div className="detail-body">
        <Skeleton lines={2} height={22} />
        <Skeleton lines={10} />
      </div>
    );
  }

  const favorite = favorites.some((f) => f.id === page.id);
  const canCreateChild = Boolean(page.canEdit) && !page.offline;
  // 更多按钮、页面空白处右键共用
  const pageActions: MenuInput[] = [
    page.canEdit && !page.offline && { label: "编辑", icon: <Pencil size={14} />, onSelect: props.onEdit },
    { label: "历史版本", icon: <History size={14} />, onSelect: () => setHistory(true) },
    { label: "刷新", icon: <RefreshCw size={14} />, onSelect: () => void load() },
    "separator",
    ...menus.wikiPage({ id: page.id, title: page.title, space: page.spaceName }, { current: true, standalone, onNewChild: canCreateChild ? props.onNewChild : undefined }),
  ];

  return (
    <div className={`wiki-layout${toc.length >= TOC_MIN ? " with-toc" : ""}`} onContextMenu={(e) => contributeMenu(e, { label: "当前页面", items: pageActions })}>
      <div className="detail-body wiki-body">
        {page.offline && (
          <div className="offline-banner" role="status">
            <WifiOff size={14} />
            <span className="grow">暂时无法连接 Confluence，显示的是上次打开时的内容（只读）。网络恢复后会自动刷新。</span>
          </div>
        )}
        <header className="wiki-header">
          <div className="breadcrumbs muted small">
            <span>{page.spaceName}</span>
            {page.ancestors.map((a) => (
              <span key={a.id}>
                <ChevronRight size={12} />
                <button type="button" className="link" onClick={() => props.onOpen(a.id)} onContextMenu={(e) => menus.open(e, menus.wikiPage({ id: a.id, title: a.title }))}>
                  {a.title}
                </button>
              </span>
            ))}
          </div>
          <div className="wiki-title-row">
            <h1 className="wiki-title">
              {page.title}
              <button type="button" className={`star${favorite ? " on" : ""}`} title={favorite ? "取消收藏" : "收藏"} aria-label={favorite ? "取消收藏此页面" : "收藏此页面"} onClick={() => toggleFavorite({ id: page.id, title: page.title, space: page.spaceName })}>
                <Star size={16} fill={favorite ? "currentColor" : "none"} />
              </button>
            </h1>
            {page.canEdit && (
              <button type="button" className="btn" disabled={Boolean(page.offline)} title={page.offline ? "离线只读状态不可编辑" : "编辑页面"} onClick={props.onEdit}>
                <Pencil size={14} />
                编辑
              </button>
            )}
            <button
              type="button"
              className="btn subtle icon"
              disabled={!canCreateChild}
              title={canCreateChild ? "新建子页面" : page.offline ? "离线只读状态不可新建子页面" : "当前账号无编辑权限"}
              aria-label="新建子页面"
              onClick={props.onNewChild}
            >
              <FilePlus2 size={15} />
            </button>
            <button type="button" className="btn subtle icon" title="历史版本" aria-label="查看历史版本" onClick={() => setHistory(true)}>
              <History size={15} />
            </button>
            <button type="button" className={`btn subtle icon${menus.target === "page-more" ? " active" : ""}`} title="更多操作" aria-label="更多操作" onClick={(e) => menus.open(e, pageActions, "page-more")}>
              <MoreHorizontal size={15} />
            </button>
          </div>
          <div className="muted small wiki-meta">
            <span>
              {page.modifiedBy} 修改于 <Time value={page.modified} /> · 第 {page.version} 版
            </span>
            {page.createdBy && (
              <span>
                · {page.createdBy} 创建于 <Time value={page.created} />
              </span>
            )}
            {page.labels.map((l) => (
              <span key={l} className="tag-chip">
                {l}
              </span>
            ))}
          </div>
        </header>

        <WebLoginHint service="confluence" label="Wiki" />

        {toc.length >= TOC_MIN && (
          <nav className="wiki-toc-compact" aria-label="页面目录">
            <button type="button" className="wiki-toc-compact-trigger" aria-expanded={tocOpen} onClick={() => setTocOpen((v) => !v)}>
              {tocOpen ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
              <ListTree size={14} />
              目录（{toc.length}）
            </button>
            {tocOpen && (
              <ul>
                {toc.map((item) => {
                  const minLevel = Math.min(...toc.map((i) => i.level));
                  return (
                    <li key={item.id} style={{ paddingLeft: (item.level - minLevel) * 12 }}>
                      <a
                        href={`#${item.id}`}
                        onClick={(e) => {
                          e.preventDefault();
                          document.getElementById(item.id)?.scrollIntoView({ behavior: "smooth", block: "start" });
                        }}
                        title={item.text}
                      >
                        {item.text}
                      </a>
                    </li>
                  );
                })}
              </ul>
            )}
          </nav>
        )}

        <RichHtml service="confluence" className="wiki-content" html={page.html} enhance={enhance} onClickCapture={onClickCapture} />

        {issues && issues.keys.length > 0 && <ReferencedIssues keys={issues.keys} map={issues.map} jiraReady={jiraReady} />}

        <ChildPages pageId={page.id} onOpen={props.onOpen} />

        <WikiAttachments key={page.id} pageId={page.id} canUpload={page.canEdit} />

        <Backlinks system="wiki" itemKey={page.id} title="工作空间" hideEmpty />

        <WikiComments pageId={page.id} />
      </div>
      {toc.length >= TOC_MIN && <TableOfContents items={toc} />}
      {history && <HistoryDialog page={page} onClose={() => setHistory(false)} />}
    </div>
  );
}

function TableOfContents({ items }: { items: TocItem[] }) {
  const minLevel = Math.min(...items.map((i) => i.level));
  return (
    <nav className="wiki-toc">
      <div className="muted small wiki-toc-title">目录</div>
      <ul>
        {items.map((item) => (
          <li key={item.id} style={{ paddingLeft: (item.level - minLevel) * 12 }}>
            <a
              href={`#${item.id}`}
              onClick={(e) => {
                e.preventDefault();
                document.getElementById(item.id)?.scrollIntoView({ behavior: "smooth", block: "start" });
              }}
              title={item.text}
            >
              {item.text}
            </a>
          </li>
        ))}
      </ul>
    </nav>
  );
}

function ReferencedIssues({ keys, map, jiraReady }: { keys: string[]; map: Map<string, IssueSummary>; jiraReady: boolean }) {
  const { navigate } = useNav();
  const menus = useMenus();
  return (
    <section className="block">
      <h2>
        <CircleDot size={16} className="muted" />
        引用的问题 <span className="count">{keys.length}</span>
      </h2>
      <ul className="links">
        {keys.map((key) => {
          const issue = map.get(key);
          return (
            <li
              key={key}
              className={`${jiraReady ? "backlink-row" : ""}${menus.target === key ? " menu-target" : ""}`}
              onContextMenu={(e) => jiraReady && menus.open(e, menus.issue(issue ?? key), key)}
            >
              {jiraReady ? (
                <button type="button" className="link-plain" onClick={() => navigate({ page: "jira", issueKey: key })}>
                  <span className="issue-key">{key}</span>
                  <span className="ellipsis grow">{issue?.summary ?? "无法获取（可能没有权限）"}</span>
                  {issue && <StatusPill status={issue.status} />}
                </button>
              ) : (
                <>
                  <span className="issue-key">{key}</span>
                  <span className="ellipsis grow">{issue?.summary ?? ""}</span>
                  {issue && <StatusPill status={issue.status} />}
                </>
              )}
            </li>
          );
        })}
      </ul>
    </section>
  );
}

function ChildPages({ pageId, onOpen }: { pageId: string; onOpen: (id: string) => void }) {
  const menus = useMenus();
  const bindOpen = useDetailRowOpen();
  const [children, setChildren] = useState<WikiNode[] | null>(null);
  useEffect(() => {
    api.wikiChildren(pageId).then(setChildren, () => setChildren([]));
  }, [pageId]);
  if (!children || children.length === 0) return null;
  return (
    <section className="block">
      <h2>
        <FileText size={16} className="muted" />
        子页面 <span className="count">{children.length}</span>
      </h2>
      <div className="child-pages">
        {children.map((c) => (
          <button key={c.id} className={`child-page${menus.target === c.id ? " menu-target" : ""}`} {...bindOpen({ kind: "wiki", id: c.id }, () => onOpen(c.id))} onContextMenu={(e) => menus.open(e, menus.wikiPage({ id: c.id, title: c.title }), c.id)}>
            <FileText size={13} />
            {c.title}
          </button>
        ))}
      </div>
    </section>
  );
}

function WikiAttachments({ pageId, canUpload }: { pageId: string; canUpload: boolean }) {
  const menus = useMenus();
  const [list, setList] = useState<Attachment[] | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [uploadError, setUploadError] = useState<string | null>(null);
  const [uploading, setUploading] = useState(false);
  const section = useRef<HTMLElement>(null);
  const busy = useRef(false);
  const request = useRef(0);
  const load = useCallback(async () => {
    const id = ++request.current;
    setLoadError(null);
    try {
      const next = await api.wikiAttachments(pageId);
      if (id === request.current) setList(next);
    } catch (e) {
      if (id === request.current) setLoadError(errorMessage(e));
    }
  }, [pageId]);
  useEffect(() => {
    void load();
    return () => { request.current++; };
  }, [load]);

  useUploaded("confluence", pageId, load);
  const upload = useCallback(async (paths: string[]) => {
    if (!canUpload || busy.current || paths.length === 0 || !section.current) return;
    busy.current = true;
    setUploading(true);
    setUploadError(null);
    try {
      await enqueueUploads("confluence", pageId, paths);
    } catch (e) {
      if (section.current) setUploadError(errorMessage(e));
    } finally {
      busy.current = false;
      if (section.current) setUploading(false);
    }
  }, [canUpload, pageId]);

  useEffect(() => {
    const target = section.current;
    if (!target || !canUpload) return;
    const onDrop = (event: Event) => void upload((event as CustomEvent<string[]>).detail);
    target.addEventListener(FILE_DROP_EVENT, onDrop);
    return () => target.removeEventListener(FILE_DROP_EVENT, onDrop);
  }, [canUpload, upload]);

  const chooseFiles = async () => {
    try {
      await upload(await pickWikiFiles());
    } catch (e) {
      setUploadError(errorMessage(e));
    }
  };
  const sorted = useMemo(() => [...(list ?? [])].sort((a, b) => b.created.localeCompare(a.created)), [list]);
  const openExternal = (a: Attachment) => api.jiraOpenAttachment(a.contentUrl, a.filename, "confluence").catch((e) => toast(errorMessage(e), true));
  if (!canUpload && !uploading && !loadError && sorted.length === 0) return null;
  return (
    <section ref={section} className="block wiki-attachments" data-file-drop={canUpload && !uploading ? "上传到 Wiki 附件" : undefined}>
      <h2>
        <Paperclip size={16} className="muted" />
        附件 {list && <span className="count">{list.length}</span>}
        <span className="spacer" />
        {canUpload && (
          <button type="button" className="btn subtle" disabled={uploading} onClick={() => void chooseFiles()}>
            <Upload size={14} />
            {uploading ? "上传中…" : "上传附件"}
          </button>
        )}
      </h2>
      {loadError && <ErrorBox message={loadError} onRetry={() => void load()} />}
      {uploadError && <ErrorBox message={uploadError} />}
      {!list && !loadError && <Skeleton lines={1} />}
      {list?.length === 0 && <p className="muted small">暂无附件。</p>}
      <ul className="links">
        {sorted.map((a, i) => (
          <li key={a.id} className={`wiki-att-row${menus.target === a.id ? " menu-target" : ""}`} onContextMenu={(e) => menus.open(e, attachmentMenu(a, () => openAttachmentPreview("confluence", sorted, i, pageId), openExternal, { service: "confluence", source: pageId }), a.id)}>
            <button type="button" className="wiki-att-main" onClick={() => openAttachmentPreview("confluence", sorted, i, pageId)} title="在独立窗口预览">
              <Paperclip size={13} className="muted" />
              <span className="ellipsis grow">{a.filename}</span>
            </button>
            <span className="wiki-att-end">
              <DownloadButton file={a} service="confluence" source={pageId} />
              <span className="muted small nowrap">
                {formatSize(a.size)} · {a.author} · <Time value={a.created} />
              </span>
            </span>
          </li>
        ))}
      </ul>
    </section>
  );
}
