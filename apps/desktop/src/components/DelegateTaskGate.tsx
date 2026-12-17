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
  customNodes?: PlanNode[];
}

export interface DelegateTaskDialogProps {
  seed?: DelegateSeed;
  draft?: Task;
  onClose: () => void;
  onSaved?: (task: Task) => void;
}

const LazyDelegateTaskDialog = __SEEVON_INTELLIGENCE__
  ? lazy(() => import("../pages/intelligence/DelegateTaskDialog").then((m) => ({ default: m.DelegateTaskDialog })))
  : null;

const LazyTaskStatusPill = __SEEVON_INTELLIGENCE__
  ? lazy(() => import("../pages/intelligence/TaskStatusPill").then((m) => ({ default: m.TaskStatusPill })))
  : null;

export function DelegateTaskGate(props: DelegateTaskDialogProps) {
  if (!__SEEVON_INTELLIGENCE__ || !LazyDelegateTaskDialog) return null;
  return (
    <Suspense fallback={null}>
      <LazyDelegateTaskDialog {...props} />
    </Suspense>
  );
}

export function TaskStatusPillGate(props: { status: TaskStatus; small?: boolean }) {
  if (!__SEEVON_INTELLIGENCE__ || !LazyTaskStatusPill) return null;
  return (
    <Suspense fallback={null}>
      <LazyTaskStatusPill {...props} />
    </Suspense>
  );
}
