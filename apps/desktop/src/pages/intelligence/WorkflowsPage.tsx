import { useEffect, useState } from "react";
import { GitBranch, Play, ShieldCheck, Sparkles } from "lucide-react";
import { api, errorMessage, type WorkflowTemplate } from "../../api";
import { ErrorBox, Skeleton } from "../../components/common";
import { DelegateTaskDialog } from "./DelegateTaskDialog";
import { DELIVERABLE_LABELS, ROLE_LABELS, TRACK_LABELS } from "./taskPresentation";

/** 双轨工作流模板页（PRD §4.2 / §5.2 / §9.2：覆盖极速会话快轨与多角色并行 DAG 治理工作流）。 */
export function WorkflowsPage() {
  const [templates, setTemplates] = useState<WorkflowTemplate[] | null>(null);
  const [launchTpl, setLaunchTpl] = useState<WorkflowTemplate | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    let active = true;
    setError(null);
    api.workflowTemplates().then(
      (list) => {
        if (active) setTemplates(list);
      },
      (e) => {
        if (active) setError(errorMessage(e));
      },
    );
    return () => {
      active = false;
    };
  }, [attempt]);

  return (
    <section className="page">
      <header className="page-header">
        <div>
          <h1>工作流</h1>
          <p className="muted small">
            内置交互快轨（Fast Thread）与多角色治理 DAG 模板。并行工作流会自动为各节点分配独立 Git Worktree 并在集成后强制重跑 D-10 独立验收。
          </p>
        </div>
      </header>

      {error && <ErrorBox message={error} onRetry={() => setAttempt((n) => n + 1)} />}
      {!templates && !error && <Skeleton lines={3} />}
      {templates?.length === 0 && <p className="empty">暂无工作流模板</p>}
      {templates?.map((tpl) => {
        const track = tpl.track ?? "fast_thread";
        return (
          <div key={tpl.id} className="card">
            <div className="card-title">
              <h2>
                {track === "fast_thread" ? <Sparkles size={16} /> : <GitBranch size={16} />}
                {tpl.name}
                <span className={`tone-chip ${track === "fast_thread" ? "info" : "ok"}`}>
                  {TRACK_LABELS[track]}
                </span>
                <span className="pill small">v{tpl.version}</span>
              </h2>
              <button className="btn primary" onClick={() => setLaunchTpl(tpl)}>
                <Play size={14} /> 使用模板创建任务
              </button>
            </div>
            <p className="card-note">{tpl.description}</p>
            {tpl.defaultDeliverables.length > 0 && (
              <div className="composer-chips" style={{ marginBottom: 8 }}>
                <span className="muted small">默认交付物：</span>
                {tpl.defaultDeliverables.map((d) => (
                  <span key={d} className="pill small">{DELIVERABLE_LABELS[d] ?? d}</span>
                ))}
              </div>
            )}
            <div className="workflow-steps">
              {tpl.steps.map((step, i) => (
                <div key={step.id} className="workflow-step">
                  <div className="workflow-step-head">
                    <b className="small">{i + 1}. {step.title}</b>
                    {step.requiresApproval && (
                      <span className="tone-chip warn" title="此步骤需要人工审批">
                        <ShieldCheck size={11} /> 审批
                      </span>
                    )}
                  </div>
                  <div className="muted small">
                    角色：{ROLE_LABELS[step.role] ?? step.role}
                    {step.dependsOn && step.dependsOn.length > 0 ? ` · 依赖：${step.dependsOn.join(", ")}` : ""}
                  </div>
                  <p className="muted small">{step.description}</p>
                </div>
              ))}
            </div>
          </div>
        );
      })}

      {launchTpl && (
        <DelegateTaskDialog
          seed={{ workflowId: launchTpl.id, track: launchTpl.track ?? "fast_thread" }}
          onClose={() => setLaunchTpl(null)}
        />
      )}
    </section>
  );
}
