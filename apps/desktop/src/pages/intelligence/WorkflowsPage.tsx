import "./intelligence.css";
import { PageHeader } from "../../components/PageHeader";
import { useEffect, useState } from "react";
import { GitBranch, Play, ShieldCheck, Sliders, Sparkles } from "lucide-react";
import { api, errorMessage, type PlanNode, type WorkflowTemplate } from "../../api";
import { ErrorBox, Skeleton } from "../../components/common";
import { DelegateTaskDialog } from "./DelegateTaskDialog";
import { WorkflowEditor } from "./WorkflowEditor";
import { DELIVERABLE_LABELS, ROLE_LABELS, TRACK_LABELS } from "./taskPresentation";

/** 双轨工作流模板页（PRD §4.2 / §5.2 / §9.2：覆盖极速会话快轨与多角色并行 DAG 治理工作流）。 */
export function WorkflowsPage() {
  const [templates, setTemplates] = useState<WorkflowTemplate[] | null>(null);
  const [launchTpl, setLaunchTpl] = useState<{
    workflowId: string;
    track: "fast_thread" | "governed_workflow";
    objective?: string;
    customNodes?: PlanNode[];
  } | null>(null);
  const [editorNodes, setEditorNodes] = useState<PlanNode[] | null>(null);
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
      <PageHeader
        title="工作流"
        description="内置交互快轨（Fast Thread）、多角色治理 DAG、同题多方案比较与拖拽式自定义编排。并行工作流会自动分配独立 Git Worktree 并在集成后强制重跑平台独立验收。"
        actions={
          <button
            type="button"
            className="btn primary"
            onClick={() =>
              setEditorNodes([
                {
                  id: "backend",
                  title: "后端模块开发",
                  objective: "实现接口与核心逻辑",
                  role: "developer",
                  dependsOn: [],
                  allowedPaths: [],
                  writePaths: ["crates"],
                  maxAttempts: 2,
                  timeoutSeconds: 1800,
                },
                {
                  id: "frontend",
                  title: "前端界面开发",
                  objective: "实现页面与状态联调",
                  role: "developer",
                  dependsOn: [],
                  allowedPaths: [],
                  writePaths: ["apps"],
                  maxAttempts: 2,
                  timeoutSeconds: 1800,
                },
              ])
            }
          >
            <Sliders size={14} /> 拖拽式自定义编排
          </button>
        }
      />

      {error && <ErrorBox message={error} onRetry={() => setAttempt((n) => n + 1)} />}
      {!templates && !error && <Skeleton lines={3} />}
      {templates?.length === 0 && (
        <div className="empty">
          <GitBranch size={28} />
          <p>暂无工作流模板</p>
        </div>
      )}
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
              <button
                type="button"
                className="btn"
                onClick={() =>
                  setLaunchTpl({ workflowId: tpl.id, track: tpl.track ?? "fast_thread" })
                }
              >
                <Play size={14} /> 使用模板创建任务
              </button>
            </div>
            <p className="card-note">{tpl.description}</p>
            {tpl.defaultDeliverables.length > 0 && (
              <div className="composer-chips workflow-deliverables">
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

      {editorNodes && (
        <WorkflowEditor
          title="拖拽式自定义工作流编排"
          initialSummary="自定义多节点并行协作流程"
          initialNodes={editorNodes}
          submitLabel="以此流程创建任务"
          onClose={() => setEditorNodes(null)}
          onSubmit={(summary, nodes) => {
            setEditorNodes(null);
            setLaunchTpl({
              workflowId: "dynamic-v1",
              track: "governed_workflow",
              objective: summary,
              customNodes: nodes,
            });
          }}
        />
      )}

      {launchTpl && (
        <DelegateTaskDialog
          seed={{
            workflowId: launchTpl.workflowId,
            track: launchTpl.track,
            objective: launchTpl.objective,
            customNodes: launchTpl.customNodes,
          }}
          onClose={() => setLaunchTpl(null)}
        />
      )}
    </section>
  );
}
