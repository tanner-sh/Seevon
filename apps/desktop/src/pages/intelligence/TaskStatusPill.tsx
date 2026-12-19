import "./intelligence.css";
import type { TaskStatus } from "../../api";
import { STATUS_LABEL, STATUS_TONE } from "./taskPresentation";

/** 自主任务状态标签：圆点颜色表示状态色调，执行中的圆点带呼吸动画。 */
export function TaskStatusPill({ status, small }: { status: TaskStatus; small?: boolean }) {
  return <span className={`task-status tone-${STATUS_TONE[status]}${small ? " small" : ""}`}>{STATUS_LABEL[status]}</span>;
}
