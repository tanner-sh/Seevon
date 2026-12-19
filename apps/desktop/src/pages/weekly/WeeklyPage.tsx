import { PageHeader } from "../../components/PageHeader";
import { Time } from "../../components/Time";
import { useCallback, useEffect, useMemo, useState, type CSSProperties } from "react";
import { confirm as confirmDialog } from "@tauri-apps/plugin-dialog";
import { openUrl } from "@tauri-apps/plugin-opener";
import { api, errorMessage, type Draft, type DraftGroup, type OutlineItem, type WeeklyView } from "../../api";
import { CalendarPlus, ExternalLink, History, PanelRightClose, PanelRightOpen, RefreshCw, Save, Sparkles, X } from "lucide-react";
import { ErrorBox, ExternalWriteError, Modal, NotConfigured, Skeleton } from "../../components/common";
import { useExternalMutation } from "../../lib/useExternalMutation";
import { useNav } from "../../state/nav";
import { useSettings } from "../../state/settings";
import { OutlineEditor, withIds, withoutIds, type EditorItem } from "./OutlineEditor";
import { diffOutline, sameOutline } from "./outlineDiff";
import { mergeInto, presence } from "./mergeDraft";
import { toast } from "../../components/Toast";

/** 未保存的编辑内容暂存在本地，防止误关窗口丢失。 */
const draftKey = (pageId: string, section: string) => `seevon.weekly.${pageId}.${section}`;

interface LocalDraft {
  content: OutlineItem[];
  risk: OutlineItem[];
}

function readLocalDraft(key: string): LocalDraft | null {
  try {
    const raw = localStorage.getItem(key);
    return raw ? (JSON.parse(raw) as LocalDraft) : null;
  } catch {
    return null;
  }
}

function writeLocalDraft(key: string, draft: LocalDraft | null) {
  try {
    if (draft) localStorage.setItem(key, JSON.stringify(draft));
    else localStorage.removeItem(key);
  } catch {
    // 本地存储不可用时只是失去暂存功能
  }
}

