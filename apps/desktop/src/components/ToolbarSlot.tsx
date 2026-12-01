import { createContext, useContext, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { usePageActive } from "../state/nav";

/**
 * 主窗口顶栏中留给当前页面的位置（侧栏开关之后、网页登录提示之前）。
 * undefined：所在窗口没有顶栏；null：顶栏尚未挂载。
 */
export const ToolbarSlotContext = createContext<HTMLElement | null | undefined>(undefined);

/**
 * 把页面级控件（例如 Jira、Confluence 的分段切换）放进主窗口顶栏，省掉页面内单独的一条工具栏。
 * 只有当前显示的页面会占用顶栏；没有顶栏的窗口在原位显示为页面工具栏。
 */
export function ToolbarPortal({ children }: { children: ReactNode }) {
  const slot = useContext(ToolbarSlotContext);
  const active = usePageActive();
  if (slot === undefined) return <div className="hub-bar">{children}</div>;
  if (!slot || !active) return null;
  return createPortal(children, slot);
}
