import { Fragment, useEffect, useId, useMemo, useState, type ReactNode } from "react";
import { ChevronDown, ChevronRight, ChevronsDownUp, ChevronsUpDown, MessageSquarePlus, WrapText } from "lucide-react";
import type { FileDiff } from "../../api";
import { CommentBox } from "../../components/CommentBox";

interface DiffRow {
  kind: "hunk" | "add" | "del" | "ctx";
  oldNo: number | null;
  newNo: number | null;
  text: string;
}

/** 解析统一 diff 格式（GitLab 返回的 diff 不含文件头，直接从 @@ 开始）。 */
export function parseDiff(diff: string): DiffRow[] {
  const rows: DiffRow[] = [];
  let oldNo = 0;
  let newNo = 0;
  for (const line of diff.split("\n")) {
    const hunk = line.match(/^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/);
    if (hunk) {
      oldNo = Number(hunk[1]);
      newNo = Number(hunk[2]);
      rows.push({ kind: "hunk", oldNo: null, newNo: null, text: line });
    } else if (line.startsWith("+")) {
      rows.push({ kind: "add", oldNo: null, newNo: newNo++, text: line.slice(1) });
    } else if (line.startsWith("-")) {
      rows.push({ kind: "del", oldNo: oldNo++, newNo: null, text: line.slice(1) });
    } else if (line.startsWith("\\")) {
      continue; // \ No newline at end of file
    } else if (rows.length > 0 || line !== "") {
      rows.push({ kind: "ctx", oldNo: oldNo++, newNo: newNo++, text: line.slice(1) });
    }
  }
  // 末尾的空行来自 diff 文本结尾的换行
  while (rows.length > 0 && rows[rows.length - 1].kind === "ctx" && rows[rows.length - 1].text === "") rows.pop();
  return rows;
}

/** 行数超过这个值的文件默认折叠。 */
const COLLAPSE_ROWS = 400;

/** 改动中的一行：新文件的行号优先，删除的行用旧文件行号。 */
export interface DiffLine {
  oldLine: number | null;
  newLine: number | null;
}

/** 行的定位键，与 `lineKeyOf` 对应，用于把评论挂到行下面。 */
function rowKey(path: string, row: DiffRow): string | null {
  if (row.kind === "hunk") return null;
  return row.newNo !== null ? `${path}\n+${row.newNo}` : `${path}\n-${row.oldNo}`;
}

export function lineKeyOf(path: string, line: DiffLine): string {
  return line.newLine !== null ? `${path}\n+${line.newLine}` : `${path}\n-${line.oldLine}`;
}

/**
 * 行内评论（合并请求）：`threads` 按 `lineKeyOf` 的键放在对应行下面；
 * 提供 `onComment` 时，鼠标移到行上可以在该行发表评论。
 */
export interface DiffAnnotations {
  threads: Map<string, ReactNode>;
  onComment?: (diff: FileDiff, line: DiffLine, body: string) => Promise<void>;
}

