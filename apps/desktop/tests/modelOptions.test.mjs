import test from "node:test";
import assert from "node:assert/strict";
import {
  filterModelOptions,
  formatEffortLabel,
  GENERIC_EFFORT_OPTIONS,
  resolveEffectiveProfile,
  resolveEffortOptions,
} from "../src/pages/intelligence/modelOptions.ts";

const codexCatalog = {
  providerType: "codex_cli",
  source: "dynamic",
  models: [
    {
      id: "gpt-demo-1",
      label: "GPT Demo 1",
      description: "Primary model",
      group: null,
      isDefault: true,
      defaultReasoningEffort: "medium",
      supportedReasoningEfforts: [
        { value: "low", label: "低" },
        { value: "medium", label: "中" },
        { value: "xhigh", label: "极高" },
      ],
    },
    {
      id: "gpt-demo-2",
      label: "GPT Demo 2",
      description: "Fast model",
      group: null,
      isDefault: false,
      defaultReasoningEffort: "low",
      supportedReasoningEfforts: [
        { value: "low", label: "低" },
        { value: "high", label: "高" },
      ],
    },
  ],
  reasoningEfforts: [],
  fetchedAt: 1,
};

const dshCatalog = {
  providerType: "deepseek_harness",
  source: "dynamic",
  models: [
    {
      id: "deepseek-v4-flash",
      label: "DeepSeek-V4.1-Flash",
      description: null,
      group: "DeepSeek API",
      isDefault: true,
      defaultReasoningEffort: null,
      supportedReasoningEfforts: [],
    },
    {
      id: "deepseek-v4-pro",
      label: "DeepSeek-V4-Pro",
      description: "Stronger reasoning",
      group: "DeepSeek API",
      isDefault: false,
      defaultReasoningEffort: null,
      supportedReasoningEfforts: [],
    },
  ],
  reasoningEfforts: [
    { value: "off", label: "Off" },
    { value: "low", label: "Low" },
    { value: "high", label: "High" },
    { value: "max", label: "Max" },
  ],
  fetchedAt: 1,
};

test("resolveEffortOptions 按模型专属档位、会话级档位与通用预设顺序回退并保留自定义值", () => {
  assert.deepEqual(
    resolveEffortOptions(codexCatalog, "gpt-demo-2").map((o) => o.value),
    ["low", "high"],
  );
  assert.deepEqual(
    resolveEffortOptions(codexCatalog, "").map((o) => o.value),
    ["low", "medium", "xhigh"],
  );
  assert.deepEqual(
    resolveEffortOptions(dshCatalog, "deepseek-v4-pro").map((o) => o.value),
    ["off", "low", "high", "max"],
  );
  assert.deepEqual(
    resolveEffortOptions(null, "").map((o) => o.value),
    GENERIC_EFFORT_OPTIONS.map((o) => o.value),
  );
  const withCustom = resolveEffortOptions(dshCatalog, "deepseek-v4-pro", "ultra");
  assert.equal(withCustom.at(-1)?.value, "ultra");
  assert.match(withCustom.at(-1)?.label ?? "", /超高/);
});

test("filterModelOptions 支持按 ID、名称、分组与描述过滤", () => {
  assert.equal(filterModelOptions(dshCatalog.models, "pro").length, 1);
  assert.equal(filterModelOptions(dshCatalog.models, "DeepSeek API").length, 2);
  assert.equal(filterModelOptions(dshCatalog.models, "reasoning")[0]?.id, "deepseek-v4-pro");
  assert.equal(filterModelOptions(dshCatalog.models, "").length, 2);
});

test("resolveEffectiveProfile 与后端角色回退顺序一致", () => {
  const profiles = [
    { id: "p-disabled", enabled: false, roleDefault: "developer" },
    { id: "p-qa", enabled: true, roleDefault: "qa" },
    { id: "p-dev", enabled: true, roleDefault: "developer" },
  ];
  assert.equal(resolveEffectiveProfile(profiles, "p-qa")?.id, "p-qa");
  assert.equal(resolveEffectiveProfile(profiles, "")?.id, "p-dev");
  assert.equal(resolveEffectiveProfile(profiles, "p-disabled"), undefined);
  assert.equal(formatEffortLabel("xhigh"), "极高");
});
