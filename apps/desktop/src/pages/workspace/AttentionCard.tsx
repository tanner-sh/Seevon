import { useCallback, useEffect, useState } from "react";
import {
  BookText,
  CalendarDays,
  Check,
  CheckCircle2,
  CheckSquare,
  ChevronDown,
  CircleDot,
  Clock3,
  GitPullRequest,
  RefreshCw,
  Sparkles,
} from "lucide-react";
import { api, errorMessage, type AttentionItem, type Todo } from "../../api";
import { Skeleton } from "../../components/common";
import { useContextMenu, type MenuInput } from "../../components/ContextMenu";
import { formatTime } from "../../lib/format";
import {
  attentionTarget,
  attentionToTodo,
  markAttentionActivityRead,
  refreshAttention,
  useAttention,
} from "../../lib/attention";
import { addDays, today, useWorkspaceRefresh } from "../../lib/workspace";
import { useNav } from "../../state/nav";

/**
 * 今天页“需要关注”卡片（PRD §4.2 / WS-02）：
 * 完全由真实业务对象（自主任务待审批/待澄清/失败、逾期待办、未读动态、到期 Jira、待审 MR）实时派生，
 * 不维护独立 Inbox 数据表；点击直接进入原对象。
 */
export function AttentionCard() {
  const { navigate } = useNav();
  const view = useAttention();
  const contextMenu = useContextMenu();
  const [todos, setTodos] = useState<Todo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const day = today();

  const refresh = useCallback(async () => {
    setLoading(true);
    try {
      await refreshAttention();
      setError(null);
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setLoading(false);
    }
  }, []);

  const loadTodos = useCallback(() => {
    api.wsTodos().then(setTodos, () => setTodos([]));
  }, []);

  useEffect(() => {
    void refresh();
    loadTodos();
  }, [refresh, loadTodos]);
  useWorkspaceRefresh(loadTodos);

  const run = (task: () => Promise<unknown>) =>
    void task().catch((e) => {
      setError(errorMessage(e));
      void refreshAttention().catch(() => {});
    });

  const open = (item: AttentionItem) => {
    const target = attentionTarget(item);
    if (target) navigate(target);
  };

  const toTodo = (item: AttentionItem, due: string | null) =>
    run(() => attentionToTodo(item, due, todos ?? []).then(loadTodos));

  const moreMenu = (item: AttentionItem): MenuInput[] => [
    item.source !== "task" && item.source !== "todo" && {
      label: "转为待办：今天",
      icon: <CalendarDays size={14} />,
      onSelect: () => toTodo(item, day),
    },
    item.source !== "task" && item.source !== "todo" && {
      label: "转为待办：明天",
      icon: <CalendarDays size={14} />,
      onSelect: () => toTodo(item, addDays(day, 1)),
    },
    item.source !== "task" && item.source !== "todo" && {
      label: "转为待办：不设日期",
      icon: <CheckSquare size={14} />,
      onSelect: () => toTodo(item, null),
    },
    item.activityIds.length > 0 && "separator",
    item.activityIds.length > 0 && {
      label: "标记源动态已读",
      icon: <Check size={14} />,
      onSelect: () => run(() => markAttentionActivityRead(item)),
    },
  ];

  const items = view?.items ?? [];

  if (view && items.length === 0 && view.notes.length === 0 && !error) {
    return (
      <div className="attention-calm wide-card" title="待审批或待澄清的自主任务、逾期待办及企业系统待办提醒会实时出现在这里">
        <CheckCircle2 size={15} />
        当前没有需要立即关注的事项
        <button className="btn subtle icon" title="刷新" onClick={refresh} disabled={loading}>
          <RefreshCw size={13} className={loading ? "spin" : ""} />
        </button>
      </div>
    );
  }

  return (
    <div className="card home-card wide-card attention">
      <div className="card-title">
        <h2>
          需要关注 {items.length > 0 && <span className="count">{items.length}</span>}
        </h2>
        <button className="btn subtle icon" title="刷新" onClick={refresh} disabled={loading}>
          <RefreshCw size={14} className={loading ? "spin" : ""} />
        </button>
      </div>
      {error && <p className="notice error small">{error}</p>}
      {view?.notes.map((n) => (
        <p key={n} className="notice warn small">
          {n}
        </p>
      ))}
      {!view && !error && <Skeleton lines={3} />}
      {items.length > 0 && (
        <ul className="attention-list">
          {items.map((item) => (
            <li
              key={item.id}
              className={`attention-row${contextMenu.target === item.id ? " menu-target" : ""}`}
              onContextMenu={(e) => contextMenu.open(e, moreMenu(item), item.id)}
            >
              <ItemIcon item={item} />
              <div className="attention-text">
                <button className="link-plain ellipsis attention-title" onClick={() => open(item)}>
                  {item.title || "无标题"}
                </button>
                {item.reason && <span className="muted small ellipsis">{item.reason}</span>}
              </div>
              {item.at > 0 && <span className="muted small nowrap">{formatTime(new Date(item.at).toISOString())}</span>}
              <span className="row-actions">
                {item.source === "task" || item.source === "todo" ? (
                  <button className="btn small-btn" onClick={() => open(item)}>
                    去处理
                  </button>
                ) : (
                  <>
                    <button className="btn small-btn" title="转为今天的待办" onClick={() => toTodo(item, day)}>
                      今天
                    </button>
                    {item.activityIds.length > 0 && (
                      <button className="btn subtle icon" title="标记源动态已读" onClick={() => run(() => markAttentionActivityRead(item))}>
                        <Check size={15} />
                      </button>
                    )}
                    <button className="btn subtle icon" title="更多" onClick={(e) => contextMenu.open(e, moreMenu(item), item.id)}>
                      <ChevronDown size={14} />
                    </button>
                  </>
                )}
              </span>
            </li>
          ))}
        </ul>
      )}
      {contextMenu.menu}
    </div>
  );
}

function ItemIcon({ item }: { item: AttentionItem }) {
  const Icon =
    item.source === "task"
      ? Sparkles
      : item.source === "todo"
        ? CheckSquare
        : item.source === "due"
          ? Clock3
          : item.source === "mr"
            ? GitPullRequest
            : item.system === "wiki"
              ? BookText
              : CircleDot;
  return (
    <span className={`attention-icon source-${item.source}`}>
      <Icon size={14} />
    </span>
  );
}
