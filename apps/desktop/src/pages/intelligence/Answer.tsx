import { useEffect, useMemo, useState } from "react";
import { Marked } from "marked";
import DOMPurify from "dompurify";
import { BookOpen, Copy, Download, NotebookPen } from "lucide-react";
import { api, errorMessage, type TaskSourceReference } from "../../api";
import { copyText } from "../../lib/clipboard";
import { toast } from "../../components/Toast";
import { ErrorBox, Skeleton } from "../../components/common";
import "./intelligence.css";

const markdown = new Marked({
  gfm: true,
  breaks: true,
  renderer: {
    html: () => "",
    image: () => "",
    link(token) {
      return this.parser.parseInline(token.tokens);
    },
  },
});

export function Answer({
  text,
  title,
  complete,
  taskId,
  onReference,
}: {
  text: string;
  title: string;
  complete: boolean;
  taskId?: string;
  onReference?: (label: string) => void;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const html = useMemo(() => {
    // No external images, embedded HTML, forms, styles or active links from Agent text.
    const raw = markdown.parse(text, { async: false });
    const fragment = DOMPurify.sanitize(raw, {
      RETURN_DOM_FRAGMENT: true,
      ALLOWED_TAGS: [
        "p",
        "br",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "ul",
        "ol",
        "li",
        "strong",
        "em",
        "s",
        "del",
        "blockquote",
        "hr",
        "code",
        "pre",
        "table",
        "thead",
        "tbody",
        "tr",
        "th",
        "td",
      ],
      ALLOWED_ATTR: ["start"],
      ALLOW_DATA_ATTR: false,
      ALLOW_ARIA_ATTR: false,
    });
    if (onReference)
      for (const code of fragment.querySelectorAll("code")) {
        if (code.closest("pre") || !/\.\w+:\d+(?:-\d+)?$/.test(code.textContent || "")) continue;
        const button = document.createElement("button");
        button.type = "button";
        button.title = "在引用中查看源码";
        button.textContent = code.textContent;
        code.replaceChildren(button);
      }
    const box = document.createElement("div");
    box.append(fragment);
    return box.innerHTML;
  }, [text, !!onReference]);
  const save = async (kind: "note" | "page") => {
    setBusy(true);
    setError("");
    try {
      if (taskId) {
        await api.taskArchiveAnswer(taskId, kind, title, text);
      } else {
        await api.wsSaveDoc({ kind, title, content: text, tags: ["智能工作"] });
      }
      toast(kind === "note" ? "已保存到笔记" : "已保存到知识库");
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };
  const download = () => {
    const a = document.createElement("a");
    a.download = title.replace(/[\\/:*?"<>|]/g, "_") + ".md";
    a.href = URL.createObjectURL(new Blob([text], { type: "text/markdown;charset=utf-8" }));
    a.click();
    window.setTimeout(() => URL.revokeObjectURL(a.href), 30000);
  };
  return (
    <>
      <div
        className="task-answer"
        dangerouslySetInnerHTML={{ __html: html }}
        onClick={(e) => {
          if (e.target instanceof HTMLButtonElement) onReference?.(e.target.textContent || "");
        }}
      />
      {complete && (
        <div className="answer-tools">
          <button
            type="button"
            className="btn subtle small-btn"
            onClick={() =>
              void copyText(text).then(
                () => toast("已复制回答"),
                (e) => toast(`复制失败：${errorMessage(e)}`, true),
              )
            }
          >
            <Copy size={13} />
            复制
          </button>
          <button type="button" className="btn subtle small-btn" onClick={download}>
            <Download size={13} />
            导出 Markdown
          </button>
          <button type="button" className="btn subtle small-btn" disabled={busy} onClick={() => void save("note")}>
            <NotebookPen size={13} />
            存笔记
          </button>
          <button type="button" className="btn subtle small-btn" disabled={busy} onClick={() => void save("page")}>
            <BookOpen size={13} />
            存知识库
          </button>
        </div>
      )}
      {error && <ErrorBox message={error} />}
    </>
  );
}

export function Sources({ id, version, focus }: { id: string; version: string; focus: string }) {
  const [refs, setRefs] = useState<TaskSourceReference[]>();
  const [error, setError] = useState("");
  const [attempt, retry] = useState(0);
  useEffect(() => {
    let live = true;
    setRefs(undefined);
    setError("");
    api.taskSourceReferences(id).then(
      (rows) => {
        if (live) setRefs(rows);
      },
      (e) => {
        if (live) setError(errorMessage(e));
      },
    );
    return () => {
      live = false;
    };
  }, [id, version, attempt]);
  if (error) return <ErrorBox message={error} onRetry={() => retry((n) => n + 1)} />;
  if (!refs) return <Skeleton lines={3} />;
  return (
    <section className="answer-sources">
      <h4>源码引用 · {refs.length}</h4>
      <p className="small muted">版本 {version.slice(0, 10)} · 仅核对文件和行号，业务结论仍需复核。</p>
      {!refs.length && <p className="empty">没有可定位的源码引用</p>}
      {focus && !refs.some((r) => r.label === focus) && <p className="muted small">本轮未定位到此引用。</p>}
      {refs.map((r) => (
        <details
          key={r.label}
          className={focus && focus === r.label ? "focused" : undefined}
          open={!!focus && focus === r.label}
          ref={(el) => {
            if (el && focus === r.label) el.scrollIntoView({ block: "nearest" });
          }}
        >
          <summary>
            {r.label} {r.problem && <span className="warn-text"> · 待核实</span>}
          </summary>
          {r.problem ? (
            <p>{r.problem}</p>
          ) : (
            <>
              <div className="muted small">{r.path} · 最多显示 20 行</div>
              <pre>{r.excerpt}</pre>
            </>
          )}
        </details>
      ))}
    </section>
  );
}
