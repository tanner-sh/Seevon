import { useContext, type ReactNode } from "react";
import { Info } from "lucide-react";
import { ToolbarPortal, ToolbarSlotContext } from "./ToolbarSlot";

/**
 * 页面标题区。主窗口的标题显示在顶栏（见 App 的 pageTitle），这里只把标题旁的信息（meta）、
 * 说明（悬停 ⓘ 查看）和操作按钮放进顶栏，内容区直接从数据开始；
 * 没有顶栏的窗口在页面顶部显示一行紧凑的标题。
 */
export function PageHeader({ title, description, meta, actions }: { title: string; description?: string; meta?: ReactNode; actions?: ReactNode }) {
  const slot = useContext(ToolbarSlotContext);
  if (slot === undefined) {
    return (
      <header className="page-header">
        <div className="page-header-text">
          <h1>{title}</h1>
          {meta && <div className="page-header-meta">{meta}</div>}
          {description && <p className="muted small">{description}</p>}
        </div>
        {actions && <div className="row-actions">{actions}</div>}
      </header>
    );
  }
  return (
    <ToolbarPortal>
      {meta && <div className="toolbar-meta">{meta}</div>}
      {(actions || description) && (
        <div className="toolbar-actions">
          {description && (
            <span className="toolbar-info" title={description} aria-label={description}>
              <Info size={14} />
            </span>
          )}
          {actions}
        </div>
      )}
    </ToolbarPortal>
  );
}
