import { useCallback, useEffect, useRef, useState } from "react";
import { CheckSquare, ClipboardPaste, NotepadText } from "lucide-react";
import { api, ATTENTION_EVENT, CAPTURE_OPEN_EVENT, errorMessage, WORKSPACE_SYNCED_EVENT } from "../../api";
import { ErrorBox } from "../../components/common";
import { addDays, today, workspaceChanged } from "../../lib/workspace";

type Mode = "todo" | "note";

const MODES: { id: Mode; label: string; icon: typeof CheckSquare; placeholder: string }[] = [
  { id: "todo", label: "待办", icon: CheckSquare, placeholder: "要做什么？" },
  { id: "note", label: "笔记", icon: NotepadText, placeholder: "记一条笔记，第一行作标题，其余作正文" },
];

const DUE_OPTIONS = [
  { label: "今天", due: () => today() },
  { label: "明天", due: () => addDays(today(), 1) },
  { label: "不设日期", due: () => null },
];

const MODE_KEY = "seevon.capture.mode";

function savedMode(): Mode {
  try {
    const mode = localStorage.getItem(MODE_KEY);
    return mode === "note" ? mode : "todo";
  } catch {
    return "todo";
  }
}

/** 全局快捷键弹出的快速记录窗口：Tab 切换类型，回车保存，Esc 收起。 */
export function CaptureWindow() {
  const [mode, setMode] = useState<Mode>(savedMode);
  const [text, setText] = useState("");
  const [dueIndex, setDueIndex] = useState(0);
  const [clipboard, setClipboard] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const input = useRef<HTMLTextAreaElement>(null);

  // 每次弹出时清空并聚焦，读取剪贴板（可一键使用）
  const reset = useCallback(() => {
    setText("");
    setError(null);
    setSaved(null);
    setBusy(false);
    api.captureClipboard().then(setClipboard, () => setClipboard(null));
    window.setTimeout(() => input.current?.focus(), 0);
  }, []);
  useEffect(() => {
    reset();
    return api.subscribe(CAPTURE_OPEN_EVENT, reset);
  }, [reset]);

  const switchMode = (next: Mode) => {
    setMode(next);
    try {
      localStorage.setItem(MODE_KEY, next);
    } catch {
      // 不记忆
    }
    input.current?.focus();
  };

  const save = async () => {
    const value = text.trim();
    if (!value || busy) return;
    setBusy(true);
    setError(null);
    try {
      if (mode === "todo") {
        // 第一行作标题，其余作备注
        const [title, ...rest] = value.split("\n");
        await api.wsSaveTodo({ title: title.trim(), notes: rest.join("\n").trim(), due: DUE_OPTIONS[dueIndex].due() });
        setSaved("已加入待办");
      } else {
        const [first, ...rest] = value.split("\n");
        await api.wsSaveDoc({
          kind: "note",
          title: first.trim(),
          content: rest.join("\n").trim(),
        });
        setSaved("已保存为笔记");
      }
      workspaceChanged();
      // 通知主窗口刷新列表与关注项
      void api.emit(WORKSPACE_SYNCED_EVENT, null).catch(() => {});
      void api.emit(ATTENTION_EVENT, null).catch(() => {});
      window.setTimeout(() => void api.captureHide(), 500);
    } catch (e) {
      setError(errorMessage(e));
      setBusy(false);
    }
  };

  const onContainerKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (e.nativeEvent.isComposing) return;
    if (e.key === "Escape") {
      e.preventDefault();
      void api.captureHide();
    } else if ((e.metaKey || e.ctrlKey) && /^[1-9]$/.test(e.key)) {
      const idx = Number(e.key) - 1;
      if (idx < MODES.length) {
        e.preventDefault();
        switchMode(MODES[idx].id);
      }
    }
  };

  const onKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.nativeEvent.isComposing) return;
    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      void save();
    } else if (e.key === "Tab") {
      e.preventDefault();
      const index = MODES.findIndex((m) => m.id === mode);
      switchMode(MODES[(index + (e.shiftKey ? MODES.length - 1 : 1)) % MODES.length].id);
    }
  };

  const current = MODES.find((m) => m.id === mode)!;

  return (
    <div className="capture" onKeyDown={onContainerKeyDown}>
      <div className="capture-head" data-tauri-drag-region>
        <div className="segmented small-seg" role="tablist" aria-label="记录类型">
          {MODES.map((m) => (
            <button
              key={m.id}
              type="button"
              role="tab"
              aria-selected={mode === m.id}
              className={mode === m.id ? "active" : ""}
              onClick={() => switchMode(m.id)}
            >
              <m.icon size={13} />
              {m.label}
            </button>
          ))}
        </div>
        <span className="muted small capture-hint" data-tauri-drag-region>
          Tab 切换 · ↵ 保存 · ⇧↵ 换行 · Esc 收起
        </span>
      </div>
      <textarea
        ref={input}
        className="capture-input"
        value={text}
        rows={3}
        aria-label={current.label}
        placeholder={current.placeholder}
        onChange={(e) => setText(e.target.value)}
        onKeyDown={onKeyDown}
      />
      {error && <ErrorBox message={error} compact />}
      <div className="capture-foot">
        {mode === "todo" && (
          <div className="segmented small-seg" role="group" aria-label="截止日期">
            {DUE_OPTIONS.map((o, i) => (
              <button
                key={o.label}
                type="button"
                aria-pressed={dueIndex === i}
                className={dueIndex === i ? "active" : ""}
                onClick={() => {
                  setDueIndex(i);
                  input.current?.focus();
                }}
              >
                {o.label}
              </button>
            ))}
          </div>
        )}
        {clipboard && !text && (
          <button
            type="button"
            className="btn small-btn capture-clip"
            title={clipboard}
            onClick={() => {
              setText(clipboard);
              input.current?.focus();
            }}
          >
            <ClipboardPaste size={13} />
            <span className="ellipsis">使用剪贴板：{clipboard.replace(/\s+/g, " ").slice(0, 40)}</span>
          </button>
        )}
        <span className="spacer" />
        {saved && (
          <span className="capture-saved small" role="status">
            {saved}
          </span>
        )}
        <button type="button" className="btn primary small-btn" disabled={!text.trim() || busy} onClick={() => void save()}>
          {busy ? "保存中…" : "保存"}
        </button>
      </div>
    </div>
  );
}
