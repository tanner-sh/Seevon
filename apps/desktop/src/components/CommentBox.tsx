import { useState } from "react";
import { Send } from "lucide-react";
import { errorMessage } from "../api";
import { handleMarkdownTextareaPaste } from "../lib/richPaste";
import { ErrorBox } from "./common";

/** 评论输入框：⌘↵ 发送，Esc 取消（有取消按钮时）；粘贴富文本 HTML 时自动转为 Markdown。 */
export function CommentBox({ placeholder, onSubmit, onCancel, initial = "", submitLabel = "发送", markdownPaste = true }: { placeholder: string; onSubmit: (text: string) => Promise<void>; onCancel?: () => void; initial?: string; submitLabel?: string; markdownPaste?: boolean }) {
  const [text, setText] = useState(initial);
  const [sending, setSending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const submit = async () => {
    if (!text.trim() || sending) return;
    setSending(true);
    setError(null);
    try {
      await onSubmit(text);
      setText("");
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setSending(false);
    }
  };
  return (
    <div className="wiki-comment-box">
      <textarea
        value={text}
        aria-label={placeholder}
        rows={text ? Math.min(Math.max(text.split("\n").length + 1, 4), 16) : 2}
        placeholder={placeholder}
        autoFocus={Boolean(onCancel)}
        disabled={sending}
        onChange={(e) => setText(e.target.value)}
        onPaste={(e) => {
          if (markdownPaste) handleMarkdownTextareaPaste(e, setText);
        }}
        onKeyDown={(e) => {
          if (e.nativeEvent.isComposing) return;
          if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) {
            e.preventDefault();
            void submit();
          } else if (e.key === "Escape" && onCancel && !sending) {
            onCancel();
          }
        }}
      />
      {error && <ErrorBox message={error} />}
      {(text || onCancel) && (
        <div className="wiki-comment-actions">
          {onCancel && (
            <button type="button" className="btn subtle" disabled={sending} onClick={onCancel}>
              取消
            </button>
          )}
          <button type="button" className="btn primary" disabled={!text.trim() || sending} onClick={submit}>
            <Send size={13} />
            {sending ? `${submitLabel}中…` : submitLabel}
          </button>
        </div>
      )}
    </div>
  );
}
