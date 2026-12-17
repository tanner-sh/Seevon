import type { PlanNode } from "@seevon/types";

function computeLayers(nodes: PlanNode[]): PlanNode[][] {
  const done = new Set<string>();
  const result: PlanNode[][] = [];
  while (done.size < nodes.length) {
    const wave = nodes.filter((n) => !done.has(n.id) && n.dependsOn.every((d) => done.has(d)));
    if (!wave.length) {
      result.push(nodes.filter((n) => !done.has(n.id)));
      break;
    }
    wave.forEach((n) => done.add(n.id));
    result.push(wave);
  }
  return result;
}

export interface EditorValidation {
  valid: boolean;
  errors: string[];
  layers: PlanNode[][];
}

const RESERVED_IDS = new Set(["context", "plan", "integrate", "review", "verify", "deliver"]);

export function editableNodesFromPlan(nodes: PlanNode[]): PlanNode[] {
  const writers = nodes.filter((n) => n.role === "developer" || n.role === "qa");
  const ids = new Set(writers.map((n) => n.id));
  return writers.map((n) => ({
    ...n,
    dependsOn: n.dependsOn.filter((d) => ids.has(d)),
    writePaths: [...(n.writePaths ?? [])],
    allowedPaths: [],
  }));
}

export function addEditorNode(nodes: PlanNode[], role: "developer" | "qa" = "developer"): PlanNode[] {
  const prefix = role === "qa" ? "qa" : "step";
  let idx = nodes.length + 1;
  while (nodes.some((n) => n.id === `${prefix}-${idx}`)) idx++;
  const id = `${prefix}-${idx}`;
  const next: PlanNode = {
    id,
    title: role === "qa" ? `专项测试 ${idx}` : `开发节点 ${idx}`,
    objective: role === "qa" ? "补充集成与边界测试用例" : "实现对应模块并完成自测",
    role,
    dependsOn: [],
    allowedPaths: [],
    writePaths: [role === "qa" ? "tests" : `src/${id}`],
    maxAttempts: 2,
    timeoutSeconds: 1800,
  };
  return [...nodes, next];
}

export function removeEditorNode(nodes: PlanNode[], id: string): PlanNode[] {
  return nodes
    .filter((n) => n.id !== id)
    .map((n) => ({ ...n, dependsOn: n.dependsOn.filter((d) => d !== id) }));
}

function hasCycle(nodes: PlanNode[]): boolean {
  const byId = new Map(nodes.map((n) => [n.id, n]));
  const state = new Map<string, number>(); // 1=visiting, 2=visited
  const dfs = (id: string): boolean => {
    const s = state.get(id) ?? 0;
    if (s === 1) return true;
    if (s === 2) return false;
    state.set(id, 1);
    const node = byId.get(id);
    if (node) {
      for (const dep of node.dependsOn) {
        if (byId.has(dep) && dfs(dep)) return true;
      }
    }
    state.set(id, 2);
    return false;
  };
  return nodes.some((n) => dfs(n.id));
}

export function connectDependency(
  nodes: PlanNode[],
  fromId: string,
  toId: string,
): { nodes: PlanNode[]; error: string | null } {
  if (fromId === toId) return { nodes, error: "节点不能依赖自身" };
  const target = nodes.find((n) => n.id === toId);
  if (!target || !nodes.some((n) => n.id === fromId)) {
    return { nodes, error: "目标节点不存在" };
  }
  if (target.dependsOn.includes(fromId)) {
    return { nodes, error: null };
  }
  const candidate = nodes.map((n) =>
    n.id === toId ? { ...n, dependsOn: [...n.dependsOn, fromId] } : n,
  );
  if (hasCycle(candidate)) {
    return { nodes, error: `添加 ${fromId} → ${toId} 会产生循环依赖` };
  }
  return { nodes: candidate, error: null };
}

export function disconnectDependency(nodes: PlanNode[], fromId: string, toId: string): PlanNode[] {
  return nodes.map((n) =>
    n.id === toId ? { ...n, dependsOn: n.dependsOn.filter((d) => d !== fromId) } : n,
  );
}

/** 拖拽节点至指定并行阶段列：第 0 层清空前置依赖，第 k 层默认依赖上一层中不会形成环的节点。 */
export function moveNodeToLayer(nodes: PlanNode[], nodeId: string, targetLayer: number): PlanNode[] {
  const currentLayers = computeLayers(nodes);
  if (targetLayer <= 0) {
    return nodes.map((n) => (n.id === nodeId ? { ...n, dependsOn: [] } : n));
  }
  const prevIdx = Math.min(targetLayer - 1, currentLayers.length - 1);
  const prevIds = (currentLayers[prevIdx] ?? [])
    .map((n) => n.id)
    .filter((id) => id !== nodeId);
  if (!prevIds.length) return nodes;
  const candidate = nodes.map((n) => (n.id === nodeId ? { ...n, dependsOn: prevIds } : n));
  if (!hasCycle(candidate)) return candidate;
  // 若有下游依赖冲突，自动解除目标节点指向它的反向边
  const cleaned = candidate.map((n) =>
    prevIds.includes(n.id) ? { ...n, dependsOn: n.dependsOn.filter((d) => d !== nodeId) } : n,
  );
  return hasCycle(cleaned) ? nodes : cleaned;
}

