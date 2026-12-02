import { useEffect, useState } from "react";
import { CheckCircle2, Clock3, ExternalLink, PackageCheck } from "lucide-react";
import { api, errorMessage, TASKS_EVENT, type Artifact } from "../../api";
import { ErrorBox, Skeleton } from "../../components/common";
import { formatTime } from "../../lib/format";
import { openLink } from "../../lib/links";
import { useNav } from "../../state/nav";
import { useSettings } from "../../state/settings";

/** 交付物归档页（PRD §4.2 / §12：MR、补丁、文档、测试报告与独立验收证据）。 */
export function ArtifactsPage() {
  const { navigate } = useNav();
  const { baseUrl } = useSettings();
  const [artifacts, setArtifacts] = useState<Artifact[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    let active = true;
    const load = () => {
      setError(null);
      api.artifactList().then(
        (list) => {
          if (active) setArtifacts(list);
        },
        (e) => {
          if (active) setError(errorMessage(e));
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
        <div className="empty">
          <PackageCheck size={28} />
          <h3>暂无已交付成果</h3>
          <p className="muted small">自动执行启用后，任务产生的交付记录会归档到这里。</p>
          <button className="btn primary" onClick={() => navigate({ page: "tasks" })}>
            前往自主任务
          </button>
        </div>
      )}
      {artifacts && artifacts.length > 0 && (
        <div className="card">
          <ul className="home-list">
            {artifacts.map((a) => (
              <li key={a.id} className="artifact-row">
                {a.verified ? <CheckCircle2 size={16} className="ok-text" /> : <Clock3 size={16} className="muted" />}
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
                  <button
                    type="button"
                    className="btn subtle icon"
                    title="打开关联链接"
                    aria-label="打开关联链接"
                    onClick={() => void openLink(a.externalUrl!, baseUrl, navigate)}
                  >
                    <ExternalLink size={14} />
                  </button>
                )}
              </li>
            ))}
          </ul>
        </div>
      )}
    </section>
  );
}
