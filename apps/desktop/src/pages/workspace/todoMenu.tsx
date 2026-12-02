// 待办的右键菜单：待办页和首页“今天的待办”共用。
import { CalendarDays, Check, CircleDot, Copy, ExternalLink, Flag, GitPullRequest, RotateCcw, Sparkles, Trash2 } from "lucide-react";
import { api, type Todo, type TodoInput } from "../../api";
import type { MenuEntry } from "../../components/ContextMenu";
import { guarded, toast } from "../../components/Toast";
import { copyText } from "../../lib/clipboard";
import { addDays, nextMonday, today, workspaceChanged } from "../../lib/workspace";
import type { NavTarget } from "../../state/nav";

/** 由“分配给我的 Jira 问题”自动生成的待办；删除后同步时不会再添加。 */
export const fromJiraSync = (todo: Todo) => todo.id.startsWith("jira-");

export const PRIORITIES = ["无", "低", "中", "高"];

/** 解析 GitLab 引用键（如 `group/project!42` 或 `group/project`）为导航目标。 */
export function gitlabRefTarget(refKey: string): NavTarget {
  const bang = refKey.lastIndexOf("!");
  if (bang > 0) {
    const projectPath = refKey.slice(0, bang);
    const iid = Number(refKey.slice(bang + 1));
    if (projectPath && Number.isInteger(iid) && iid > 0) {
      return { page: "gitlab", projectPath, mrIid: iid };
    }
  }
  return { page: "gitlab", projectPath: refKey };
}

/** 保存时需要提交完整字段。 */
export function todoInput(todo: Todo, patch: Partial<Todo> = {}): TodoInput {
  const next = { ...todo, ...patch };
  return {
    id: next.id,
    title: next.title,
    notes: next.notes,
    markdownNotes: next.markdownNotes,
    done: next.done,
    due: next.due,
    priority: next.priority,
    refSystem: next.refSystem,
    refKey: next.refKey,
    refTitle: next.refTitle,
    remindAt: next.remindAt,
    repeat: next.repeat,
    checklist: next.checklist,
    attachments: next.attachments,
  };
}

interface Options {
  /** 保存成功后的回调（更新列表） */
  onSaved: (todo: Todo) => void;
  onDeleted: (todo: Todo) => void;
  navigate: (target: NavTarget) => void;
  /** 提供时显示“交给 Seevon 执行” */
  onDelegate?: (todo: Todo) => void;
  /** 提供时显示“创建为 Jira 问题” */
  onPromote?: (todo: Todo) => void;
}

export function todoMenu(todo: Todo, { onSaved, onDeleted, navigate, onDelegate, onPromote }: Options): MenuEntry[] {
  const run = guarded;
  const save = (patch: Partial<Todo>) =>
    run(async () => {
      onSaved(await api.wsSaveTodo(todoInput(todo, patch)));
      workspaceChanged();
    });
  const dueOption = (label: string, due: string | null): MenuEntry => ({ label, checked: todo.due === due, onSelect: save({ due }) });

  return [
    {
      label: todo.done ? "标记为未完成" : "标记为完成",
      icon: todo.done ? <RotateCcw size={14} /> : <Check size={14} />,
      onSelect: run(async () => {
        onSaved(await api.wsSetTodoDone(todo.id, !todo.done));
        workspaceChanged();
      }),
    },
    __SEEVON_INTELLIGENCE__ &&
      onDelegate && {
        label: "交给 Seevon 执行",
        icon: <Sparkles size={14} />,
        onSelect: () => onDelegate(todo),
      },
    "separator",
    {
      label: "截止日期",
      icon: <CalendarDays size={14} />,
      children: [dueOption("今天", today()), dueOption("明天", addDays(today(), 1)), dueOption("下周一", nextMonday()), "separator", { label: "清除截止日期", disabled: !todo.due, onSelect: save({ due: null }) }],
    },
    {
      label: "优先级",
      icon: <Flag size={14} />,
      children: [3, 2, 1, 0].map((p) => ({ label: PRIORITIES[p], checked: todo.priority === p, icon: p > 0 ? <Flag size={14} className={`prio-flag prio-${p}`} /> : undefined, onSelect: save({ priority: p }) })),
    },
    "separator",
    todo.refSystem === "jira" && todo.refKey && { label: `打开 ${todo.refKey}`, icon: <ExternalLink size={14} />, onSelect: () => navigate({ page: "jira", issueKey: todo.refKey! }) },
    todo.refSystem === "wiki" && todo.refKey && { label: "打开 Wiki 页面", icon: <ExternalLink size={14} />, onSelect: () => navigate({ page: "wiki", wikiPage: todo.refKey! }) },
    todo.refSystem === "gitlab" && todo.refKey && { label: `打开 ${todo.refKey}`, icon: <GitPullRequest size={14} />, onSelect: () => navigate(gitlabRefTarget(todo.refKey!)) },
    todo.refSystem === "doc" &&
      todo.refKey && {
        label: "打开来源文档",
        icon: <ExternalLink size={14} />,
        onSelect: run(async () => {
          const doc = await api.wsDoc(todo.refKey!);
          if (doc) navigate({ page: doc.kind === "page" ? "kb" : "notes", docId: doc.id });
          else toast("来源文档已被删除", true);
        }),
      },
    !todo.refKey && onPromote && { label: "创建为 Jira 问题", icon: <CircleDot size={14} />, onSelect: () => onPromote(todo) },
    {
      label: "复制标题",
      icon: <Copy size={14} />,
      onSelect: run(async () => {
        await copyText(todo.title);
        toast("已复制");
      }),
    },
    "separator",
    {
      label:
        todo.refSystem === "jira"
          ? "删除待办（不影响 Jira 问题）"
          : todo.refSystem === "gitlab"
            ? "删除待办（不影响合并请求）"
            : todo.source === "wiki"
              ? "删除待办（不影响 Wiki 任务）"
              : "删除",
      icon: <Trash2 size={14} />,
      danger: true,
      confirm: fromJiraSync(todo) ? "再点一次确认（之后不再自动添加）" : "再点一次确认删除",
      onSelect: run(async () => {
        await api.wsDeleteTodo(todo.id);
        onDeleted(todo);
        workspaceChanged();
      }),
    },
  ].filter(Boolean) as MenuEntry[];
}
