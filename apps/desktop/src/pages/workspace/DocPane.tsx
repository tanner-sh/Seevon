import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { Pin, PinOff, Sparkles, Tag, Trash2, X } from "lucide-react";
import { api, errorMessage, type Doc, type DocPatch } from "../../api";
import { ErrorBox, Skeleton } from "../../components/common";
import { toast } from "../../components/Toast";
import { useWorkspaceRefresh, workspaceChanged } from "../../lib/workspace";
import { useNav } from "../../state/nav";
import { useSettings } from "../../state/settings";
import { CreateIssueDialog } from "../jira/CreateIssueDialog";
import { DelegateTaskGate } from "../../components/DelegateTaskGate";
import { Backlinks } from "./Backlinks";
import { createPatchQueue } from "../../lib/patchQueue";
import { NoteEditor } from "./editor/LazyNoteEditor";
import { uploadWorkspaceFiles, WorkspaceAttachments } from "./WorkspaceAttachments";

interface Props {
  docId: string;
  onDeleted?: () => void;
  /** 标题下方的额外内容（知识库的来源、子页面等） */
  header?: (doc: Doc) => ReactNode;
  /** 标题栏右侧的额外操作 */
  actions?: (doc: Doc) => ReactNode;
  /** 正文下方的额外内容 */
  footer?: (doc: Doc) => ReactNode;
}

/** 文档编辑面板：标题、标签、正文编辑器、通用文件附件、反向链接，修改自动保存。 */
const edits = createPatchQueue<DocPatch, Doc>(async (id, patch) => {
  const [doc, summary] = await api.wsPatchDocWithSummary(id, patch);
  workspaceChanged(summary);
  return doc;
});

