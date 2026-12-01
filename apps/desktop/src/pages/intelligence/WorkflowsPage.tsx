import { useEffect, useState } from "react";
import { GitBranch, Play, ShieldCheck } from "lucide-react";
import { api, errorMessage, type WorkflowTemplate } from "../../api";
import { ErrorBox, Skeleton } from "../../components/common";
import { DelegateTaskDialog } from "./DelegateTaskDialog";

/** 工作流模板页（PRD §4.2：P0 内置固定模板，P1 可视化编排）。 */
export function WorkflowsPage() {
  const [templates, setTemplates] = useState<WorkflowTemplate[] | null>(null);
  const [launchId, setLaunchId] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    let active = true;
    setError(null);
    api.workflowTemplates().then(
      (templates) => { if (active) setTemplates(templates); },
      (e) => { if (active) setError(errorMessage(e)); },
    );
    return () => { active = false; };
  }, [attempt]);

  return (
    <section className="page">
      <header className="page-header">
        <div>
          <h1>工作流</h1>
          <p className="muted small">查看内置模板的步骤，或使用模板创建任务。</p>
        </div>
      </header>

      {error && <ErrorBox message={error} onRetry={() => setAttempt((n) => n + 1)} />}
      {!templates && !error && <Skeleton lines={3} />}
      {templates?.length === 0 && <p className="empty">暂无工作流模板</p>}
      <div className="home-grid">
        {templates?.map((tpl) => (
          <div key={tpl.id} className="card wide-card" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
            <div className="card-title">
              <h2 style={{ display: "flex", alignItems: "center", gap: 8 }}>
                <GitBranch size={16} />
                {tpl.name}
                <span className="pill small">v{tpl.version}</span>
                <span className="muted small">{tpl.id}</span>
              </h2>
              <button className="btn primary" onClick={() => setLaunchId(tpl.id)}>
                <Play size={14} /> 使用模板创建任务
              </button>
            </div>
            <p className="muted small">{tpl.description}</p>
            <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(180px, 1fr))", gap: 10 }}>
              {tpl.steps.map((step, i) => (
                <div key={step.id} className="card" style={{ padding: 10 }}>
                  <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
                    <b className="small">{i + 1}. {step.title}</b>
                    {step.requiresApproval && (
                      <span className="pill small" title="人工审批门禁" style={{ display: "inline-flex", alignItems: "center", gap: 3 }}>
                        <ShieldCheck size={11} /> 审批
                      </span>
                    )}
                  </div>
                  <div className="muted small" style={{ marginTop: 4 }}>角色：{step.role}</div>
                  <p className="muted small" style={{ marginTop: 4 }}>{step.description}</p>
                </div>
              ))}
            </div>
          </div>
        ))}
      </div>

      {launchId && <DelegateTaskDialog seed={{ workflowId: launchId }} onClose={() => setLaunchId(null)} />}
    </section>
  );
}
