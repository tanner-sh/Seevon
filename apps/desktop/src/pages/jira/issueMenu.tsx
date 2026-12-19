// Jira 问题的右键菜单：问题列表、首页“我的问题”等共用。
import { useState } from "react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { ArrowRightLeft, BookOpen, CheckSquare, CircleDot, Copy, ExternalLink, Flag, Link, NotepadText, Sparkles, UserRound, Zap } from "lucide-react";
import { detailWindowMenuItem } from "../../components/DetailWindowActions";
import { api, errorMessage, type IssueDetail, type IssueSummary, type Transition, type UserRef } from "../../api";
import { ExternalWriteError, Modal, SysImg } from "../../components/common";
import type { MenuInput } from "../../components/ContextMenu";
import { guarded, toast } from "../../components/Toast";
import { copyText } from "../../lib/clipboard";
import { useExternalMutation } from "../../lib/useExternalMutation";
import { useTemplates, type JiraTemplate } from "../../lib/templates";
import { useNav } from "../../state/nav";
import { useSettings } from "../../state/settings";
import { DelegateTaskGate, type DelegateSeed } from "../../components/DelegateTaskGate";
import { htmlToMarkdown } from "../workspace/editor/convert";
import { addIssueTodo, createIssueNote } from "../workspace/issueActions";
import { issueToPage } from "../workspace/kbImport";
import { AssigneePicker } from "./fieldForm";
import { projectKeyOf } from "./jql";
import { TransitionDialog } from "./TransitionDialog";

/** 由 Jira 问题构造“交给 Seevon 执行”委托预填信息（PRD §5.1）。 */
export function buildIssueDelegateSeed(
  issue: { key: string; summary: string; descriptionHtml?: string | null },
  jiraBase: string,
): DelegateSeed {
  const desc = issue.descriptionHtml ? htmlToMarkdown(issue.descriptionHtml, jiraBase).trim() : "";
  return {
    title: `${issue.key} ${issue.summary}`,
    objective: desc ? `${issue.key}: ${issue.summary}\n\n${desc}` : `${issue.key}: ${issue.summary}`,
    source: { kind: "jira", refId: issue.key, refTitle: issue.summary },
    contextRefs: [`jira:${issue.key}`],
  };
}

/** 菜单针对的问题：完整的列表项，或只知道问题键（和概要）时按需查询其余字段。 */
export type IssueTarget = IssueSummary | { key: string; summary?: string };

export interface IssueMenuOptions {
  /** 当前界面可以直接查看此问题，无需在菜单中重复提供入口。 */
  hideOpen?: boolean;
  standalone?: boolean;
  /** 流转、分配、改优先级成功后调用（覆盖 useIssueMenu 的 onUpdated） */
  onUpdated?: (issue: IssueDetail) => void;
}

const isSummary = (issue: IssueTarget): issue is IssueSummary => "assigneeName" in issue && "priority" in issue;

/** 按问题键查询列表项需要的字段。 */
export async function fetchIssueSummary(key: string): Promise<IssueSummary> {
  const issue = (await api.jiraSearch(`key = ${key}`, 0, 1)).issues[0];
  if (!issue) throw new Error(`找不到问题 ${key}（可能没有权限）`);
  return issue;
}

/**
 * 问题菜单及其需要的对话框（填写字段的流转、分配给其他人）。
 * 问题列表、首页、问题详情、Wiki 和笔记中的问题链接等处共用，保证同一个问题在哪里右键都是同一份菜单。
 * `onUpdated` 在流转、分配、改优先级成功后调用，用于刷新列表。
 */
