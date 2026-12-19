import { mergeIssuePage } from "../../lib/paging";
import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { GitBranch, Layers, Link2, Plus, X } from "lucide-react";
import { api, errorMessage, type EpicIssues, type IssueChoice, type IssueDetail, type IssueRef, type IssueSummary, type LinkType } from "../../api";
import { Avatar, ErrorBox, ExternalWriteError, Skeleton, StatusPill, SysImg } from "../../components/common";
import { useMenus } from "../../components/MenuHost";
import { toast } from "../../components/Toast";
import { useJiraIssueChange } from "../../lib/jiraChanges";
import { useExternalMutation } from "../../lib/useExternalMutation";
import { useNav } from "../../state/nav";
import { Picker } from "./fieldForm";

const EPIC_PAGE_SIZE = 100;

/** 在工作台内打开另一个问题。 */
function IssueRow({ issue, prefix, meta, actions }: { issue: IssueRef | IssueSummary; prefix?: string; meta?: ReactNode; actions?: ReactNode }) {
  const { navigate } = useNav();
  const menus = useMenus();
  return (
    <li className={menus.target === issue.key ? "menu-target" : undefined} onContextMenu={(e) => menus.open(e, menus.issue(issue), issue.key)}>
      {prefix && <span className="muted nowrap">{prefix}</span>}
      <SysImg service="jira" src={issue.issueType?.iconUrl} className="icon16" alt={issue.issueType?.name} />
      <button className="link nowrap" onClick={() => navigate({ page: "jira", issueKey: issue.key })}>
        {issue.key}
      </button>
      <span className="ellipsis grow" title={issue.summary}>{issue.summary}</span>
      {meta}
      {issue.status && <StatusPill status={issue.status} />}
      {actions}
    </li>
  );
}

/** Epic 详情中的「Epic 中的问题」区块：列出通过 Epic 链接归属到此 Epic 下的所有问题。 */
export function EpicIssuesList({ issueKey }: { issueKey: string }) {
  const { navigate } = useNav();
  const [result, setResult] = useState<EpicIssues | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loadingMore, setLoadingMore] = useState(false);

  const generation = useRef(0);
  const [offset, setOffset] = useState(0);
  const load = useCallback(async () => {
    const current = ++generation.current;
    setError(null);
    setResult(null);
    setLoadingMore(false);
    setOffset(0);
    try {
      const page = await api.jiraEpicIssues(issueKey, 0, EPIC_PAGE_SIZE);
      if (current !== generation.current) return;
      setResult(page);
      setOffset(page.issues.length);
      if (!page.issues.length && page.total > 0) setError("未收到关联问题，请刷新重试");
    } catch (e) {
      if (current === generation.current) setError(errorMessage(e));
    }
  }, [issueKey]);

  useEffect(() => {
    void load();
    return () => { generation.current++; };
  }, [load]);

  useJiraIssueChange((updated) => {
    setResult((cur) => {
      if (!cur || !cur.issues.some((i) => i.key === updated.key)) return cur;
      return {
        ...cur,
        issues: cur.issues.map((i) => (i.key === updated.key ? { ...i, ...updated } : i)),
      };
    });
  });

  const loadMore = async () => {
    if (!result || loadingMore) return;
    const current = generation.current;
    setLoadingMore(true);
    try {
      const next = await api.jiraEpicIssues(issueKey, offset, EPIC_PAGE_SIZE);
      if (current !== generation.current) return;
      const end = offset + next.issues.length;
      const merged = mergeIssuePage(result.issues, next.issues);
      if (merged.length === result.issues.length || (end >= next.total && merged.length < next.total)) {
        setError("关联问题列表已变化，请刷新后重试");
      }
      setOffset(end);
      setResult(cur => cur && { ...cur, total: next.total, issues: mergeIssuePage(cur.issues, next.issues) });
    } catch (e) {
      if (current === generation.current) setError(errorMessage(e));
    } finally {
      if (current === generation.current) setLoadingMore(false);
    }
  };

  const done = (result?.issues ?? []).filter((i) => i.status.category === "done").length;

  return (
    <section className="block" id="issue-epic">
      <div className="block-title">
        <h2>
          <Layers size={16} className="muted" />
          Epic 中的问题
          {result && result.total > 0 && (
            <span className="count">
              {result.issues.length >= result.total ? `${done}/${result.total}` : result.total}
            </span>
          )}
        </h2>
        {result && result.total > 0 && (
          <button className="btn subtle small-btn" onClick={() => navigate({ page: "jira", jql: result.jql })}>
            在列表中查看
          </button>
        )}
      </div>
      {error && <ErrorBox message={error} onRetry={() => void load()} />}
      {!result && !error && <Skeleton lines={3} />}
      {result && result.issues.length === 0 && <p className="muted small">暂无关联问题</p>}
      {result && result.issues.length > 0 && (
        <>
          <ul className="links">
            {result.issues.map((item) => (
              <IssueRow
                key={item.key}
                issue={item}
                meta={
                  item.assignee && (
                    <span className="similar-person nowrap" title={`经办人：${item.assignee}`}>
                      <Avatar name={item.assignee} size={18} />
                      {item.assignee}
                    </span>
                  )
                }
              />
            ))}
          </ul>
          {!error && result.total > offset && (
            <div>
              <button className="btn subtle small-btn" disabled={loadingMore} onClick={() => void loadMore()}>
                {loadingMore ? "加载中…" : `加载更多（还有 ${result.total - result.issues.length} 条）`}
              </button>
            </div>
          )}
        </>
      )}
    </section>
  );
}

