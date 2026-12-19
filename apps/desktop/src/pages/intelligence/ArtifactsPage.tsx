import "./intelligence.css";
import { Answer } from "./Answer";
import {answerTurn,isEmptyPatch} from "./research";
import { PageHeader } from "../../components/PageHeader";
import { Time } from "../../components/Time";
import { useEffect, useMemo, useState } from "react";
import { confirm as confirmDialog } from "@tauri-apps/plugin-dialog";
import {
  BookOpen,
  CheckCircle2,
  Clock3,
  Eye,
  ExternalLink,
  FileCode2,
  PackageCheck,
  Search,
  ShieldCheck,
} from "lucide-react";
import {
  api,
  errorMessage,
  TASKS_EVENT,
  type Artifact,
  type ArtifactKind,
  type TaskDiffView,
} from "../../api";
import { CodeSnippet, ErrorBox, Modal, Skeleton } from "../../components/common";
import { toast } from "../../components/Toast";
import { openLink } from "../../lib/links";
import { useNav } from "../../state/nav";
import { useSettings } from "../../state/settings";
import { ARTIFACT_KIND_LABELS } from "./taskPresentation";

const KIND_FILTERS: { id: "all" | ArtifactKind; label: string }[] = [
  { id: "all", label: "全部" },
  { id: "patch", label: "补丁" },
  { id: "merge_request", label: "GitLab MR" },
  { id: "document", label: "知识库文档" },
  { id: "test_report", label: "测试报告" },
  { id: "summary", label: "报告与摘要" },
];

/** 交付物归档与一键落盘页：MR、补丁、知识库文档、测试报告与独立验收回执。 */
export function ArtifactsPage() {
  const { navigate } = useNav();
  const { baseUrl } = useSettings();
  const [artifacts, setArtifacts] = useState<Artifact[] | null>(null);
  const [kindFilter, setKindFilter] = useState<"all" | ArtifactKind>("all");
  const [query, setQuery] = useState("");
  const [previewing, setPreviewing] = useState<Artifact | null>(null);
  const [applyingId, setApplyingId] = useState<string | null>(null);
  const [listError, setListError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    let active = true;
    const load = () => {
      setListError(null);
      api.artifactList().then(
        (list) => {
          if (active) setArtifacts(list);
        },
        (e) => {
          if (active) setListError(errorMessage(e));
        },
      );
    };
    load();
    const unsubscribe = api.subscribe(TASKS_EVENT, load);
    return () => {
      active = false;
      unsubscribe();
    };
  }, [attempt]);

  const visible = useMemo(() => {
    const q = query.trim().toLowerCase();
    return (artifacts ?? []).filter((a) => {
      if (kindFilter !== "all" && a.kind !== kindFilter) return false;
      return !q || `${a.title} ${a.summary} ${a.candidateHash ?? ""}`.toLowerCase().includes(q);
    });
  }, [artifacts, kindFilter, query]);

  const applyPatch = async (a: Artifact) => {
    const confirmed = await confirmDialog(
      `确定将已验真补丁「${a.title}」直接应用到关联的本地仓库工作区吗？\n改动会写入原工作区文件（可通过 git 还原）；请确认原仓库无冲突的未提交修改。`,
      { title: "应用补丁到本机仓库", kind: "warning", okLabel: "确认应用", cancelLabel: "取消" },
    );
    if (!confirmed) return;
    setApplyingId(a.id);
    setActionError(null);
    try {
      const res = await api.taskApplyPatch(a.taskId);
      toast(`已将验真补丁应用至 ${res.appliedTarget}`);
    } catch (e) {
      setActionError(errorMessage(e));
    } finally {
      setApplyingId(null);
    }
  };

  const extractKbDocId = (a: Artifact): string | null => {
    if (a.externalUrl?.startsWith("ws://doc/")) return a.externalUrl.slice("ws://doc/".length);
    if (a.storageRef?.startsWith("doc:")) return a.storageRef.slice(4);
    return null;
  };

  return (
    <section className="page">
      <PageHeader title="交付物" description="查看分析报告、代码补丁、合并请求、知识库文档与独立验收记录。" />

      <div className="artifacts-toolbar">
        <div className="segmented" role="tablist" aria-label="交付物类型筛选">
          {KIND_FILTERS.map((f) => (
            <button
              key={f.id}
              type="button"
              role="tab"
              aria-selected={kindFilter === f.id}
              className={kindFilter === f.id ? "active" : ""}
              onClick={() => setKindFilter(f.id)}
            >
              {f.label}
            </button>
          ))}
        </div>
        <div className="input-icon artifacts-search">
          <Search size={14} />
          <input value={query} placeholder="搜索标题、摘要或候选哈希" onChange={(e) => setQuery(e.target.value)} />
        </div>
      </div>

      {listError && <ErrorBox message={listError} onRetry={() => setAttempt((n) => n + 1)} />}
      {actionError && <ErrorBox message={actionError} />}
      {!artifacts && !listError && <Skeleton lines={3} />}

      {artifacts?.length === 0 && (
        <div className="empty">
          <PackageCheck size={28} />
          <h3>暂无已交付成果</h3>
          <p className="muted small">任务通过平台独立验收并确认交付后，生成的补丁、MR、文档与测试报告会归档到这里。</p>
          <button type="button" className="btn primary" onClick={() => navigate({ page: "tasks" })}>
            前往自主任务
          </button>
        </div>
      )}

      {artifacts && artifacts.length > 0 && (
        <div className="card">
          {visible.length === 0 ? (
            <p className="muted small">当前筛选条件下没有匹配的交付物。</p>
          ) : (
            <ul className="home-list">
              {visible.map((a) => {
                const kbDocId = extractKbDocId(a);
                return (
                  <li key={a.id} className="artifact-row">
                    {a.verified ? <CheckCircle2 size={16} className="ok-text" /> : <Clock3 size={16} className="muted" />}
                    <div className="grow ellipsis">
                      <div className="artifact-meta-row">
                        <b className="ellipsis">{a.title}</b>
                        <span className="pill small">{ARTIFACT_KIND_LABELS[a.kind] ?? a.kind}</span>
                        {a.verified && (
                          <span className="tone-chip ok">
                            <ShieldCheck size={11} /> 已归档
                          </span>
                        )}
                        {a.candidateHash && (
                          <code className="muted small">{a.candidateHash.slice(0, 10)}</code>
                        )}
                      </div>
                      {a.summary && <div className="muted small ellipsis">{a.summary}</div>}
                    </div>

                    <span className="muted small nowrap"><Time value={a.createdAt} /></span>

                    <div className="artifact-actions">
                      <button type="button" className="btn subtle small-btn" onClick={() => setPreviewing(a)}>
                        <Eye size={13} /> 预览与回执
                      </button>

                      {a.kind === "patch" && !isEmptyPatch(a) && a.verified && (
                        <button
                          type="button"
                          className="btn small-btn"
                          disabled={applyingId === a.id}
                          onClick={() => void applyPatch(a)}
                        >
                          <FileCode2 size={13} /> 应用补丁
                        </button>
                      )}

                      {kbDocId && (
                        <button
                          type="button"
                          className="btn small-btn"
                          onClick={() => navigate({ page: "kb", docId: kbDocId })}
                        >
                          <BookOpen size={13} /> 打开文档
                        </button>
                      )}

                      <button
                        type="button"
                        className="btn subtle small-btn"
                        onClick={() => navigate({ page: "tasks", taskId: a.taskId })}
                      >
                        查看任务
                      </button>

                      {a.externalUrl && !kbDocId && (
                        <button
                          type="button"
                          className="btn subtle icon"
                          title="打开外部链接"
                          aria-label="打开外部链接"
                          onClick={() => void openLink(a.externalUrl!, baseUrl, navigate)}
                        >
                          <ExternalLink size={14} />
                        </button>
                      )}
                    </div>
                  </li>
                );
              })}
            </ul>
          )}
        </div>
      )}

      {previewing && <ArtifactPreviewModal artifact={previewing} onClose={() => setPreviewing(null)} />}
    </section>
  );
}