export function DiffList({ diffs, annotations }: { diffs: FileDiff[]; annotations?: DiffAnnotations }) {
  const idPrefix = useId();
  const [nowrap, setNowrap] = useState(false);
  const parsed = useMemo(() => diffs.map((d) => parseDiff(d.diff)), [diffs]);
  const [openMap, setOpenMap] = useState<Record<number, boolean>>(() => {
    const initial: Record<number, boolean> = {};
    diffs.forEach((d, i) => {
      const hasThreads = !!annotations?.threads && [...annotations.threads.keys()].some((k) => k.startsWith(`${d.newPath}\n`));
      initial[i] = parsed[i].length <= COLLAPSE_ROWS || hasThreads;
    });
    return initial;
  });

  useEffect(() => {
    setOpenMap(() => {
      const next: Record<number, boolean> = {};
      diffs.forEach((d, i) => {
        const hasThreads = !!annotations?.threads && [...annotations.threads.keys()].some((k) => k.startsWith(`${d.newPath}\n`));
        next[i] = parsed[i].length <= COLLAPSE_ROWS || hasThreads;
      });
      return next;
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [diffs]);

  const allExpanded = diffs.length > 0 && diffs.every((_, i) => openMap[i] !== false);
  const toggleAll = () => {
    const target = !allExpanded;
    const next: Record<number, boolean> = {};
    diffs.forEach((_, i) => {
      next[i] = target;
    });
    setOpenMap(next);
  };

  const jumpToFile = (index: number) => {
    setOpenMap((prev) => ({ ...prev, [index]: true }));
    requestAnimationFrame(() => {
      document.getElementById(`${idPrefix}-diff-${index}`)?.scrollIntoView({ behavior: "smooth", block: "start" });
    });
  };

  return (
    <div className="diff-list">
      <div className="diff-toolbar">
        <span className="muted small">共 {diffs.length} 个文件</span>
        <span className="spacer" />
        <button type="button" className={`btn subtle small-btn${nowrap ? " active" : ""}`} aria-pressed={nowrap} onClick={() => setNowrap((v) => !v)}>
          <WrapText size={13} />
          {nowrap ? "横向滚动" : "自动换行"}
        </button>
        {diffs.length > 1 && (
          <button type="button" className="btn subtle small-btn" onClick={toggleAll}>
            {allExpanded ? <ChevronsDownUp size={13} /> : <ChevronsUpDown size={13} />}
            {allExpanded ? "全部折叠" : "全部展开"}
          </button>
        )}
      </div>
      <ul className="diff-files">
        {diffs.map((d, i) => (
          <li key={i}>
            <button type="button" className="diff-file-jump" onClick={() => jumpToFile(i)}>
              <FileBadge diff={d} />
              <span className="ellipsis">{d.newPath}</span>
            </button>
          </li>
        ))}
      </ul>
      {diffs.map((d, i) => (
        <FileDiffView
          key={i}
          id={`${idPrefix}-diff-${i}`}
          diff={d}
          rows={parsed[i]}
          open={openMap[i] !== false}
          nowrap={nowrap}
          onToggle={() => setOpenMap((prev) => ({ ...prev, [i]: !(prev[i] !== false) }))}
          annotations={annotations}
        />
      ))}
    </div>
  );
}

function FileBadge({ diff }: { diff: FileDiff }) {
  if (diff.newFile) return <span className="badge add">新增</span>;
  if (diff.deletedFile) return <span className="badge del">删除</span>;
  if (diff.renamedFile) return <span className="badge">重命名</span>;
  return <span className="badge">修改</span>;
}

function FileDiffView({ id, diff, rows, open, nowrap, onToggle, annotations }: { id: string; diff: FileDiff; rows: DiffRow[]; open: boolean; nowrap: boolean; onToggle: () => void; annotations?: DiffAnnotations }) {
  const threads = annotations?.threads;
  const hasThreads = useMemo(() => !!threads && [...threads.keys()].some((k) => k.startsWith(`${diff.newPath}\n`)), [threads, diff.newPath]);
  const [composing, setComposing] = useState<number | null>(null);
  const onComment = annotations?.onComment;
  const added = rows.filter((r) => r.kind === "add").length;
  const removed = rows.filter((r) => r.kind === "del").length;

  return (
    <div className="file-diff" id={id}>
      <button type="button" className="file-diff-header" aria-expanded={open} onClick={onToggle}>
        {open ? <ChevronDown size={15} /> : <ChevronRight size={15} />}
        <FileBadge diff={diff} />
        <span className="ellipsis">{diff.renamedFile ? `${diff.oldPath} → ${diff.newPath}` : diff.newPath}</span>
        <span className="spacer" />
        {hasThreads && <MessageSquarePlus size={14} className="muted" aria-label="包含行内评论" />}
        <span className="diff-stat add">+{added}</span>
        <span className="diff-stat del">−{removed}</span>
      </button>
      {open &&
        (rows.length === 0 ? (
          <p className="muted small diff-empty">没有可显示的文本改动（可能是二进制文件或改动过大）。</p>
        ) : (
          <div className="diff-table-wrap">
            <table className={`diff-table${nowrap ? " nowrap-diff" : ""}`}>
              <tbody>
                {rows.map((r, i) => {
                  const key = rowKey(diff.newPath, r);
                  const thread = key ? threads?.get(key) : undefined;
                  return (
                    <Fragment key={i}>
                      <tr className={r.kind}>
                        <td className="ln">{r.oldNo ?? ""}</td>
                        <td className={`ln${onComment ? " ln-commentable" : ""}`}>
                          {r.newNo ?? ""}
                          {onComment && key && (
                            <button
                              type="button"
                              className="line-comment"
                              title="评论这一行"
                              aria-label={`评论 ${diff.newPath} 第 ${r.newNo ?? r.oldNo} 行`}
                              onClick={() => setComposing(composing === i ? null : i)}
                            >
                              <MessageSquarePlus size={12} />
                            </button>
                          )}
                        </td>
                        <td className="mark">{r.kind === "add" ? "+" : r.kind === "del" ? "−" : ""}</td>
                        <td className="src">{r.text}</td>
                      </tr>
                      {thread && (
                        <tr className="diff-thread">
                          <td colSpan={4}>{thread}</td>
                        </tr>
                      )}
                      {composing === i && onComment && (
                        <tr className="diff-thread">
                          <td colSpan={4}>
                            <CommentBox
                              placeholder={`评论第 ${r.newNo ?? r.oldNo} 行（⌘↵ 发送，Esc 取消）`}
                              onCancel={() => setComposing(null)}
                              onSubmit={async (body) => {
                                await onComment(diff, { oldLine: r.kind === "add" ? null : r.oldNo, newLine: r.kind === "del" ? null : r.newNo }, body);
                                setComposing(null);
                              }}
                            />
                          </td>
                        </tr>
                      )}
                    </Fragment>
                  );
                })}
              </tbody>
            </table>
          </div>
        ))}
    </div>
  );
}