export function useIssueMenu(onUpdated?: (issue: IssueDetail) => void) {
  const { baseUrl, intelligenceEnabled } = useSettings();
  const { navigate } = useNav();
  type Done = ((issue: IssueDetail) => void) | undefined;
  const [transition, setTransition] = useState<{ issue: IssueSummary; transition: Transition; template?: JiraTemplate; done: Done } | null>(null);
  const templates = useTemplates();
  const [assigning, setAssigning] = useState<{ issue: IssueSummary; done: Done } | null>(null);
  const [delegating, setDelegating] = useState<DelegateSeed | null>(null);
  const jiraBase = baseUrl("jira");

  const updated = (done: Done, detail: IssueDetail, message: string) => {
    (done ?? onUpdated)?.(detail);
    toast(message);
  };

  const menuFor = (target: IssueTarget | string, options: IssueMenuOptions = {}): MenuInput[] => {
    const brief = typeof target === "string" ? { key: target } : target;
    const key = brief.key;
    const done = options.onUpdated;
    let pending: Promise<IssueSummary> | null = isSummary(brief) ? Promise.resolve(brief) : null;
    const full = () => (pending ??= fetchIssueSummary(key));
    const summary = async () => brief.summary ?? (await full()).summary;
    const url = `${jiraBase}/browse/${key}`;
    const copy = (text: () => string | Promise<string>) =>
      guarded(async () => {
        await copyText(await text());
        toast("已复制");
      });
    return [
      !options.hideOpen && { label: `打开 ${key}`, icon: <CircleDot size={14} />, onSelect: () => navigate({ page: "jira", issueKey: key }) },
      !options.standalone && detailWindowMenuItem({ kind: "jira", key }),
      !options.standalone && "separator",
      {
        label: "流转",
        icon: <ArrowRightLeft size={14} />,
        loadChildren: async () => {
          const [available, issue] = await Promise.all([api.jiraTransitions(key), full()]);
          // 流转模板打开预先填好的对话框，确认后提交
          const usable = templates.flatMap((tpl) => {
            const t = tpl.kind === "transition" && available.find((x) => x.name === tpl.transition);
            return t ? [{ tpl, t }] : [];
          });
          return [
            ...available.map((t) => ({
              // 需要填写字段的流转打开对话框；其余再点一次确认后直接执行，避免误点
              label: t.fields.length > 0 ? `${t.name}…` : t.name,
              confirm: t.fields.length > 0 ? undefined : `再点一次确认「${t.name}」`,
              onSelect: t.fields.length > 0 ? () => setTransition({ issue, transition: t, done }) : guarded(async () => updated(done, await api.jiraTransition(key, t.id, {}, null), `${key} 已流转到「${t.to.name}」`)),
            })),
            usable.length > 0 && "separator",
            ...usable.map(({ tpl, t }) => ({ label: `${tpl.name}…`, icon: <Zap size={14} />, onSelect: () => setTransition({ issue, transition: t, template: tpl, done }) })),
          ];
        },
      },
      {
        label: "分配",
        icon: <UserRound size={14} />,
        loadChildren: async () => {
          const [me, issue] = await Promise.all([api.jiraMe(), full()]);
          return [
            { label: "分配给我", disabled: issue.assigneeName === me, onSelect: guarded(async () => updated(done, await api.jiraAssign(key, me), `${key} 已分配给你`)) },
            { label: "分配给…", onSelect: () => setAssigning({ issue, done }) },
            "separator",
            { label: "取消分配", disabled: !issue.assigneeName, onSelect: guarded(async () => updated(done, await api.jiraAssign(key, null), `${key} 已取消分配`)) },
          ];
        },
      },
      {
        label: "优先级",
        icon: <Flag size={14} />,
        loadChildren: async () => {
          const [list, issue] = await Promise.all([api.jiraPriorities(), full()]);
          return list.map((p) => ({
            label: p.name,
            checked: issue.priority?.name === p.name,
            icon: <SysImg service="jira" src={p.iconUrl} className="icon16" />,
            onSelect: issue.priority?.name === p.name ? undefined : guarded(async () => updated(done, await api.jiraSetPriority(key, p.id), `${key} 优先级已改为「${p.name}」`)),
          }));
        },
      },
      "separator",
      { label: "复制问题键", icon: <Copy size={14} />, onSelect: copy(() => key) },
      { label: "复制问题键和概要", onSelect: copy(async () => `${key} ${await summary()}`) },
      { label: "复制链接", icon: <Link size={14} />, onSelect: copy(() => url) },
      { label: "复制为 Markdown 链接", onSelect: copy(async () => `[${key} ${await summary()}](${url})`) },
      "separator",
      {
        label: "添加待办",
        icon: <CheckSquare size={14} />,
        onSelect: guarded(async () => {
          await addIssueTodo({ key, summary: await summary() });
          toast(`已为 ${key} 添加待办`);
        }),
      },
      { label: "写笔记", icon: <NotepadText size={14} />, onSelect: guarded(async () => navigate({ page: "notes", docId: (await createIssueNote({ key, summary: await summary() })).id })) },
      { label: "沉淀到知识库", icon: <BookOpen size={14} />, onSelect: guarded(async () => navigate({ page: "kb", docId: (await issueToPage(key, jiraBase)).id })) },
      intelligenceEnabled && {
        label: "交给 Seevon 执行",
        icon: <Sparkles size={14} />,
        onSelect: guarded(async () => {
          const detail = await api.jiraIssue(key).catch(async () => ({
            key,
            summary: await summary(),
            descriptionHtml: null,
          }));
          setDelegating(buildIssueDelegateSeed(detail, jiraBase));
        }),
      },
      "separator",
      { label: "在浏览器中打开", icon: <ExternalLink size={14} />, onSelect: guarded(() => openUrl(url)) },
    ];
  };

  const dialogs = (
    <>
      {transition && (
        <TransitionDialog
          issueKey={transition.issue.key}
          projectKey={projectKeyOf(transition.issue.key)}
          transition={transition.transition}
          issue={transition.issue}
          template={transition.template}
          onClose={() => setTransition(null)}
          onDone={(detail) => {
            setTransition(null);
            updated(transition.done, detail, `${detail.key} 已流转到「${detail.status.name}」`);
          }}
        />
      )}
      {assigning && (
        <AssignDialog
          issue={assigning.issue}
          onClose={() => setAssigning(null)}
          onDone={(detail) => {
            setAssigning(null);
            updated(assigning.done, detail, `${detail.key} 已分配给 ${detail.assignee ?? "未分配"}`);
          }}
        />
      )}
      {intelligenceEnabled && delegating && <DelegateTaskGate seed={delegating} onClose={() => setDelegating(null)} />}
    </>
  );

  return { menuFor, dialogs };
}

