import { useCallback, useEffect, useRef, type KeyboardEvent as ReactKeyboardEvent, type RefObject } from "react";

export const FOCUSABLE_SELECTOR = [
  "a[href]",
  "button:not([disabled])",
  "input:not([disabled]):not([type='hidden'])",
  "select:not([disabled])",
  "textarea:not([disabled])",
  "audio[controls]",
  "video[controls]",
  "[contenteditable]:not([contenteditable='false'])",
  "embed",
  "iframe",
  "[tabindex]:not([tabindex='-1'])",
].join(", ");

/** 返回容器内当前可见、可聚焦的元素列表。 */
export function getFocusableElements(container: HTMLElement): HTMLElement[] {
  return Array.from(container.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR)).filter(
    (element) => element.getClientRects().length > 0 && !element.hasAttribute("inert"),
  );
}

let activeModalCount = 0;

/** 当前是否存在活跃的模态对话框/命令面板（用于屏蔽背景窗口快捷键）。 */
export function hasActiveModal(): boolean {
  if (activeModalCount > 0) return true;
  if (typeof document === "undefined") return false;
  return Array.from(document.querySelectorAll<HTMLElement>('[role="dialog"][aria-modal="true"]')).some(
    (element) => element.getClientRects().length > 0,
  );
}

export interface UseOverlayFocusOptions {
  /** 浮层是否打开（默认 true，适合挂载即打开的弹窗）。 */
  open?: boolean;
  /** 浮层根容器 ref（建议带 tabIndex={-1} 作为回退聚焦目标）。 */
  containerRef: RefObject<HTMLElement | null>;
  /** 打开时优先聚焦的元素 ref。 */
  initialFocusRef?: RefObject<HTMLElement | null>;
  /** 打开时按选择器查找的首个聚焦元素（优先级低于 initialFocusRef）。 */
  initialFocusSelector?: string;
  /** 是否限制 Tab 焦点循环在容器内（默认 true）。 */
  trapFocus?: boolean;
  /** 是否计入全局活跃模态层（默认 true）。 */
  isModal?: boolean;
  /** 关闭/卸载时是否将焦点归还触发入口（默认 true）。 */
  restoreFocus?: boolean;
  /** 按下 Esc 且未被子组件阻止时的关闭回调。 */
  onEscape?: () => void;
}

/**
 * 统一管理浮层焦点进入、Tab 循环陷阱、Esc 关闭、关闭后归还焦点与全局活跃模态计数。
 */
export function useOverlayFocus({
  open = true,
  containerRef,
  initialFocusRef,
  initialFocusSelector,
  trapFocus = true,
  isModal = true,
  restoreFocus = true,
  onEscape,
}: UseOverlayFocusOptions) {
  const onEscapeRef = useRef(onEscape);
  onEscapeRef.current = onEscape;

  useEffect(() => {
    if (!open) return;
    const container = containerRef.current;
    if (!container) return;

    const previous = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    if (isModal) activeModalCount += 1;

    let target: HTMLElement = container;
    const explicit = initialFocusRef?.current;
    if (explicit && explicit.getClientRects().length > 0) {
      target = explicit;
    } else if (initialFocusSelector) {
      const matched = Array.from(container.querySelectorAll<HTMLElement>(initialFocusSelector)).find(
        (el) => el.getClientRects().length > 0,
      );
      if (matched) target = matched;
    }
    target.focus({ preventScroll: true });

    return () => {
      if (isModal) activeModalCount = Math.max(0, activeModalCount - 1);
      if (restoreFocus && previous && previous.isConnected) {
        previous.focus({ preventScroll: true });
      }
    };
  }, [open, containerRef, initialFocusRef, initialFocusSelector, isModal, restoreFocus]);

  const onKeyDown = useCallback(
    (event: ReactKeyboardEvent<HTMLElement>) => {
      if (event.nativeEvent.isComposing) return;
      if (event.key === "Escape" && !event.defaultPrevented) {
        onEscapeRef.current?.();
        return;
      }
      if (!trapFocus || event.key !== "Tab") return;
      const container = containerRef.current;
      if (!container) return;

      const focusable = getFocusableElements(container);
      if (focusable.length === 0) {
        event.preventDefault();
        container.focus({ preventScroll: true });
        return;
      }

      const first = focusable[0];
      const last = focusable[focusable.length - 1];
      const active = document.activeElement;

      if (!container.contains(active)) {
        event.preventDefault();
        (event.shiftKey ? last : first).focus({ preventScroll: true });
        return;
      }

      if (event.shiftKey && (active === first || active === container)) {
        event.preventDefault();
        last.focus({ preventScroll: true });
      } else if (!event.shiftKey && active === last) {
        event.preventDefault();
        first.focus({ preventScroll: true });
      }
    },
    [containerRef, trapFocus],
  );

  return { onKeyDown };
}
