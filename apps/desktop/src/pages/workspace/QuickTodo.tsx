import { useState } from "react";
import { api, errorMessage } from "../../api";
import { ErrorBox, Modal } from "../../components/common";
import { addDays, today, workspaceChanged } from "../../lib/workspace";

const DUE_OPTIONS = [
  { label: "不设日期", due: () => null },
  { label: "今天", due: () => today() },
  { label: "明天", due: () => addDays(today(), 1) },
];

/** ⌘⇧N：在任何页面快速记一条待办。 */
export function QuickTodo({ onClose, initialTitle = "" }: { onClose: () => void; initialTitle?: string }) {
  const [title, setTitle] = useState(initialTitle);
  const [dueIndex, setDueIndex] = useState(1);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const save = async () => {
    if (!title.trim()) return;
    setSaving(true);
    try {
      await api.wsSaveTodo({ title: title.trim(), due: DUE_OPTIONS[dueIndex].due() });
      workspaceChanged();
      onClose();
    } catch (e) {
      setError(errorMessage(e));
      setSaving(false);
    }
  };

  const dirty = Boolean(title.trim());

  return (
    <Modal
      title="新建待办"
      onClose={onClose}
      dirty={dirty}
      busy={saving}
      footer={
        <>
          <span className="muted small grow">{dirty ? "↵ 保存 · 点击取消或 × 关闭" : "↵ 保存 · Esc 关闭"}</span>
          <button type="button" className="btn" disabled={saving} onClick={onClose}>
            取消
          </button>
          <button type="button" className="btn primary" disabled={!title.trim() || saving} onClick={() => void save()}>
            {saving ? "保存中…" : "保存"}
          </button>
        </>
      }
    >
      <input
        value={title}
        placeholder="要做什么？"
        disabled={saving}
        onChange={(e) => setTitle(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter" && !e.nativeEvent.isComposing) {
            e.preventDefault();
            void save();
          }
        }}
      />
      <div className="segmented" role="group" aria-label="截止日期">
        {DUE_OPTIONS.map((o, i) => (
          <button key={o.label} type="button" aria-pressed={dueIndex === i} className={dueIndex === i ? "active" : ""} disabled={saving} onClick={() => setDueIndex(i)}>
            {o.label}
          </button>
        ))}
      </div>
      {error && <ErrorBox message={error} compact />}
    </Modal>
  );
}