function isSafeRelPath(p: string): boolean {
  if (!p || p.length > 512 || p.trim() !== p) return false;
  if (/[\\*?\[\]:]/.test(p)) return false;
  const segs = p.split("/");
  return !segs.some((s) => ["", ".", "..", ".git", ".seevon"].includes(s.toLowerCase()));
}

function isCoveredByScopes(path: string, scopes: string[]): boolean {
  if (!scopes.length) return true;
  return scopes.some((scope) => {
    const prefix = scope.replace(/\/\*\*$/, "").replace(/\/+$/, "");
    return path === prefix || path.startsWith(prefix + "/");
  });
}

function pathsOverlap(a: string, b: string): boolean {
  const x = a.toLowerCase().replace(/\/+$/, "");
  const y = b.toLowerCase().replace(/\/+$/, "");
  return x === y || x.startsWith(y + "/") || y.startsWith(x + "/");
}

export function validateEditorGraph(nodes: PlanNode[], allowedPaths: string[] = []): EditorValidation {
  const errors: string[] = [];
  if (nodes.length < 1 || nodes.length > 8) {
    errors.push("节点数量需在 1 至 8 个之间");
  }
  const ids = new Set<string>();
  for (const n of nodes) {
    if (!/^[a-z0-9][a-z0-9-]{0,39}$/.test(n.id) || RESERVED_IDS.has(n.id)) {
      errors.push(`节点 ID 无效或与平台保留名冲突：${n.id}`);
    }
    if (ids.has(n.id)) errors.push(`节点 ID 重复：${n.id}`);
    ids.add(n.id);
    if (!n.title.trim()) errors.push(`节点 ${n.id} 缺少标题`);
    if (!n.objective?.trim()) errors.push(`节点 ${n.id} 缺少职责说明`);
    if (n.role !== "developer" && n.role !== "qa") {
      errors.push(`节点 ${n.id} 角色仅支持开发或测试`);
    }
    const wp = n.writePaths ?? [];
    if (!wp.length) {
      errors.push(`节点 ${n.id} 至少需要声明一个相对写入路径`);
    }
    for (const p of wp) {
      if (!isSafeRelPath(p) || !isCoveredByScopes(p, allowedPaths)) {
        errors.push(`节点 ${n.id} 写入路径不安全或超出授权范围：${p}`);
      }
    }
    if (n.timeoutSeconds < 10 || n.timeoutSeconds > 3600) {
      errors.push(`节点 ${n.id} 超时需在 10 至 3600 秒之间`);
    }
  }
  for (const n of nodes) {
    for (const dep of n.dependsOn) {
      if (dep === n.id) errors.push(`节点 ${n.id} 不能依赖自身`);
      else if (!ids.has(dep)) errors.push(`节点 ${n.id} 引用了不存在的依赖：${dep}`);
    }
  }
  if (hasCycle(nodes)) {
    errors.push("当前工作流存在循环依赖");
  }
  // 检查并行节点写路径重叠（互相不可达的节点对不能声明重叠写路径）
  const reachable = new Map<string, Set<string>>();
  const visit = (id: string): Set<string> => {
    const cached = reachable.get(id);
    if (cached) return cached;
    const set = new Set<string>();
    const node = nodes.find((n) => n.id === id);
    if (node) {
      for (const dep of node.dependsOn) {
        if (!ids.has(dep) || dep === id) continue;
        set.add(dep);
        for (const up of visit(dep)) set.add(up);
      }
    }
    reachable.set(id, set);
    return set;
  };
  if (!hasCycle(nodes)) {
    for (const n of nodes) visit(n.id);
    for (let i = 0; i < nodes.length; i++) {
      for (let j = i + 1; j < nodes.length; j++) {
        const a = nodes[i];
        const b = nodes[j];
        const ordered = reachable.get(a.id)?.has(b.id) || reachable.get(b.id)?.has(a.id);
        if (ordered) continue;
        for (const pa of a.writePaths ?? []) {
          for (const pb of b.writePaths ?? []) {
            if (pathsOverlap(pa, pb)) {
              errors.push(`并行节点 ${a.id} 与 ${b.id} 写入路径重叠（${pa} / ${pb}），请设为串行依赖或拆分路径`);
            }
          }
        }
      }
    }
  }
  return { valid: errors.length === 0, errors, layers: computeLayers(nodes) };
}
