import { useCallback, useEffect, useMemo, useState } from "react";
import { NotepadText, Pin, Plus, RotateCcw, Search, Trash2 } from "lucide-react";
import { api, errorMessage, type DocSummary } from "../../api";
import { ErrorBox } from "../../components/common";
import { useContextMenu } from "../../components/ContextMenu";
import { ResizableSplit } from "../../components/ResizableSplit";
import { formatTime } from "../../lib/format";
import { useWorkspaceRefresh, workspaceChanged } from "../../lib/workspace";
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
  const [selected, setSelected] = useState<string | null>(
    current.docId && !current.docId.startsWith("daily-") ? current.docId : null,
  );
  const [error, setError] = useState<string | null>(null);
  const contextMenu = useContextMenu();

  const load = useCallback(async () => {
    try {
      const [list, trash] = await Promise.all([api.wsDocs("note"), api.wsDeletedDocs("note", 30)]);
      setNotes(list);
      setDeletedNotes(trash);
      setSelected((prev) => (prev && list.some((n) => n.id === prev) ? prev : list[0]?.id ?? null));
      setError(null);
    } catch (e) {
      setError(errorMessage(e));
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);
  useWorkspaceRefresh(load);

  useEffect(() => {
    if (current.page === "notes" && current.docId && !current.docId.startsWith("daily-")) {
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
            <span style={{ display: "inline-flex", alignItems: "center", gap: 6, fontWeight: 600 }}>
              <NotepadText size={14} /> 笔记 {notes && notes.length > 0 && <span className="count">{notes.length}</span>}
            </span>
            <span className="spacer" />
            {deletedNotes.length > 0 && (
              <button className={`btn subtle small-btn${showTrash ? " active" : ""}`} onClick={() => setShowTrash((v) => !v)} title="最近 30 天删除的笔记">
                <Trash2 size={13} /> {deletedNotes.length}
              </button>
            )}
            <button className="btn primary icon" title="新建笔记" onClick={createNote}>
              <Plus size={16} />
            </button>
          </div>
          {!showTrash && (
            <div className="input-icon">
              <Search size={14} />
              <input value={filter} placeholder="筛选笔记或 #标签" onChange={(e) => setFilter(e.target.value)} />
            </div>
          )}
        </div>

        {error && <ErrorBox message={error} onRetry={load} />}

        {showTrash ? (
          <ul className="doc-list">
            {deletedNotes.map((n) => (
              <li key={n.id} className="doc-item" style={{ display: "flex", alignItems: "center", gap: 8 }}>
                <div className="grow ellipsis">
                  <div className="doc-item-title">{n.title || "无标题"}</div>
                  <div className="muted small">删除于 {formatTime(new Date(n.updatedAt).toISOString())}</div>
                </div>
                <button className="btn small-btn" onClick={() => void restore(n.id)}>
                  <RotateCcw size={12} /> 恢复
                </button>
              </li>
            ))}
          </ul>
        ) : (
          <ul className="doc-list">
            {visibleNotes.map((n) => (
              <li key={n.id}>
                <button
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
                    {formatTime(new Date(n.updatedAt).toISOString())}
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
        {selected ? (
          <DocPane
            key={selected}
            docId={selected}
            onSaved={(doc) => {
              if (doc.kind === "note") {
                setNotes((list) =>
                  list?.map((n) =>
                    n.id === doc.id ? { ...n, title: doc.title, updatedAt: doc.updatedAt, pinned: doc.pinned, tags: doc.tags } : n,
                  ) ?? list,
                );
              }
            }}
            onDeleted={() => {
              setSelected(null);
              void load();
            }}
          />
        ) : (
          <div className="detail-body" style={{ padding: 40, textAlign: "center" }}>
            <NotepadText size={28} className="muted" />
            <p className="muted small" style={{ margin: "10px 0 14px" }}>选择一篇笔记开始阅读，或新建一篇笔记。</p>
            <button className="btn primary" onClick={createNote}>
              <Plus size={15} /> 新建笔记
            </button>
          </div>
        )}
      </section>
      {contextMenu.menu}
    </ResizableSplit>
  );
}
