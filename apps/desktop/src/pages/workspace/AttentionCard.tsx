import { useToday } from "../../lib/clock";
import { Time } from "../../components/Time";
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
import { Badge, ErrorBox, Skeleton, type SemanticTone } from "../../components/common";
import { useContextMenu, type MenuInput } from "../../components/ContextMenu";
import {
  attentionTarget,
  attentionToTodo,
  markAttentionActivityRead,
  refreshAttention,
  useAttention,
} from "../../lib/attention";
import { addDays, useWorkspaceRefresh } from "../../lib/workspace";
import { useNav } from "../../state/nav";
import { useSettings } from "../../state/settings";

/**
 * 今天页“需要关注”卡片（PRD §4.2 / WS-02）：
 * 完全由真实业务对象（自主任务待审批/待澄清/失败、逾期待办、未读动态、到期 Jira、待审 MR）实时派生，
 * 不维护独立 Inbox 数据表；点击直接进入原对象。
 */
export function AttentionCard() {
  const { navigate } = useNav();
  const { intelligenceEnabled } = useSettings();
  const view = useAttention();
  const contextMenu = useContextMenu();
  const [todos, setTodos] = useState<Todo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const day = useToday();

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

  const items = (view?.items ?? []).filter((item) => intelligenceEnabled || item.source !== "task");

  // 没有需要关注的事项时不占卡片位置，由今天页页眉的状态标签提示（见 AttentionCalm）
  if (view && items.length === 0 && view.notes.length === 0 && !error) return null;

  return (
    <div className="card home-card wide-card attention">
      <div className="card-title">
        <h2>
          需要关注 {items.length > 0 && <span className="count">{items.length}</span>}
        </h2>
        <button type="button" className="btn subtle icon" title="刷新" aria-label="刷新需要关注列表" onClick={() => void refresh()} disabled={loading}>
          <RefreshCw size={14} className={loading ? "spin" : ""} />
        </button>
      </div>
      {error && <ErrorBox message={error} onRetry={() => void refresh()} compact />}
      {view?.notes.map((n) => (
        <p key={n} className="notice warn small">
          {n}
        </p>
      ))}
      {!view && !error && <Skeleton lines={3} />}
      {items.length > 0 && (
        <ul className="attention-list">
          {items.map((item) => {
            const sourceMeta = sourceBadge(item);
            return (
              <li
                key={item.id}
                className={`attention-row${contextMenu.target === item.id ? " menu-target" : ""}`}
                onContextMenu={(e) => contextMenu.open(e, moreMenu(item), item.id)}
              >
                <ItemIcon item={item} />
                <div className="attention-text">
                  <div className="attention-title-row">
                    <Badge tone={sourceMeta.tone} size="sm" className="attention-source">
                      {sourceMeta.label}
                    </Badge>
                    <button type="button" className="link-plain ellipsis attention-title" onClick={() => open(item)}>
                      {item.title || "无标题"}
                    </button>
                  </div>
                  {item.reason && <span className="muted small ellipsis">{item.reason}</span>}
                </div>
                {item.at > 0 && <span className="muted small nowrap"><Time value={item.at} /></span>}
                <span className="row-actions">
                  {item.source === "task" || item.source === "todo" ? (
                    <button type="button" className="btn small-btn" onClick={() => open(item)}>
                      去处理
                    </button>
                  ) : (
                    <>
                      <button type="button" className="btn small-btn" title="转为今天的待办" onClick={() => toTodo(item, day)}>
                        今天
                      </button>
                      {item.activityIds.length > 0 && (
                        <button
                          type="button"
                          className="btn subtle icon"
                          title="标记源动态已读"
                          aria-label={`标记「${item.title || "无标题"}」源动态已读`}
                          onClick={() => run(() => markAttentionActivityRead(item))}
                        >
                          <Check size={15} />
                        </button>
                      )}
                      <button
                        type="button"
                        className="btn subtle icon"
                        title="更多操作"
                        aria-label={`「${item.title || "无标题"}」更多操作`}
                        onClick={(e) => contextMenu.open(e, moreMenu(item), item.id)}
                      >
                        <ChevronDown size={14} />
                      </button>
                    </>
                  )}
                </span>
              </li>
            );
          })}
        </ul>
      )}
      {contextMenu.menu}
    </div>
  );
}

/** 今天页页眉的状态标签：没有需要关注的事项时显示，点击刷新。有事项、出错或尚未加载时不显示。 */
export function AttentionCalm() {
  const { intelligenceEnabled } = useSettings();
  const view = useAttention();
  const [loading, setLoading] = useState(false);
  const items = view ? view.items.filter((item) => intelligenceEnabled || item.source !== "task") : [];
  if (!view || items.length > 0 || view.notes.length > 0) return null;
  const refresh = async () => {
    setLoading(true);
    try {
      await refreshAttention();
    } catch {
      // 刷新失败时由“需要关注”卡片显示错误
    } finally {
      setLoading(false);
    }
  };
  return (
    <button
      type="button"
      className="calm-pill"
      onClick={() => void refresh()}
      disabled={loading}
      title={
        intelligenceEnabled
          ? "待审批或待澄清的自主任务、逾期待办和企业系统提醒会实时出现在这里。点击刷新"
          : "逾期待办和企业系统提醒会实时出现在这里。点击刷新"
      }
    >
      {loading ? <RefreshCw size={12} className="spin" /> : <CheckCircle2 size={12} />}
      没有需要关注的事项
    </button>
  );
}

function sourceBadge(item: AttentionItem): { label: string; tone: SemanticTone } {
  if (item.source === "task") return { label: "任务", tone: "accent" };
  if (item.source === "todo") return { label: "待办", tone: "warn" };
  if (item.source === "due") return { label: "到期", tone: "error" };
  if (item.source === "mr") return { label: "待审 MR", tone: "warn" };
  if (item.system === "wiki") return { label: "Wiki", tone: "info" };
  return { label: "动态", tone: "info" };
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