/** 把问题分配给某个可分配的用户。 */
export function AssignDialog({ issue, onClose, onDone }: { issue: { key: string; assignee: string | null }; onClose: () => void; onDone: (issue: IssueDetail) => void }) {
  const [user, setUser] = useState<UserRef | null>(null);
  const mutation = useExternalMutation();
  const assign = async () => {
    if (!user) return;
    const updated = await mutation.run(() => api.jiraAssign(issue.key, user.name || null));
    if (updated) onDone(updated);
  };
  const verifyAssignee = async () => {
    try {
      const detail = await api.jiraIssue(issue.key);
      toast(`已核对：${detail.key} 当前经办人为 ${detail.assignee ?? "未分配"}`);
      onDone(detail);
    } catch (e) {
      toast(`核对失败：${errorMessage(e)}`, true);
    }
  };
  return (
    <Modal
      title={`分配 ${issue.key}`}
      dirty={Boolean(user)}
      busy={mutation.busy}
      onClose={onClose}
      footer={
        <>
          <button type="button" className="btn" disabled={mutation.busy} onClick={onClose}>
            取消
          </button>
          <button type="button" className="btn primary" disabled={!user || mutation.busy} onClick={() => void assign()}>
            {mutation.busy ? "分配中…" : "分配"}
          </button>
        </>
      }
    >
      <p className="muted small">当前经办人：{issue.assignee ?? "未分配"}</p>
      <div className="form-field">
        <span>分配给</span>
        <AssigneePicker issueKey={issue.key} selected={user} onChange={(next) => { mutation.clearError(); setUser(next); }} />
      </div>
      {mutation.error && <ExternalWriteError message={mutation.error} ambiguous={mutation.ambiguous} onVerify={() => void verifyAssignee()} verifyLabel="核对经办人" />}
    </Modal>
  );
}