export function Subtasks({ issue, onCreate }: { issue: IssueDetail; onCreate: () => void }) {
  // 子任务下不能再建子任务
  if (issue.parent && issue.subtasks.length === 0) return null;
  const done = issue.subtasks.filter((s) => s.status?.category === "done").length;
  return (
    <section className="block">
      <div className="block-title">
        <h2>
          <GitBranch size={16} className="muted" />
          子任务 {issue.subtasks.length > 0 && <span className="count">{done}/{issue.subtasks.length}</span>}
        </h2>
        {!issue.parent && (
          <button className="btn" onClick={onCreate}>
            <Plus size={14} />
            新建子任务
          </button>
        )}
      </div>
      {issue.subtasks.length > 0 ? (
        <ul className="links">
          {issue.subtasks.map((s) => (
            <IssueRow key={s.key} issue={s} />
          ))}
        </ul>
      ) : (
        <p className="muted small">暂无子任务</p>
      )}
    </section>
  );
}

/** 链接关系：每种链接类型按方向拆成两种可选的关系。 */
interface Relation {
  id: string;
  typeId: string;
  outward: boolean;
  label: string;
}

export function Links({ issue, onChanged }: { issue: IssueDetail; onChanged: (detail: IssueDetail) => void }) {
  const [adding, setAdding] = useState(false);
  const [confirming, setConfirming] = useState<string | null>(null);
  const removeMutation = useExternalMutation();

  const verifyLinks = async () => {
    try {
      const detail = await api.jiraIssue(issue.key);
      onChanged(detail);
      toast(`已刷新关联问题（共 ${detail.links.length} 条）`);
      removeMutation.clearError();
    } catch (e) {
      toast(`核对失败：${errorMessage(e)}`, true);
    }
  };

  const remove = async (linkId: string) => {
    const detail = await removeMutation.run(() => api.jiraDeleteLink(issue.key, linkId));
    setConfirming(null);
    if (detail) onChanged(detail);
  };

  return (
    <section className="block">
      <div className="block-title">
        <h2>
          <Link2 size={16} className="muted" />
          关联问题 {issue.links.length > 0 && <span className="count">{issue.links.length}</span>}
        </h2>
        {!adding && (
          <button type="button" className="btn" onClick={() => setAdding(true)}>
            <Plus size={14} />
            添加链接
          </button>
        )}
      </div>
      {adding && (
        <LinkForm
          issueKey={issue.key}
          onCancel={() => setAdding(false)}
          onPartial={onChanged}
          onDone={(detail) => {
            setAdding(false);
            onChanged(detail);
          }}
        />
      )}
      {removeMutation.error && <ExternalWriteError message={removeMutation.error} ambiguous={removeMutation.ambiguous} onVerify={() => void verifyLinks()} verifyLabel="刷新关联核对" />}
      {issue.links.length > 0 ? (
        <ul className="links">
          {issue.links.map((l) => (
            <IssueRow
              key={l.id}
              issue={l}
              prefix={l.relation}
              actions={
                confirming === l.id ? (
                  <span className="inline-confirm">
                    <button type="button" className="btn danger small-btn" disabled={removeMutation.busy} onClick={() => void remove(l.id)}>
                      {removeMutation.busy ? "删除中…" : "删除链接"}
                    </button>
                    <button type="button" className="btn small-btn" disabled={removeMutation.busy} onClick={() => setConfirming(null)}>
                      取消
                    </button>
                  </span>
                ) : (
                  <button type="button" className="btn subtle icon" title="删除链接" aria-label={`删除与 ${l.key} 的链接`} onClick={() => setConfirming(l.id)}>
                    <X size={14} />
                  </button>
                )
              }
            />
          ))}
        </ul>
      ) : (
        !adding && <p className="muted small">暂无关联问题</p>
      )}
    </section>
  );
}

