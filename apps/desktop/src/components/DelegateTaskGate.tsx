import { lazy, Suspense } from "react";
import type {
  CheckoutMode,
  ExecutionTrack,
  InteractionMode,
  PermissionMode,
  PlanNode,
  Task,
  TaskSource,
  TaskStatus,
} from "../api";
import { useSettings } from "../state/settings";

export interface DelegateSeed {
  title?: string;
  objective?: string;
  source?: TaskSource;
  workflowId?: string;
  contextRefs?: string[];
  track?: ExecutionTrack;
  interactionMode?: InteractionMode;
  permissionMode?: PermissionMode;
  checkoutMode?: CheckoutMode;
  workspacePath?: string;
  defaultProfileId?: string | null;
  model?: string | null;
  reasoningEffort?: string | null;
  customNodes?: PlanNode[];
}

export interface DelegateTaskDialogProps {
  seed?: DelegateSeed;
  draft?: Task;
  onClose: () => void;
  onSaved?: (task: Task) => void;
}

const LazyDelegateTaskDialog = lazy(() =>
  import("../pages/intelligence/DelegateTaskDialog").then((m) => ({ default: m.DelegateTaskDialog })),
);

const LazyTaskStatusPill = lazy(() =>
  import("../pages/intelligence/TaskStatusPill").then((m) => ({ default: m.TaskStatusPill })),
);

export function DelegateTaskGate(props: DelegateTaskDialogProps) {
  const { intelligenceEnabled } = useSettings();
  if (!intelligenceEnabled) return null;
  return (
    <Suspense fallback={null}>
      <LazyDelegateTaskDialog {...props} />
    </Suspense>
  );
}

export function TaskStatusPillGate(props: { status: TaskStatus; small?: boolean }) {
  const { intelligenceEnabled } = useSettings();
  if (!intelligenceEnabled) return null;
  return (
    <Suspense fallback={null}>
      <LazyTaskStatusPill {...props} />
    </Suspense>
  );
}
