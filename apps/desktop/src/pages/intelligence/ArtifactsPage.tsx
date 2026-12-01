import { useEffect, useState } from "react";
import { CheckCircle2, Clock3, ExternalLink, PackageCheck } from "lucide-react";
import { api, errorMessage, type Artifact } from "../../api";
import { ErrorBox, Skeleton } from "../../components/common";
import { formatTime } from "../../lib/format";
import { useNav } from "../../state/nav";

/** 交付物归档页（PRD §4.2 / §12：MR、补丁、文档、测试报告与独立验收证据）。 */
export function ArtifactsPage() {
  const { navigate } = useNav();
  const [artifacts, setArtifacts] = useState<Artifact[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    let active = true;
    setError(null);
    api.artifactList().then(
      (artifacts) => { if (active) setArtifacts(artifacts); },
      (e) => { if (active) setError(errorMessage(e)); },
    );
    return () => { active = false; };
  }, [attempt]);

  return (
    <section className="page">
      <header className="page-header">
        <div>
          <h1>交付物</h1>
          <p className="muted small">查看任务的补丁、文档、测试报告与其他交付记录。</p>
        </div>
      </header>

      {error && <ErrorBox message={error} onRetry={() => setAttempt((n) => n + 1)} />}
      {!artifacts && !error && <Skeleton lines={3} />}
      {artifacts?.length === 0 && (
        <div className="card" style={{ padding: 36, textAlign: "center" }}>
          <PackageCheck size={28} className="muted" />
          <h3 style={{ marginTop: 8 }}>暂无已交付成果</h3>
          <p className="muted small" style={{ maxWidth: 420, margin: "6px auto 14px" }}>
            自动执行启用后，任务产生的交付记录会归档到这里。
          </p>
          <button className="btn primary" onClick={() => navigate({ page: "tasks" })}>
            前往自主任务
          </button>
        </div>
      )}
      {artifacts && artifacts.length > 0 && (
        <div className="card">
          <ul className="home-list">
            {artifacts.map((a) => (
              <li key={a.id} style={{ display: "flex", alignItems: "center", gap: 10, padding: "10px 4px" }}>
                {a.verified ? <CheckCircle2 size={16} /> : <Clock3 size={16} className="muted" />}
                <div className="grow ellipsis">
                  <div>
                    <b>{a.title}</b> <span className="pill small">{a.kind}</span>
                  </div>
                  {a.summary && <div className="muted small ellipsis">{a.summary}</div>}
                </div>
                <span className="muted small nowrap">{formatTime(new Date(a.createdAt).toISOString())}</span>
                <button className="btn subtle small-btn" onClick={() => navigate({ page: "tasks", taskId: a.taskId })}>
                  查看任务
                </button>
                {a.externalUrl && (
                  <a className="btn subtle icon" href={a.externalUrl} target="_blank" rel="noreferrer" title="打开外部链接">
                    <ExternalLink size={14} />
                  </a>
                )}
              </li>
            ))}
          </ul>
        </div>
      )}
    </section>
  );
}
