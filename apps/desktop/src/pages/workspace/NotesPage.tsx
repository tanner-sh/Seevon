import { Time } from "../../components/Time";
import { useCallback, useEffect, useMemo, useState } from "react";
import { NotepadText, Pin, Plus, RotateCcw, Search, Trash2 } from "lucide-react";
import { api, errorMessage, type DocSummary } from "../../api";
import { ErrorBox, Skeleton } from "../../components/common";
import { useContextMenu } from "../../components/ContextMenu";
import { ResizableSplit } from "../../components/ResizableSplit";
import { createSummaryRefresh } from "../../lib/summaryRefresh";
import { compareSummaries, replaceSummary, useWorkspaceRefresh, workspaceChanged } from "../../lib/workspace";
import { useNav } from "../../state/nav";
import { DocPane } from "./DocPane";
import { copyTitleItem, deleteItem, pinItem } from "./docMenu";

/** 笔记页，支持恢复最近 30 天内删除的笔记。 */
export function NotesPage() {
  const { current } = useNav();
  const [notes, setNotes] = useState<DocSummary[] | null>(null);
  const [deletedNotes, setDeletedNotes] = useState<DocSummary[]>([]);
  const [showTrash, setShowTrash] = useState(false);
  const [filter, setFilter] = useState("");
  const [selected, setSelected] = useState<string | null>(current.docId ?? null);
  const [error, setError] = useState<string | null>(null);
  const contextMenu = useContextMenu();

  const [refresh] = useState(() => createSummaryRefresh<DocSummary>());
  const load = useCallback(async () => {
    const request = refresh.begin();
    try {
      const [rows, trash] = await Promise.all([api.wsDocs("note"), api.wsDeletedDocs("note", 30)]);
      const list = request.finish(rows, compareSummaries);
      if (!list) return;
      setNotes(list);
      setDeletedNotes(trash);
      setSelected((prev) => (prev && list.some((n) => n.id === prev) ? prev : list[0]?.id ?? null));
      setError(null);
    } catch (e) {
      if (request.fail()) setError(errorMessage(e));
    }
  }, [refresh]);

  useEffect(() => {
    void load();
  }, [load]);
  useWorkspaceRefresh(load, (summary) => {
    if (summary.kind !== "note") return;
    refresh.remember(summary);
    setNotes((list) => replaceSummary(list, summary));
  });

  useEffect(() => {
    if (current.page === "notes" && current.docId) {
      setShowTrash(false);
      setSelected(current.docId);
    }
  }, [current]);

  const createNote = async () => {
    try {
      const doc = await api.wsSaveDoc({ kind: "note", title: "", content: "" });
      workspaceChanged();
      setFilter("");
      setShowTrash(false);
      setSelected(doc.id);
      await load();
    } catch (e) {
      setError(errorMessage(e));
    }
  };

  const restore = async (id: string) => {
    try {
      await api.wsRestoreDoc(id);
      workspaceChanged();
      setSelected(id);
      setShowTrash(false);
      await load();
    } catch (e) {
      setError(errorMessage(e));
    }
  };

  const visibleNotes = useMemo(() => {
    const q = filter.trim().toLowerCase();
    return (notes ?? []).filter((n) => !q || `${n.title} ${n.excerpt} ${n.tags.join(" ")}`.toLowerCase().includes(q));
  }, [notes, filter]);

  return (
    <ResizableSplit paneKey="notes" label="笔记列表" list={<>
        <div className="list-toolbar">
          <div className="list-meta">
            <div className="input-icon">
              <Search size={14} />
              <input
                value={filter}
                placeholder="筛选笔记或 #标签"
                disabled={showTrash}
                aria-label="筛选笔记或标签"
                onChange={(e) => setFilter(e.target.value)}
              />
            </div>
            <button type="button" className="btn primary icon" title="新建笔记" aria-label="新建笔记" onClick={() => void createNote()}>
              <Plus size={16} />
            </button>
          </div>
          <div className="list-meta">
            {showTrash ? (
              <div className="list-meta todo-trash-bar grow">
                <span className="todo-trash-title">
                  <Trash2 size={14} />
                  <span>最近删除</span>
                  <span className="muted small">保留 30 天{deletedNotes.length > 0 ? ` · ${deletedNotes.length} 篇` : ""}</span>
                </span>
                <button type="button" className="btn small-btn" onClick={() => setShowTrash(false)}>
                  返回笔记
                </button>
              </div>
            ) : (
              <>
                <span className="muted small">{notes ? `共 ${notes.length} 篇笔记` : "加载笔记…"}</span>
                <span className="spacer" />
                {deletedNotes.length > 0 && (
                  <button
                    type="button"
                    className="btn subtle small-btn"
                    onClick={() => setShowTrash(true)}
                    title="最近 30 天删除的笔记"
                    aria-label={`查看最近删除的 ${deletedNotes.length} 篇笔记`}
                  >
                    <Trash2 size={13} /> 最近删除 ({deletedNotes.length})
                  </button>
                )}
              </>
            )}
          </div>
        </div>

        {error && <ErrorBox message={error} onRetry={load} />}
        {!notes && !error && (
          <div className="list-skeleton">
            <Skeleton lines={6} height={18} />
          </div>
        )}

        {showTrash ? (
          <ul className="doc-list">
            {deletedNotes.map((n) => (
              <li key={n.id} className="trash-item">
                <div className="trash-item-main">
                  <div className="trash-item-title">{n.title || "无标题"}</div>
                  <div className="muted small">删除于 <Time value={n.updatedAt} /></div>
                </div>
                <button type="button" className="btn small-btn" onClick={() => void restore(n.id)}>
                  <RotateCcw size={12} /> 恢复
                </button>
              </li>
            ))}
            {deletedNotes.length === 0 && <li className="muted list-empty">最近 30 天内没有已删除的笔记</li>}
          </ul>
        ) : (
          <ul className="doc-list">
            {visibleNotes.map((n) => (
              <li key={n.id}>
                <button
                  type="button"
                  className={`doc-item${selected === n.id ? " selected" : ""}${contextMenu.target === n.id ? " menu-target" : ""}`}
                  onClick={() => setSelected(n.id)}
                  onContextMenu={(e) =>
                    contextMenu.open(
                      e,
                      [
                        { label: "打开", onSelect: () => setSelected(n.id) },
                        { label: "新建笔记", icon: <Plus size={14} />, onSelect: createNote },
                        "separator",
                        pinItem(n),
                        copyTitleItem(n.title),
                        "separator",
                        deleteItem(n.id, "删除", () => setSelected((id) => (id === n.id ? null : id))),
                      ],
                      n.id,
                    )
                  }
                >
                  <span className="doc-item-title">
                    {n.pinned && <Pin size={12} className="muted" />}
                    {n.title || "无标题"}
                  </span>
                  {n.excerpt && <span className="doc-item-excerpt muted small">{n.excerpt}</span>}
                  <span className="muted small">
                    <Time value={n.updatedAt} />
                    {n.tags.length > 0 && ` · ${n.tags.map((t) => `#${t}`).join(" ")}`}
                  </span>
                </button>
              </li>
            ))}
            {notes && visibleNotes.length === 0 && (
              <li className="muted list-empty">{filter ? "没有匹配的笔记" : "还没有笔记，点击右上角 + 新建"}</li>
            )}
          </ul>
        )}
      </>}>

      <section className="detail-pane">
        {!showTrash && selected ? (
          <DocPane
            key={selected}
            docId={selected}
            onDeleted={() => {
              setSelected(null);
              void load();
            }}
          />
        ) : (
          <div className="empty-center">
            <NotepadText size={28} className="muted" />
            <div className="muted">{showTrash ? "可从左侧列表一键恢复最近 30 天删除的笔记" : "选择一篇笔记开始阅读，或新建一篇笔记"}</div>
            {!showTrash && (
              <button type="button" className="btn" onClick={() => void createNote()}>
                <Plus size={15} /> 新建笔记
              </button>
            )}
          </div>
        )}
      </section>
      {contextMenu.menu}
    </ResizableSplit>
  );
}
