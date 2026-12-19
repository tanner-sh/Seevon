import { Time } from "../../components/Time";
import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { BookOpen, CheckSquare, Link2, NotepadText, Sparkles, Square } from "lucide-react";
import { api, errorMessage, TASKS_EVENT, type Backlink } from "../../api";
import { ErrorBox } from "../../components/common";
import { useWorkspaceRefresh } from "../../lib/workspace";
import { useNav, type NavTarget } from "../../state/nav";
import { isIntelligenceEnabled, useSettings } from "../../state/settings";

/** 打开本地工作对象（待办、笔记、知识库页面、自主任务）的跳转目标。 */
export function backlinkTarget(link: Pick<Backlink, "itemType" | "id" | "kind">): NavTarget {
  if (isIntelligenceEnabled() && (link.itemType === "task" || link.kind === "task")) return { page: "tasks", taskId: link.id };
  if (link.itemType === "todo") return { page: "todos", todoId: link.id };
  return { page: link.kind === "page" ? "kb" : "notes", docId: link.id };
}

const ICONS = { todo: CheckSquare, note: NotepadText, page: BookOpen, task: Sparkles } as const;
const KIND_LABEL: Record<Backlink["kind"], string> = {
  todo: "待办",
  note: "笔记",
  page: "知识库",
  task: "自主任务",
};

export function Backlinks(props: {
  system: string;
  itemKey: string;
  title?: string;
  hideEmpty?: boolean;
  actions?: ReactNode;
  id?: string;
  onCount?: (n: number) => void;
}) {
  const { navigate } = useNav();
  const { intelligenceEnabled } = useSettings();
  const key = `${props.system}:${props.itemKey}`;
  const [loaded, setLoaded] = useState<{ key: string; links: Backlink[] } | null>(null);
  const [error, setError] = useState<{ key: string; message: string } | null>(null);
  const requestId = useRef(0);
  const links = loaded?.key === key ? loaded.links : null;
  const activeError = error?.key === key ? error.message : null;

  const load = useCallback(() => {
    const id = ++requestId.current;
    api.wsBacklinks(props.system, props.itemKey).then(
      (raw) => {
        const next = intelligenceEnabled ? raw : raw.filter((l) => l.kind !== "task" && l.itemType !== "task");
        if (id === requestId.current) {
          setLoaded({ key, links: next });
          setError(null);
        }
      },
      (err) => {
        if (id === requestId.current) setError({ key, message: errorMessage(err) });
      },
    );
  }, [key, props.system, props.itemKey, intelligenceEnabled]);
  useEffect(() => {
    load();
    const unsubscribe = intelligenceEnabled ? api.subscribe(TASKS_EVENT, load) : undefined;
    return () => {
      requestId.current++;
      unsubscribe?.();
    };
  }, [load, intelligenceEnabled]);
  useWorkspaceRefresh(load);
  const { onCount } = props;
  useEffect(() => {
    onCount?.(links?.length ?? 0);
  }, [links, onCount]);

  if (!activeError && (!links || (props.hideEmpty && links.length === 0 && !props.actions))) return null;
  return (
    <section className="block" id={props.id}>
      <div className="block-title">
        <h2>
          <Link2 size={16} className="muted" />
          {props.title ?? "工作空间中的引用"} {links && links.length > 0 && <span className="count">{links.length}</span>}
        </h2>
        {props.actions && <div className="block-actions">{props.actions}</div>}
      </div>
      {activeError ? (
        <ErrorBox message={activeError} onRetry={load} compact />
      ) : links && links.length > 0 ? (
        <ul className="links">
          {links.map((l) => {
            const Icon = l.itemType === "todo" && !l.done ? Square : ICONS[l.kind];
            return (
              <li key={`${l.itemType}-${l.id}-${l.relation}`} className="backlink-row">
                <button type="button" className="link-plain" onClick={() => navigate(backlinkTarget(l))}>
                  <Icon size={14} className="muted" />
                  <span className="muted small nowrap">{KIND_LABEL[l.kind]}</span>
                  <span className={`ellipsis grow${l.done ? " strike" : ""}`}>{l.title || "无标题"}</span>
                  <span className="muted small nowrap"><Time value={l.updatedAt} /></span>
                </button>
              </li>
            );
          })}
        </ul>
      ) : (
        <p className="muted small">{intelligenceEnabled ? "还没有待办、文档或自主任务引用它" : "还没有待办或文档引用它"}</p>
      )}
    </section>
  );
}