export function WeeklyPage() {
  const { isReady, settings } = useSettings();
  const { navigate } = useNav();
  const [view, setView] = useState<WeeklyView | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [content, setContent] = useState<EditorItem[]>([]);
  const [risk, setRisk] = useState<EditorItem[]>([]);
  const [restored, setRestored] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const [confirmSave, setConfirmSave] = useState(false);
  const [confirmCreate, setConfirmCreate] = useState(false);
  const [draftOpen, setDraftOpen] = useState(() => (typeof window === "undefined" ? true : window.innerWidth > 1080));
  const saveMut = useExternalMutation();
  const createMut = useExternalMutation();
  const busy = saveMut.busy || createMut.busy;

  const apply = useCallback((next: WeeklyView) => {
    setView(next);
    const entry = next.entry;
    if (!entry) {
      setContent([]);
      setRisk([]);
      return;
    }
    const local = readLocalDraft(draftKey(next.pageId, entry.sectionTitle));
    const useLocal = local !== null && (!sameOutline(local.content, entry.content) || !sameOutline(local.risk, entry.risk));
    setContent(withIds(useLocal ? local.content : entry.content));
    setRisk(withIds(useLocal ? local.risk : entry.risk));
    setRestored(useLocal);
  }, []);

  const load = useCallback(
    async (section: string | null = null) => {
      setLoading(true);
      setError(null);
      try {
        apply(await api.weeklyLoad(section));
      } catch (e) {
        setError(errorMessage(e));
      } finally {
        setLoading(false);
      }
    },
    [apply],
  );

  const configured = isReady("confluence") && Boolean(settings?.weeklyPageId);
  useEffect(() => {
    if (configured) void load();
  }, [configured, load]);

  const entry = view?.entry ?? null;
  const editedContent = useMemo(() => withoutIds(content), [content]);
  const editedRisk = useMemo(() => withoutIds(risk), [risk]);
  const dirty = entry !== null && (!sameOutline(editedContent, entry.content) || !sameOutline(editedRisk, entry.risk));

  // 编辑内容变化时暂存到本地
  useEffect(() => {
    if (!view || !entry) return;
    writeLocalDraft(draftKey(view.pageId, entry.sectionTitle), dirty ? { content: editedContent, risk: editedRisk } : null);
  }, [view, entry, dirty, editedContent, editedRisk]);

  if (!configured) {
    return (
      <section className="page">
        <PageHeader title="周报" />
        <NotConfigured label="Wiki 或周报页面" onOpenSettings={() => navigate({ page: "settings", anchor: "weekly" })} />
      </section>
    );
  }
  if (error) {
    return (
      <section className="page">
        <PageHeader title="周报" />
        <ErrorBox message={error} onRetry={() => void load(entry?.sectionTitle ?? null)} />
      </section>
    );
  }
  if (!view)
    return (
      <section className="page">
        <PageHeader title="周报" />
        <Skeleton lines={2} height={22} />
        <Skeleton lines={8} />
      </section>
    );

  const openConfirmSave = () => {
    saveMut.clearError();
    setConfirmSave(true);
  };

  const openConfirmCreate = () => {
    createMut.clearError();
    setConfirmCreate(true);
  };

  const save = async () => {
    if (!entry) return;
    const result = await saveMut.run(() =>
      api.weeklySave({
        section: entry.sectionTitle,
        contentRaw: entry.contentRaw,
        riskRaw: entry.riskRaw,
        content: editedContent,
        risk: editedRisk,
      }),
    );
    if (!result) return;
    writeLocalDraft(draftKey(view.pageId, entry.sectionTitle), null);
    setConfirmSave(false);
    setNotice(result.changed ? `已保存到 Wiki（版本 ${result.version}）` : "内容没有变化，无需保存");
    await load(entry.sectionTitle);
  };

  const createWeek = async () => {
    const next = await createMut.run(() => api.weeklyCreateWeek());
    if (!next) return;
    apply(next);
    setConfirmCreate(false);
    setNotice(`已新建 ${view.currentWeekTitle} 小节`);
  };

  const verifyWiki = () => {
    void openUrl(view.pageUrl);
    void load(entry?.sectionTitle ?? null);
  };

  const switchSection = async (title: string) => {
    if (entry?.sectionTitle === title) return;
    if (
      dirty &&
      !(await confirmDialog("当前小节有未保存的修改（已暂存在本地），确定切换吗？", {
        title: "切换周报小节",
        kind: "warning",
        okLabel: "切换",
        cancelLabel: "继续编辑",
      }))
    ) {
      return;
    }
    setNotice(null);
    void load(title);
  };

  /** 并入草稿条目：放到同名分组下，已有的同一条只更新进度 */
  const insertDraft = (group: string | null, texts: string[]) => {
    const result = mergeInto(content, group, texts);
    setContent(result.next);
    const parts = [result.added > 0 && `插入 ${result.added} 条`, result.updated > 0 && `更新 ${result.updated} 条的进度`].filter(Boolean);
    toast(parts.length > 0 ? `已${parts.join("，")}` : "这些条目已在周报中");
  };

  const MAX_INLINE_SECTIONS = 4;
  const visibleSections = view.sections.slice(0, MAX_INLINE_SECTIONS);
  const overflowSections = view.sections.slice(MAX_INLINE_SECTIONS);
  const selectedInOverflow = Boolean(entry && overflowSections.some((s) => s.title === entry.sectionTitle));

  return (
    <div className={`weekly${draftOpen ? "" : " draft-collapsed"}`}>
      <section className="page">
        <PageHeader
          title="周报"
          actions={
            <>
              {entry?.rowFound && (
                <button
                  type="button"
                  className="btn subtle icon"
                  title={draftOpen ? "收起草稿栏" : "展开草稿栏"}
                  aria-label={draftOpen ? "收起草稿栏" : "展开草稿栏"}
                  aria-expanded={draftOpen}
                  onClick={() => setDraftOpen((v) => !v)}
                >
                  {draftOpen ? <PanelRightClose size={14} /> : <PanelRightOpen size={14} />}
                </button>
              )}
              <button
                type="button"
                className="btn subtle icon"
                title="刷新周报"
                aria-label="刷新周报"
                onClick={() => void load(entry?.sectionTitle ?? null)}
                disabled={loading}
              >
                <RefreshCw size={14} className={loading ? "spin" : ""} />
              </button>
              <button type="button" className="btn primary" disabled={!dirty || busy} onClick={openConfirmSave}>
                <Save size={14} />
                预览并保存
              </button>
            </>
          }
        />

        <div className="weekly-meta-bar">
          <div className="weekly-meta-info">
            <button type="button" className="link" onClick={() => void openUrl(view.pageUrl)}>
              {view.pageTitle} <ExternalLink size={11} />
            </button>
            <span>· 版本 {view.version}</span>
            <span>
              · {view.modifiedBy} 于 <Time value={view.modifiedAt} /> 更新
            </span>
          </div>
          {entry?.rowFound && !draftOpen && (
            <button type="button" className="btn subtle small-btn" onClick={() => setDraftOpen(true)}>
              <Sparkles size={13} /> 打开草稿栏
            </button>
          )}
        </div>

        {!view.currentWeekExists && (
          <div className="notice warn">
            <CalendarPlus size={15} />
            <span>本周（{view.currentWeekTitle}）的小节还没有创建。如果团队约定由他人创建，可以稍后刷新。</span>
            <span className="spacer" />
            <button type="button" className="btn" onClick={openConfirmCreate}>
              按上周模板新建
            </button>
          </div>
        )}
        {notice && (
          <div className="notice ok" role="status">
            <span className="grow">{notice}</span>
            <button type="button" className="btn subtle icon" aria-label="关闭提示" onClick={() => setNotice(null)}>
              <X size={13} />
            </button>
          </div>
        )}

        <div className="weekly-sections-bar">
          <div className="segmented sections" role="tablist" aria-label="周报小节">
            {visibleSections.map((s) => (
              <button
                key={s.title}
                type="button"
                role="tab"
                aria-selected={entry?.sectionTitle === s.title}
                className={entry?.sectionTitle === s.title ? "active" : ""}
                onClick={() => void switchSection(s.title)}
              >
                {s.title}
                {s.coversToday && <span className="tag">本周</span>}
              </button>
            ))}
          </div>
          {overflowSections.length > 0 && (
            <select
              className="weekly-section-select"
              aria-label="选择更早周次"
              value={selectedInOverflow && entry ? entry.sectionTitle : ""}
              onChange={(e) => {
                if (e.target.value) void switchSection(e.target.value);
              }}
            >
              <option value="">更早周次（{overflowSections.length}）…</option>
              {overflowSections.map((s) => (
                <option key={s.title} value={s.title}>
                  {s.title}
                </option>
              ))}
            </select>
          )}
        </div>

        {entry && !entry.rowFound && (
          <div className="notice error" role="alert">
            在「{entry.sectionTitle}」中没有找到第一列为「{view.personName}」的行。请确认你已被加入表格，或在设置中修改“我的名字”。
          </div>
        )}

        {entry?.rowFound && (
          <>
            {restored && <p className="notice warn">已恢复上次未保存的编辑内容。</p>}
            {entry.lossy && <p className="notice warn">原内容包含加粗、颜色等格式。只要修改了这一栏，保存后格式会变成纯文本列表；没修改的栏目保持原样。</p>}
            <div className="card">
              <div className="card-title">
                <h2>周报内容</h2>
                <span className="muted small">回车新增 · Tab 缩进 · ⇧Tab 反缩进 · Esc 退出列表 · 可粘贴多行</span>
              </div>
              <OutlineEditor items={content} onChange={setContent} label="周报内容" placeholder="点击开始填写，例如：客户或产品名称" />
            </div>
            <div className="card">
              <div className="card-title">
                <h2>风险事项</h2>
              </div>
              <OutlineEditor items={risk} onChange={setRisk} label="风险事项" placeholder="无风险可留空" />
            </div>
          </>
        )}
      </section>

      {entry?.rowFound && <DraftPanel section={entry.sectionTitle} content={content} onInsert={insertDraft} onCollapse={() => setDraftOpen(false)} />}

      {confirmSave && entry && (
        <Modal
          title={`保存「${entry.sectionTitle}」的周报`}
          busy={saveMut.busy}
          onClose={() => setConfirmSave(false)}
          footer={
            <>
              <button type="button" className="btn" disabled={saveMut.busy} onClick={() => setConfirmSave(false)}>
                取消
              </button>
              <button type="button" className="btn primary" disabled={saveMut.busy} onClick={() => void save()}>
                {saveMut.busy ? "保存中…" : "确认保存到 Wiki"}
              </button>
            </>
          }
        >
          <p className="muted small">只会修改你自己那一行；保存时会基于页面最新版本改写，不会覆盖他人的内容。</p>
          <DiffBlock title="周报内容" before={entry.content} after={editedContent} />
          <DiffBlock title="风险事项" before={entry.risk} after={editedRisk} />
          {saveMut.error && (
            <ExternalWriteError
              message={saveMut.error}
              ambiguous={saveMut.ambiguous}
              onVerify={verifyWiki}
              verifyLabel="打开 Wiki 核对"
              compact
            />
          )}
        </Modal>
      )}

      {confirmCreate && (
        <Modal
          title={`新建 ${view.currentWeekTitle} 小节`}
          busy={createMut.busy}
          onClose={() => setConfirmCreate(false)}
          footer={
            <>
              <button type="button" className="btn" disabled={createMut.busy} onClick={() => setConfirmCreate(false)}>
                取消
              </button>
              <button type="button" className="btn primary" disabled={createMut.busy} onClick={() => void createWeek()}>
                {createMut.busy ? "创建中…" : "确认新建"}
              </button>
            </>
          }
        >
          <p>将在页面最上方插入「{view.currentWeekTitle}」小节：</p>
          <ul>
            <li>复制「{view.sections[0]?.title}」的结构（说明文字、表头、人员名单）</li>
            <li>清空所有表格中填写的内容，人员名单保留</li>
            <li>这是对共享页面的修改，如果团队约定由他人创建，请先确认</li>
          </ul>
          {createMut.error && (
            <ExternalWriteError
              message={createMut.error}
              ambiguous={createMut.ambiguous}
              onVerify={verifyWiki}
              verifyLabel="打开 Wiki 核对"
              compact
            />
          )}
        </Modal>
      )}
    </div>
  );
}

