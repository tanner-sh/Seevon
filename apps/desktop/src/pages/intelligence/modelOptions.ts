import type {
  AgentProfile,
  ProviderModelCatalog,
  ProviderModelOption,
  ReasoningEffortOption,
} from "../../api";

export const GENERIC_EFFORT_OPTIONS: ReasoningEffortOption[] = [
  { value: "low", label: "低 (low)", description: "快速响应与常规改动" },
  { value: "medium", label: "中 (medium)", description: "日常开发默认均衡档位" },
  { value: "high", label: "高 (high)", description: "复杂推理与跨文件修改" },
  { value: "max", label: "最大 (max)", description: "高难度问题与深度分析" },
];

const EFFORT_SHORT_LABELS: Record<string, string> = {
  off: "关闭",
  none: "关闭",
  minimal: "极低",
  low: "低",
  medium: "中",
  high: "高",
  xhigh: "极高",
  max: "最大",
  ultra: "超高",
  persistent: "持久深度",
};

export function formatEffortLabel(
  value: string | null | undefined,
  options?: ReasoningEffortOption[],
): string {
  const trimmed = value?.trim();
  if (!trimmed) return "";
  const matched = options?.find((o) => o.value === trimmed);
  if (matched?.label) return matched.label;
  return EFFORT_SHORT_LABELS[trimmed.toLowerCase()] ?? trimmed;
}

export function findCatalogModel(
  catalog: ProviderModelCatalog | null | undefined,
  modelId: string | null | undefined,
): ProviderModelOption | undefined {
  const trimmed = modelId?.trim();
  if (!catalog || !trimmed) return undefined;
  return (
    catalog.models.find((m) => m.id === trimmed) ??
    catalog.models.find((m) => m.id.toLowerCase() === trimmed.toLowerCase()) ??
    catalog.models.find((m) => m.label.toLowerCase() === trimmed.toLowerCase())
  );
}

/** 根据当前模型与探测目录计算可选思考深度列表，并确保已有自定义值不丢失。 */
export function resolveEffortOptions(
  catalog: ProviderModelCatalog | null | undefined,
  modelId: string | null | undefined,
  currentEffort?: string | null,
): ReasoningEffortOption[] {
  const matchedModel = findCatalogModel(catalog, modelId);
  const defaultModel = catalog?.models.find((m) => m.isDefault);
  let base: ReasoningEffortOption[];
  if (matchedModel && matchedModel.supportedReasoningEfforts.length > 0) {
    base = matchedModel.supportedReasoningEfforts;
  } else if (catalog && catalog.reasoningEfforts.length > 0) {
    base = catalog.reasoningEfforts;
  } else if (!modelId?.trim() && defaultModel && defaultModel.supportedReasoningEfforts.length > 0) {
    base = defaultModel.supportedReasoningEfforts;
  } else {
    base = GENERIC_EFFORT_OPTIONS;
  }

  const trimmed = currentEffort?.trim();
  if (trimmed && !base.some((o) => o.value === trimmed)) {
    return [
      ...base,
      { value: trimmed, label: `${formatEffortLabel(trimmed)}（当前值）`, description: null },
    ];
  }
  return base;
}

export function filterModelOptions(
  models: ProviderModelOption[],
  query: string,
): ProviderModelOption[] {
  const term = query.trim().toLowerCase();
  if (!term) return models;
  return models.filter(
    (m) =>
      m.id.toLowerCase().includes(term) ||
      m.label.toLowerCase().includes(term) ||
      (m.group ?? "").toLowerCase().includes(term) ||
      (m.description ?? "").toLowerCase().includes(term),
  );
}

/** 镜像后端 `resolve_profile_for_role`：当任务未显式指定 Profile 时解析默认生效的已启用 Profile。 */
export function resolveEffectiveProfile(
  profiles: AgentProfile[],
  explicitId: string | null | undefined,
): AgentProfile | undefined {
  const enabled = profiles.filter((p) => p.enabled);
  const id = explicitId?.trim();
  if (id) {
    return enabled.find((p) => p.id === id);
  }
  return enabled.find((p) => p.roleDefault === "developer") ?? enabled[0];
}