export function DocPane({ docId, onDeleted, header, actions, footer }: Props) {
  const { navigate } = useNav();
  const { intelligenceEnabled } = useSettings();
  const [doc, setDoc] = useState<Doc | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [delegating, setDelegating] = useState(false);
  const [delegatingSelection, setDelegatingSelection] = useState<string | null>(null);
  const [issueDraft, setIssueDraft] = useState<{ summary: string; description: string; insert: (key: string) => void } | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const latest = useRef<Doc | null>(null);
  latest.current = doc;
  const revision = useRef(0);
  const deletedRef = useRef(false);
  const titleTimer = useRef<number | null>(null);
  const flush = useCallback(async () => {
    if (titleTimer.current) window.clearTimeout(titleTimer.current);
    titleTimer.current = null;
    const version = revision.current;
    try {
      const saved = await edits.flush(docId);
      if (version !== revision.current || deletedRef.current) return;
      if (saved) setDoc(saved);
      setSaveError(null);
    } catch (e) {
      setSaveError(errorMessage(e));
    }
  }, [docId]);

  const load = useCallback(async () => {
    const version = ++revision.current;
    try {
      await flush();
      const loaded = await api.wsDoc(docId);
      if (version !== revision.current || deletedRef.current) return;
      if (!loaded) {
        setError("文档不存在或已被删除");
        return;
      }
      setDoc({ ...loaded, ...edits.pending(docId) });
      setError(null);
    } catch (e) {
      if (version === revision.current) setError(errorMessage(e));
    }
  }, [docId, flush]);
  useEffect(() => {
    void load();
    return () => {
      revision.current++;
      if (titleTimer.current) window.clearTimeout(titleTimer.current);
      if (!deletedRef.current) void edits.flush(docId).catch(() => {/* 保留草稿，重开时重试 */});
    };
  }, [load, docId]);
  useWorkspaceRefresh(() => {
    if (!titleTimer.current && !deletedRef.current) void load();
  }, () => {});

  const save = useCallback((patch: DocPatch, delay = false) => {
    if (!latest.current || deletedRef.current) return;
    revision.current++;
    latest.current = { ...latest.current, ...patch };
    setDoc(latest.current);
    edits.add(docId, patch);
    if (titleTimer.current) window.clearTimeout(titleTimer.current);
    if (delay) titleTimer.current = window.setTimeout(flush, 500);
    else void flush();
  }, [docId, flush]);

  const remove = async () => {
    if (!doc) return;
    if (titleTimer.current) {
      window.clearTimeout(titleTimer.current);
      titleTimer.current = null;
    }
    revision.current++;
    deletedRef.current = true;
    try {
      await edits.flush(docId);
      await api.wsDeleteDoc(doc.id);
      workspaceChanged();
      onDeleted?.();
    } catch (e) {
      deletedRef.current = false;
      setActionError(`删除失败：${errorMessage(e)}`);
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
          onChange={(e) => save({ title: e.target.value }, true)}
        />
        <div className="doc-actions">
          {actions?.(doc)}
          {intelligenceEnabled && exists && (
            <button type="button" className="btn subtle small-btn" title="交给 Seevon 执行" onClick={() => setDelegating(true)}>
              <Sparkles size={13} /> 交给 Seevon
            </button>
          )}
          <button
            type="button"
            className="btn subtle icon"
            title={doc.pinned ? "取消置顶" : "置顶"}
            aria-label={doc.pinned ? "取消置顶" : "置顶"}
            aria-pressed={doc.pinned}
            onClick={() => save({ pinned: !doc.pinned })}
          >
            {doc.pinned ? <PinOff size={15} /> : <Pin size={15} />}
          </button>
          {exists &&
            (confirmDelete ? (
              <span className="inline-confirm">
                <button type="button" className="btn danger small-btn" onClick={() => void remove()}>
                  {doc.kind === "page" ? "删除（含子页面）" : "确认删除"}
                </button>
                <button type="button" className="btn small-btn" onClick={() => setConfirmDelete(false)}>
                  取消
                </button>
              </span>
            ) : (
              <button type="button" className="btn subtle icon" title="删除" aria-label="删除文档" onClick={() => setConfirmDelete(true)}>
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
          <button type="button" className="btn subtle icon" onClick={() => setNotice(null)} aria-label="关闭通知">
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
        onDelegateSelection={intelligenceEnabled ? (text) => setDelegatingSelection(text) : undefined}
        onAttachFiles={async (files) => {
          try {
            setActionError(null);
            const added = await uploadWorkspaceFiles(files);
            if (added.length > 0) {
              save({ attachments: [...(latest.current?.attachments ?? []), ...added] });
            }
          } catch (e) {
            setActionError(`附件上传失败：${errorMessage(e)}`);
          }
        }}
        onCreateTodos={async (lines) => {
          try {
            setActionError(null);
            for (const line of lines) {
              await api.wsSaveTodo({ title: line.replace(/^[-*]\s*(\[[ xX]\]\s*)?/, ""), refSystem: "doc", refKey: doc.id, refTitle: doc.title || "未命名文档" });
            }
            workspaceChanged();
            setNotice(`已创建 ${lines.length} 条待办`);
          } catch (e) {
            setActionError(`创建待办失败：${errorMessage(e)}`);
          }
        }}
        onCreateIssue={(text, insert) => {
          const [first, ...rest] = text.split("\n");
          setIssueDraft({ summary: first.trim(), description: rest.join("\n").trim(), insert });
        }}
      />
      {saveError && <ErrorBox message={`保存失败：${saveError}`} onRetry={() => void flush()} />}
      {actionError && <ErrorBox message={actionError} compact />}
      {footer?.(doc)}

      <WorkspaceAttachments
        attachments={doc.attachments ?? []}
        onAdd={(added) => {
          setActionError(null);
          save({ attachments: [...(latest.current?.attachments ?? []), ...added] });
        }}
        onRemove={(id) => save({ attachments: (latest.current?.attachments ?? []).filter((a) => a.id !== id) })}
        onError={(msg) => setActionError(`附件上传失败：${msg}`)}
      />

      {exists && <Backlinks system="doc" itemKey={doc.id} title="关联工作对象" hideEmpty />}

      {intelligenceEnabled && delegating && (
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
      {intelligenceEnabled && delegatingSelection !== null && (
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
    api.wsDoc(id).then(
      (target) => {
        if (target) navigate({ page: target.kind === "page" ? "kb" : "notes", docId: target.id });
        else toast("关联文档不存在或已被删除", true);
      },
      (err) => toast(`无法打开关联文档：${errorMessage(err)}`, true),
    );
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