export function ArtifactPreviewModal({ artifact, onClose }: { artifact: Artifact; onClose: () => void }) {
  const [answer, setAnswer] = useState("");
  const [diff, setDiff] = useState<TaskDiffView | null>(null);
  const [loading, setLoading] = useState(artifact.kind === "patch" && !isEmptyPatch(artifact));
  const [diffError, setDiffError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    const turn = answerTurn(artifact);
    setAnswer("");
    setDiffError(null);
    if (turn) {
      let live = true;
      setLoading(true);
      api.taskWorkbench(artifact.taskId).then(
        (view) => {
          const cp = view.checkpoints.find((c) => c.turnSeq === turn && c.treeHash === artifact.candidateHash);
          if (live && cp) setAnswer(cp.summary);
        },
        (e) => {
          if (live) setDiffError(errorMessage(e));
        },
      ).finally(() => {
        if (live) setLoading(false);
      });
      return () => {
        live = false;
      };
    }
    if (artifact.kind !== "patch" || isEmptyPatch(artifact)) return;
    let active = true;
    setLoading(true);
    api.taskDiff(artifact.taskId, "branch")
      .then((res) => {
        if (active) setDiff(res);
      })
      .catch((e) => {
        if (active) setDiffError(errorMessage(e));
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    return () => {
      active = false;
    };
  }, [artifact, attempt]);

  return (
    <Modal wide title={artifact.title} onClose={onClose} footer={<button type="button" className="btn primary" onClick={onClose}>关闭</button>}>
      <div className="delegate-form">
        <div className="artifact-meta-row">
          <span className="pill small">{ARTIFACT_KIND_LABELS[artifact.kind] ?? artifact.kind}</span>
          {artifact.candidateHash && <span className="muted small">候选哈希：<code>{artifact.candidateHash}</code></span>}
          {artifact.storageRef && <span className="muted small">存储引用：<code>{artifact.storageRef}</code></span>}
        </div>
        {answer && <Answer text={answer} title={artifact.title} complete />}
        {!answer && artifact.summary && <p className="pre-wrap small">{artifact.summary}</p>}
        {loading && <Skeleton lines={4} />}
        {diffError && <ErrorBox message={diffError} compact onRetry={() => setAttempt((n) => n + 1)} />}
        {diff && diff.rawPatch && <CodeSnippet label={`补丁内容（+${diff.totalAdditions} / -${diff.totalDeletions}）`} code={diff.rawPatch} />}
        {artifact.receiptJson && <CodeSnippet label="交付回执与验真证据 (JSON)" code={artifact.receiptJson} />}
      </div>
    </Modal>
  );
}
