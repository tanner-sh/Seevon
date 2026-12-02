import { Fragment, useEffect, useState } from "react";
import { api, JIRA_INDEX_EVENT, type IndexStatus } from "../../api";

/** 本机问题库的状态，同步过程中随进度更新。 */
export function useIndexStatus(): IndexStatus | null {
  const [status, setStatus] = useState<IndexStatus | null>(null);
  useEffect(() => {
    let alive = true;
    const refresh = () => api.jiraIndexStatus().then((s) => alive && setStatus(s), () => {});
    refresh();
    // 同步时每页都会发事件，合并成每秒最多刷新一次
    let timer: number | null = null;
    const unsubscribe = api.subscribe(JIRA_INDEX_EVENT, () => {
      if (timer === null) {
        timer = window.setTimeout(() => {
          timer = null;
          refresh();
        }, 1000);
      }
    });
    return () => {
      alive = false;
      if (timer !== null) window.clearTimeout(timer);
      unsubscribe();
    };
  }, []);
  return status;
}

/** 高亮文字中的关键词（空格分隔，不区分大小写）。 */
export function Highlight({ text, query }: { text: string; query: string }) {
  const terms = query
    .split(/\s+/)
    .filter(Boolean)
    .map((t) => t.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"));
  if (terms.length === 0) return <>{text}</>;
  const parts = text.split(new RegExp(`(${terms.join("|")})`, "gi"));
  return (
    <>
      {parts.map((part, i) => (i % 2 === 1 ? <mark key={i}>{part}</mark> : <Fragment key={i}>{part}</Fragment>))}
    </>
  );
}
