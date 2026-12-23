import { useState } from "react";
import { api, errorMessage, type AgentProfile, type DeliverableKind, type PermissionMode, type WorkflowTemplate } from "../../api";
import { SettingsDisclosure } from "../../components/common";
import { toast } from "../../components/Toast";
import { DELIVERABLE_LABELS, PERMISSION_MODE_LABELS, ROLE_LABELS } from "./taskPresentation";
import { changeDirectory, chooseIntent, RESEARCH, REVIEW, TEAM, type Launch, type LaunchForm } from "./taskLaunch";
import { formatEffortLabel } from "./modelOptions";
import { ModelCombobox, ReasoningEffortSelect, type CatalogState } from "./ModelOptionPicker";
import { availableDeliverables } from "./workspacePreview";

interface Props {
  form: LaunchForm;
  launch: Launch;
  update: (changes: Partial<LaunchForm>) => void;
  profiles: AgentProfile[];
  effectiveProfile?: AgentProfile;
  modelCatalog: CatalogState;
  templates: WorkflowTemplate[];
  defaultPermission?: string;
  onDefault: (permission: PermissionMode) => void;
}

export function TaskLaunchOptions({
  form, launch, update, profiles, effectiveProfile, modelCatalog, templates, defaultPermission, onDefault,
}: Props) {
  const [saving, setSaving] = useState(false);
  const { team, research, checkout, local, scratch, outputs, approval, access, mr, workflowId } = launch;
  const roles = new Set(team ? ["planner", "developer", "qa", "reviewer", ...Object.keys(form.roles)] : Object.keys(form.roles));
  const outputChoices = availableDeliverables(Object.keys(DELIVERABLE_LABELS) as DeliverableKind[], scratch);
  const agentOptions = (id: string, label: string) => <>
    <option value="">{label}</option>
    {id && !profiles.some(p => p.id === id) && <option value={id}>原 Agent 不可用</option>}
    {profiles.map(p => <option key={p.id} value={p.id}>{p.name}</option>)}
  </>;

  async function saveDefault() {
    setSaving(true);
    try {
      const { config } = await api.intelligenceGetSettings();
      await api.intelligenceSaveSettings({ ...config, defaultPermissionMode: form.permission });
      onDefault(form.permission);
      toast("已更新新任务的默认权限");
    } catch (error) {
      toast(errorMessage(error), true);
    } finally {
      setSaving(false);
    }
  }

  return (
    <section className="launch-options card" aria-label="更多设置">
      <h3>执行与权限</h3>
      <div className="delegate-field-grid">
        <label className="form-field">
          <span>任务标题</span>
          <input value={form.title} placeholder="根据目标自动生成" onChange={e => update({ title: e.target.value })} />
        </label>
        <label className="form-field">
          <span>执行 Agent</span>
          <select value={form.profile} onChange={e => update({ profile: e.target.value, model: "", reasoningEffort: "" })}>
            {agentOptions(form.profile, "自动选择")}
          </select>
        </label>
        <div className="form-field">
          <span>本次模型 <small className="muted">可选</small></span>
          <ModelCombobox
            value={form.model}
            onChange={v => update({ model: v })}
            catalog={modelCatalog.catalog}
            loading={modelCatalog.loading}
            error={modelCatalog.error}
            onRefresh={() => void modelCatalog.refresh()}
            emptyOptionLabel={
              effectiveProfile?.model
                ? `继承 Agent 默认（${effectiveProfile.model}）`
                : "跟随 Agent 默认（留空）"
            }
            placeholder={effectiveProfile?.model ? `默认：${effectiveProfile.model}` : "选择或输入模型标识"}
            ariaLabel="本次任务模型"
          />
        </div>
        <label className="form-field">
          <span>思考深度 <small className="muted">可选</small></span>
          <ReasoningEffortSelect
            value={form.reasoningEffort}
            onChange={v => update({ reasoningEffort: v })}
            catalog={modelCatalog.catalog}
            selectedModel={form.model || effectiveProfile?.model}
            emptyOptionLabel={
              effectiveProfile?.reasoningEffort
                ? `继承 Agent 默认（${formatEffortLabel(effectiveProfile.reasoningEffort)}）`
                : "跟随 Agent 默认"
            }
            ariaLabel="本次任务思考深度"
          />
        </label>
        <label className="form-field">
          <span>工作位置</span>
          <select value={checkout} onChange={e => update(e.target.value === "scratch_workspace"
            ? changeDirectory("") : { checkout: e.target.value === "in_place_local" ? "in_place_local" : "isolated_worktree" })}>
            <option value="scratch_workspace">空沙箱</option>
            <option value="isolated_worktree" disabled={!form.path.trim()}>隔离副本</option>
            <option value="in_place_local" disabled={!form.path.trim() || research || workflowId === REVIEW || workflowId === TEAM || workflowId === "compare-candidates-v1"}>原目录直改</option>
          </select>
        </label>
        <label className="form-field">
          <span>本次权限</span>
          <select disabled={local} value={access.permissionMode} onChange={e => update({ permission: e.target.value as PermissionMode })}>
            {(Object.keys(PERMISSION_MODE_LABELS) as PermissionMode[]).map(mode =>
              <option key={mode} value={mode}>{PERMISSION_MODE_LABELS[mode]}</option>)}
          </select>
        </label>
      </div>
      <label className="form-field">
        <span>项目目录</span>
        <input value={form.path} placeholder="留空则不读取项目文件" onChange={e => update(changeDirectory(e.target.value))} />
      </label>
      <div className="flow-row small">
        <span className="muted">{local ? "原目录只支持逐步审批。" : research ? "只读调研不授权写入或构建。"
          : form.permission === "auto" ? "可自动运行已批准的常用构建与测试。" : "仅调整本次委托。"}</span>
        {!research && !local && defaultPermission && form.permission !== defaultPermission &&
          <button className="btn small-btn" type="button" disabled={saving} onClick={() => void saveDefault()}>
            {saving ? "保存中…" : "设为默认权限"}
          </button>}
      </div>
      {!research && <label className="form-field">
        <span>工作流模板</span>
        <select disabled={launch.custom} value={workflowId} onChange={e => {
          const template = templates.find(item => item.id === e.target.value);
          if (template) update(chooseIntent(template.track === "governed_workflow" ? "team" : "build", template));
        }}>
          {launch.missing && <option value={workflowId}>{workflowId}（不可用）</option>}
          {templates.filter(t => t.id !== RESEARCH).map(t => <option key={t.id} value={t.id}>{t.name}</option>)}
        </select>
      </label>}

      {(team || Object.keys(launch.input.spec.roleProfiles).length > 0) && <SettingsDisclosure title="分工与范围" defaultOpen={workflowId === TEAM}
        description={launch.custom ? "沿用自定义流程" : "未指定角色时使用默认 Agent"}>
        <div className="delegate-field-grid">
          {Array.from(roles).map(role => <label className="form-field" key={role}>
            <span>{ROLE_LABELS[role] ?? role}</span>
            <select value={form.roles[role] ?? ""} onChange={e => update({ roles: { ...form.roles, [role]: e.target.value } })}>
              {agentOptions(form.roles[role], "使用默认 Agent")}
            </select>
          </label>)}
          {team && <label className="form-field">
            <span>并发上限</span>
            <select value={form.parallel} onChange={e => update({ parallel: Number(e.target.value) })}>
              {Array.from(new Set([1, 2, form.parallel])).map(n => <option key={n} value={n}>{n} 个节点</option>)}
            </select>
          </label>}
        </div>
        {team && <label className="checkbox small">
          <input type="checkbox" disabled={workflowId === TEAM} checked={launch.needsPlan}
            onChange={e => update({ plan: e.target.checked, interaction: "build" })} />
          执行前审批方案
        </label>}
      </SettingsDisclosure>}
      {(team || form.allowed) && <label className="form-field">
        <span>允许写入的相对路径</span>
        <textarea rows={2} value={form.allowed} placeholder="每行一个目录或文件，留空沿用工作区范围"
          onChange={e => update({ allowed: e.target.value })} />
      </label>}

      <SettingsDisclosure title="独立验收" defaultOpen={!!form.commands || !!form.criteria}
        description={research ? "核验回答和零改动" : "验收标准与已批准的命令"}>
        <label className="form-field">
          <span>验收标准</span>
          <textarea rows={2} value={form.criteria} placeholder="每行一条" onChange={e => update({ criteria: e.target.value })} />
        </label>
        {(!research || form.commands) && <label className="form-field">
          <span>独立验收命令</span>
          <textarea rows={2} value={form.commands} placeholder="例如 cargo test --workspace"
            onChange={e => update({ commands: e.target.value })} />
          <small className="muted">每行一条。参数含空格时使用 JSON 字符串数组。留空则由项目规则决定。</small>
        </label>}
      </SettingsDisclosure>
      <SettingsDisclosure title="交付" defaultOpen={mr} description={approval.deliveryRequired ? "交付前确认" : "验收后自动归档"}>
        {!research && <fieldset className="delegate-choice-group">
          <legend>期望交付物</legend>
          <div className="delegate-checks">
            {outputChoices.map(kind => <label key={kind} className="checkbox small">
              <input type="checkbox" checked={outputs.includes(kind)} disabled={outputs.length === 1 && outputs[0] === kind}
                onChange={e => update({ outputs: e.target.checked ? [...outputs, kind] : outputs.filter(k => k !== kind) })} />
              {DELIVERABLE_LABELS[kind]}
            </label>)}
          </div>
        </fieldset>}
        {mr && <div className="delegate-field-grid">
          <label className="form-field">
            <span>GitLab 项目路径</span>
            <input value={form.project} placeholder="group/project" onChange={e => update({ project: e.target.value })} />
          </label>
          <label className="form-field">
            <span>MR 目标分支</span>
            <input value={form.branch} placeholder="创建 MR 时确认" onChange={e => update({ branch: e.target.value })} />
          </label>
        </div>}
        <label className="checkbox small">
          <input type="checkbox" checked={approval.deliveryRequired} disabled={access.mustConfirm}
            onChange={e => update({ delivery: e.target.checked })} />
          交付前人工确认
        </label>
        <p className="muted small">自动归档不会应用补丁、推送或对外发布。</p>
      </SettingsDisclosure>
    </section>
  );
}