let linkTypesCache: LinkType[] | null = null;

function LinkForm({ issueKey, onCancel, onPartial, onDone }: { issueKey: string; onCancel: () => void; onPartial: (detail: IssueDetail) => void; onDone: (detail: IssueDetail) => void }) {
  const [types, setTypes] = useState<LinkType[] | null>(linkTypesCache);
  const [typesError, setTypesError] = useState<string | null>(null);
  const [relation, setRelation] = useState<Relation | null>(null);
  const [targets, setTargets] = useState<IssueChoice[]>([]);
  const mutation = useExternalMutation();

  const loadTypes = useCallback(() => {
    setTypesError(null);
    api.jiraLinkTypes().then(
      (list) => {
        linkTypesCache = list;
        setTypes(list);
      },
      (e) => setTypesError(errorMessage(e)),
    );
  }, []);

  useEffect(() => {
    if (linkTypesCache) return;
    loadTypes();
  }, [loadTypes]);

  const relations: Relation[] = (types ?? []).flatMap((t) => {
    const both: Relation[] = [{ id: `${t.id}:out`, typeId: t.id, outward: true, label: t.outward }];
    // 双向描述相同的类型（如“相关”）只列一次
    if (t.inward !== t.outward) both.push({ id: `${t.id}:in`, typeId: t.id, outward: false, label: t.inward });
    return both;
  });

  const verifyLinks = async () => {
    try {
      const detail = await api.jiraIssue(issueKey);
      onPartial(detail);
      const linkedKeys = new Set(detail.links.map((l) => l.key));
      setTargets((prev) => prev.filter((t) => !linkedKeys.has(t.key)));
      toast(`已刷新关联问题（共 ${detail.links.length} 条）`);
      mutation.clearError();
    } catch (e) {
      toast(`核对失败：${errorMessage(e)}`, true);
    }
  };

  const save = async () => {
    if (!relation || targets.length === 0) return;
    const queue = [...targets];
    const succeeded = new Set<string>();
    let latest: IssueDetail | null = null;
    const done = await mutation.run(async () => {
      for (const target of queue) {
        latest = await api.jiraAddLink(issueKey, relation.typeId, target.key, relation.outward);
        succeeded.add(target.key);
      }
      return latest!;
    });
    if (done) {
      onDone(done);
    } else if (succeeded.size > 0) {
      // 剔除已成功添加的项，避免再次点击重复写入
      setTargets((prev) => prev.filter((t) => !succeeded.has(t.key)));
      if (latest) onPartial(latest);
    }
  };

  return (
    <div className="inline-form">
      <div className="form-grid">
        <div className="form-field">
          <span>
            {issueKey} 的关系<em className="required">*</em>
          </span>
          <Picker<Relation>
            selected={relation ? [relation] : []}
            onChange={(list) => setRelation(list[0] ?? null)}
            search={(q) => relations.filter((r) => r.label.toLowerCase().includes(q.trim().toLowerCase()))}
            label={(r) => r.label}
            detail={(r) => types?.find((t) => t.id === r.typeId)?.name ?? ""}
            id={(r) => r.id}
            placeholder={types ? "搜索关系，例如“阻塞”" : "正在加载链接类型…"}
            searchOnFocus
          />
        </div>
        <div className="form-field">
          <span>
            问题<em className="required">*</em>
          </span>
          <Picker<IssueChoice>
            multiple
            selected={targets}
            onChange={setTargets}
            search={async (q) => {
              if (!q.trim()) return [];
              const found = await api.jiraPickIssues(q, null, false);
              return found.filter((i) => i.key !== issueKey).map((i) => ({ key: i.key, summary: i.summary }));
            }}
            label={(c) => c.key}
            detail={(c) => c.summary}
            id={(c) => c.key}
            placeholder="输入问题键或概要搜索"
          />
        </div>
      </div>
      {typesError && <ErrorBox message={typesError} onRetry={loadTypes} />}
      {mutation.error && <ExternalWriteError message={mutation.error} ambiguous={mutation.ambiguous} onVerify={() => void verifyLinks()} verifyLabel="刷新关联核对" />}
      <div className="composer-actions">
        <button type="button" className="btn" disabled={mutation.busy} onClick={onCancel}>
          取消
        </button>
        <button type="button" className="btn primary" disabled={!relation || targets.length === 0 || mutation.busy} onClick={() => void save()}>
          {mutation.busy ? "添加中…" : "添加链接"}
        </button>
      </div>
    </div>
  );
}
