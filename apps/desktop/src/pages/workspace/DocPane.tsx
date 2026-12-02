import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { Pin, PinOff, Sparkles, Tag, Trash2, X } from "lucide-react";
import { api, errorMessage, type Doc } from "../../api";
import { ErrorBox, Skeleton } from "../../components/common";
import { useWorkspaceRefresh, workspaceChanged } from "../../lib/workspace";
import { useNav } from "../../state/nav";
import { CreateIssueDialog } from "../jira/CreateIssueDialog";
import { DelegateTaskGate } from "../../components/DelegateTaskGate";
import { Backlinks } from "./Backlinks";
import { docInput } from "./docMenu";
import { NoteEditor } from "./editor/NoteEditor";
import { uploadWorkspaceFiles, WorkspaceAttachments } from "./WorkspaceAttachments";

interface Props {
  docId: string;
  onSaved?: (doc: Doc) => void;
  onDeleted?: () => void;
  /** 标题下方的额外内容（知识库的来源、子页面等） */
  header?: (doc: Doc) => ReactNode;
  /** 标题栏右侧的额外操作 */
  actions?: (doc: Doc) => ReactNode;
  /** 正文下方的额外内容 */
  footer?: (doc: Doc) => ReactNode;
}

/** 文档编辑面板：标题、标签、正文编辑器、通用文件附件、反向链接，修改自动保存。 */
export function DocPane({ docId, onSaved, onDeleted, header, actions, footer }: Props) {
  const { navigate } = useNav();
  const [doc, setDoc] = useState<Doc | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [delegating, setDelegating] = useState(false);
  const [delegatingSelection, setDelegatingSelection] = useState<string | null>(null);
  const [issueDraft, setIssueDraft] = useState<{ summary: string; description: string; insert: (key: string) => void } | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const latest = useRef<Doc | null>(null);
  latest.current = doc;
  const onSavedRef = useRef(onSaved);
  onSavedRef.current = onSaved;
  const titleTimer = useRef<number | null>(null);
  const pendingTitleDoc = useRef<Doc | null>(null);
  const saving = useRef<Promise<unknown>>(Promise.resolve());
  const deletedRef = useRef(false);

  useEffect(() => {
    deletedRef.current = false;
    pendingTitleDoc.current = null;
    return () => {
      if (titleTimer.current) {
        window.clearTimeout(titleTimer.current);
        titleTimer.current = null;
      }
      // 普通切换文档或卸载面板时立即冲刷尚未满 500ms 的最后一次标题修改；显式删除时已清空则丢弃
      const unsaved = pendingTitleDoc.current;
      pendingTitleDoc.current = null;
      if (unsaved && !deletedRef.current) {
        saving.current = saving.current.then(async () => {
          try {
            const saved = await api.wsSaveDoc(docInput(unsaved));
            onSavedRef.current?.(saved);
            workspaceChanged();
          } catch {
            // 已离开原文档面板，不回写当前面板状态
          }
        });
      }
    };
  }, [docId]);

  const load = useCallback(async () => {
    try {
      const loaded = await api.wsDoc(docId);
      if (!loaded) {
        setError("文档不存在或已被删除");
        return;
      }
      setDoc(loaded);
      setError(null);
    } catch (e) {
      setError(errorMessage(e));
    }
  }, [docId]);
  useEffect(() => {
    void load();
  }, [load]);
  // 其他设备同步过来的修改：标题没在编辑时刷新
  useWorkspaceRefresh(() => {
    if (!titleTimer.current) void load();
  });

  const save = useCallback(
    (patch: Partial<Doc>) => {
      if (deletedRef.current) return;
      const current = latest.current;
      if (!current) return;
      const next = { ...current, ...patch };
      setDoc(next);
      latest.current = next;
      // 按顺序保存，避免较早的请求覆盖较新的内容；若已发起删除则跳过后到的保存防止恢复刚删除的文档
      saving.current = saving.current.then(async () => {
        if (deletedRef.current) return;
        try {
          const saved = await api.wsSaveDoc(docInput(next));
          if (deletedRef.current) return;
          // 保存期间又有新输入时只更新时间戳等字段，不覆盖正在编辑的内容
          setDoc((d) => (d ? { ...saved, title: d.title, content: d.content, tags: d.tags, attachments: d.attachments } : saved));
          setSaveError(null);
          onSaved?.(saved);
          workspaceChanged();
        } catch (e) {
          if (!deletedRef.current) setSaveError(errorMessage(e));
        }
      });
    },
    [onSaved],
  );

  const remove = async () => {
    if (!doc) return;
    if (titleTimer.current) {
      window.clearTimeout(titleTimer.current);
      titleTimer.current = null;
    }
    pendingTitleDoc.current = null;
    deletedRef.current = true;
    try {
      await saving.current.catch(() => {});
      await api.wsDeleteDoc(doc.id);
      workspaceChanged();
      onDeleted?.();
    } catch (e) {
      deletedRef.current = false;
      setSaveError(errorMessage(e));
    }
  };

  if (error) return <div className="detail-body"><ErrorBox message={error} onRetry={load} /></div>;
  if (!doc) return <div className="detail-body"><Skeleton lines={8} /></div>;

  const exists = doc.createdAt !== 0;

  return (
    <div className="detail-body doc-pane">
      <header className="doc-header">
        <input
          className="doc-title-input"
          value={doc.title}
          placeholder="无标题"
          onChange={(e) => {
            const title = e.target.value;
            const nextDoc = { ...doc, title };
            setDoc(nextDoc);
            latest.current = nextDoc;
            pendingTitleDoc.current = nextDoc;
            if (titleTimer.current) window.clearTimeout(titleTimer.current);
            titleTimer.current = window.setTimeout(() => {
              titleTimer.current = null;
              pendingTitleDoc.current = null;
              save({ title });
            }, 500);
          }}
        />
        <div className="doc-actions">
          {actions?.(doc)}
          {__SEEVON_INTELLIGENCE__ && exists && (
            <button className="btn subtle small-btn" title="交给 Seevon 执行" onClick={() => setDelegating(true)}>
              <Sparkles size={13} /> 交给 Seevon
            </button>
          )}
          <button className="btn subtle icon" title={doc.pinned ? "取消置顶" : "置顶"} onClick={() => save({ pinned: !doc.pinned })}>
            {doc.pinned ? <PinOff size={15} /> : <Pin size={15} />}
          </button>
          {exists &&
            (confirmDelete ? (
              <span className="inline-confirm">
                <button className="btn danger small-btn" onClick={remove}>
                  {doc.kind === "page" ? "删除（含子页面）" : "确认删除"}
                </button>
                <button className="btn small-btn" onClick={() => setConfirmDelete(false)}>
                  取消
                </button>
              </span>
            ) : (
              <button className="btn subtle icon" title="删除" onClick={() => setConfirmDelete(true)}>
                <Trash2 size={15} />
              </button>
            ))}
        </div>
      </header>

      <TagsInput tags={doc.tags} onChange={(tags) => save({ tags })} />
      {header?.(doc)}
      {notice && (
        <div className="notice ok">
          <span className="grow">{notice}</span>
          <button className="btn subtle icon" onClick={() => setNotice(null)} aria-label="关闭">
            <X size={13} />
          </button>
        </div>
      )}

      <NoteEditor
        key={doc.id}
        docId={doc.id}
        value={doc.content}
        onChange={(content) => save({ content })}
        onOpenDoc={(id) => openDoc(id)}
        onOpenIssue={(key) => navigate({ page: "jira", issueKey: key })}
        onDelegateSelection={__SEEVON_INTELLIGENCE__ ? (text) => setDelegatingSelection(text) : undefined}
        onAttachFiles={async (files) => {
          try {
            const added = await uploadWorkspaceFiles(files);
            if (added.length > 0) {
              save({ attachments: [...(latest.current?.attachments ?? []), ...added] });
            }
          } catch (e) {
            setSaveError(errorMessage(e));
          }
        }}
        onCreateTodos={async (lines) => {
          try {
            for (const line of lines) {
              await api.wsSaveTodo({ title: line.replace(/^[-*]\s*(\[[ xX]\]\s*)?/, ""), refSystem: "doc", refKey: doc.id, refTitle: doc.title || "未命名文档" });
            }
            workspaceChanged();
            setNotice(`已创建 ${lines.length} 条待办`);
          } catch (e) {
            setSaveError(errorMessage(e));
          }
        }}
        onCreateIssue={(text, insert) => {
          const [first, ...rest] = text.split("\n");
          setIssueDraft({ summary: first.trim(), description: rest.join("\n").trim(), insert });
        }}
      />
      {saveError && <ErrorBox message={`保存失败：${saveError}`} />}
      {footer?.(doc)}

      <WorkspaceAttachments
        attachments={doc.attachments ?? []}
        onAdd={(added) => save({ attachments: [...(latest.current?.attachments ?? []), ...added] })}
        onRemove={(id) => save({ attachments: (latest.current?.attachments ?? []).filter((a) => a.id !== id) })}
        onError={setSaveError}
      />

      {exists && <Backlinks system="doc" itemKey={doc.id} title="关联工作对象" hideEmpty />}

      {__SEEVON_INTELLIGENCE__ && delegating && (
        <DelegateTaskGate
          seed={{
            title: doc.title || "未命名文档",
            objective: doc.content.trim() || doc.title || "",
            source: { kind: "doc_delegation", refId: doc.id, refTitle: doc.title || doc.id },
            contextRefs: [`ws://doc/${doc.id}`],
          }}
          onClose={() => setDelegating(false)}
        />
      )}
      {__SEEVON_INTELLIGENCE__ && delegatingSelection !== null && (
        <DelegateTaskGate
          seed={{
            title: delegatingSelection.split("\n")[0].trim().slice(0, 120) || doc.title || "未命名文档",
            objective: delegatingSelection,
            source: { kind: "doc_delegation", refId: doc.id, refTitle: doc.title || doc.id },
            contextRefs: [`ws://doc/${doc.id}`],
          }}
          onClose={() => setDelegatingSelection(null)}
        />
      )}
      {issueDraft && (
        <CreateIssueDialog
          initial={{ summary: issueDraft.summary, description: issueDraft.description }}
          onClose={() => setIssueDraft(null)}
          onCreated={(key) => {
            issueDraft.insert(key);
            setIssueDraft(null);
            setNotice(`已创建 ${key}`);
          }}
        />
      )}
    </div>
  );

  function openDoc(id: string) {
    api.wsDoc(id).then((target) => {
      if (target) navigate({ page: target.kind === "page" ? "kb" : "notes", docId: target.id });
    }, () => {});
  }
}

function TagsInput({ tags, onChange }: { tags: string[]; onChange: (tags: string[]) => void }) {
  const [draft, setDraft] = useState("");
  const add = () => {
    const tag = draft.trim().replace(/^#/, "");
    if (tag && !tags.includes(tag)) onChange([...tags, tag]);
    setDraft("");
  };
  return (
    <div className="tags-input">
      <Tag size={13} className="muted" />
      {tags.map((t) => (
        <span className="chip" key={t}>
          {t}
          <button type="button" onClick={() => onChange(tags.filter((x) => x !== t))} aria-label={`移除标签 ${t}`}>
            <X size={11} />
          </button>
        </span>
      ))}
      <input
        value={draft}
        placeholder={tags.length ? "" : "添加标签"}
        onChange={(e) => setDraft(e.target.value)}
        onBlur={add}
        onKeyDown={(e) => {
          if ((e.key === "Enter" || e.key === ",") && !e.nativeEvent.isComposing) {
            e.preventDefault();
            add();
          } else if (e.key === "Backspace" && !draft && tags.length) {
            onChange(tags.slice(0, -1));
          }
        }}
      />
    </div>
  );
}