function DiffBlock({ title, before, after }: { title: string; before: OutlineItem[]; after: OutlineItem[] }) {
  const lines = diffOutline(before, after);
  const changed = lines.some((l) => l.kind !== "same");
  return (
    <div className="diff-block">
      <h3>
        {title} {!changed && <span className="muted small">（无变化）</span>}
      </h3>
      {changed && (
        <ul className="outline-diff">
          {lines.map((l, i) => (
            <li key={i} className={l.kind} style={{ "--level": l.level } as CSSProperties}>
              <span className="diff-mark">{l.kind === "add" ? "+" : l.kind === "del" ? "−" : " "}</span>
              {l.text}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

const SOURCE_LABELS: Record<DraftGroup["source"], string> = { jira: "Jira", worklog: "工作日志", gitlab: "GitLab", wiki: "Wiki", todo: "待办" };

/** 作为周报条目的分组（问题、代码、工作日志）；其余（Wiki、待办）是参考，单条插入时不加分组标题。 */
const isWorkGroup = (g: DraftGroup) => g.source === "jira" || g.source === "gitlab" || g.source === "worklog";

function DraftPanel({
  section,
  content,
  onInsert,
  onCollapse,
}: {
  section: string;
  content: EditorItem[];
  onInsert: (group: string | null, texts: string[]) => void;
  onCollapse: () => void;
}) {
  const [draft, setDraft] = useState<Draft | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    setDraft(null);
    setError(null);
  }, [section]);

  const generate = async () => {
    setLoading(true);
    setError(null);
    try {
      setDraft(await api.weeklyDraft(section));
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setLoading(false);
    }
  };

  const insertAll = () => {
    for (const g of draft?.groups.filter(isWorkGroup) ?? []) onInsert(g.title, g.items.map((i) => i.text));
  };
  const pending = draft?.carryOver.filter((c) => !c.thisWeek) ?? [];
  const progressed = draft?.carryOver.filter((c) => c.thisWeek) ?? [];

  return (
    <aside className="draft-panel" aria-label="周报草稿">
      <div className="card-title">
        <h2>
          <Sparkles size={16} className="muted" />
          草稿
        </h2>
        <span className="spacer" />
        {draft && draft.groups.some(isWorkGroup) && (
          <button type="button" className="btn subtle" onClick={insertAll} title="插入全部问题和代码条目；已在周报中的只更新进度">
            全部插入
          </button>
        )}
        <button type="button" className="btn" onClick={() => void generate()} disabled={loading}>
          {loading ? "生成中…" : draft ? "重新生成" : "生成草稿"}
        </button>
        <button type="button" className="btn subtle icon" title="收起草稿栏" aria-label="收起草稿栏" onClick={onCollapse}>
          <X size={14} />
        </button>
      </div>
      <p className="muted small">按“一件事”整理这一周的工作：每个 Jira 问题一条，提到它的推送、合并请求和完成的待办作为依据；分组和进度写法沿用往周周报，并和上周对比。插入时放到同名分组下，已有的条目只更新进度。</p>
      {error && <ErrorBox message={error} onRetry={() => void generate()} compact />}
      {loading && !draft && <Skeleton lines={5} />}
      {draft && (
        <>
          <p className="muted small">
            范围：{draft.from} 至 {draft.to}
          </p>
          {draft.notes.map((n) => (
            <p key={n} className="notice warn small">
              {n}
            </p>
          ))}
          {draft.carryOver.length > 0 && (
            <div className="draft-group carry-over">
              <div className="draft-group-title">
                <History size={14} className="muted" />
                <strong className="ellipsis">上周（{draft.lastWeekTitle}）未完成 {draft.carryOver.length} 项</strong>
              </div>
              <ul>
                {pending.map((c) => {
                  const text = c.progress ? `${c.text}${draft.separator}${c.progress}` : c.text;
                  const state = presence(content, text);
                  return (
                    <li key={`p-${c.group}-${c.text}`}>
                      <button type="button" className="draft-item" onClick={() => onInsert(c.group || null, [text])} title="沿用到本周，插入后再修改进度">
                        <span className="draft-item-text">{c.text}</span>
                        <span className="draft-item-meta">
                          {c.progress && <span className="draft-chip">上周 {c.progress}</span>}
                          <span className="warn-text">本周没有记录</span>
                          {state !== "none" && <span className="muted">· 已在周报中</span>}
                        </span>
                      </button>
                    </li>
                  );
                })}
                {progressed.map((c) => (
                  <li key={`d-${c.group}-${c.text}`} className="draft-item static">
                    <span className="draft-item-text">{c.text}</span>
                    <span className="draft-item-meta">
                      {c.progress && <span className="draft-chip">上周 {c.progress}</span>}
                      <span className="ok-text">本周：{c.thisWeek}</span>
                    </span>
                  </li>
                ))}
              </ul>
            </div>
          )}
          {draft.groups.length === 0 && <p className="muted">这一周没有找到相关记录。</p>}
          {draft.groups.map((g) => (
            <div className="draft-group" key={`${g.source}-${g.title}`}>
              <div className="draft-group-title">
                <span className={`source source-${g.source}`}>{SOURCE_LABELS[g.source] ?? g.source}</span>
                <strong className="ellipsis">{g.title}</strong>
                <button type="button" className="btn subtle" onClick={() => onInsert(g.title, g.items.map((i) => i.text))}>
                  插入
                </button>
              </div>
              <ul>
                {g.items.map((item) => {
                  const state = presence(content, item.text);
                  return (
                    <li key={item.text}>
                      <button
                        type="button"
                        className={`draft-item${state === "same" ? " present" : ""}`}
                        onClick={() => onInsert(isWorkGroup(g) ? g.title : null, [item.text])}
                        title={state === "changed" ? "周报中已有这一条，点击更新进度" : "插入这一条"}
                      >
                        <span className="draft-item-text">{item.text}</span>
                        {(item.evidence.length > 0 || item.lastWeek || item.key || state !== "none") && (
                          <span className="draft-item-meta">
                            {item.key && <span className="issue-key">{item.key}</span>}
                            {item.lastWeek && <span className="draft-chip">上周 {item.lastWeek}</span>}
                            {state === "same" && <span className="muted">已在周报中</span>}
                            {state === "changed" && <span className="accent-text">周报中进度不同，点击更新</span>}
                            {item.evidence.length > 0 && <span className="muted ellipsis">{item.evidence.join(" · ")}</span>}
                          </span>
                        )}
                      </button>
                    </li>
                  );
                })}
              </ul>
            </div>
          ))}
        </>
      )}
    </aside>
  );
}
