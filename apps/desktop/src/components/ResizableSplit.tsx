import { useEffect, useId, useLayoutEffect, useRef, useState, type CSSProperties, type PointerEvent, type ReactNode } from "react";

const DEFAULT_WIDTH = 360;
const MIN_LIST_WIDTH = 260;
const MAX_LIST_WIDTH = 720;
const MIN_DETAIL_WIDTH = 420;
const DIVIDER_WIDTH = 8;
const KEY_STEP = 16;

interface Drag {
  pointerId: number;
  startX: number;
  startWidth: number;
  width: number;
}

interface Props {
  paneKey: string;
  label: string;
  list: ReactNode;
  children: ReactNode;
  className?: string;
  listClassName?: string;
}

function readWidth(key: string) {
  try {
    const saved = Number(localStorage.getItem(key));
    if (Number.isFinite(saved) && saved > 0) return Math.min(saved, MAX_LIST_WIDTH);
  } catch {
    // 本地存储不可用时使用默认宽度。
  }
  return DEFAULT_WIDTH;
}

export function ResizableSplit({ paneKey, label, list, children, className, listClassName }: Props) {
  const storageKey = `seevon.split-width.${paneKey}`;
  const listId = useId();
  const root = useRef<HTMLDivElement>(null);
  const drag = useRef<Drag | null>(null);
  const [available, setAvailable] = useState(DEFAULT_WIDTH + MIN_DETAIL_WIDTH + DIVIDER_WIDTH);
  const [preferred, setPreferred] = useState(() => readWidth(storageKey));
  const [dragWidth, setDragWidth] = useState<number | null>(null);

  useEffect(() => {
    setPreferred(readWidth(storageKey));
  }, [storageKey]);

  useLayoutEffect(() => {
    const element = root.current;
    if (!element) return;
    const measure = () => {
      // 保留页切走时宽度为 0，回来后再按窗口宽度重新计算。
      if (element.clientWidth > 0) setAvailable(element.clientWidth);
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, []);

  const paneSpace = Math.max(0, available - DIVIDER_WIDTH);
  const min = Math.min(MIN_LIST_WIDTH, Math.floor(paneSpace / 2));
  const max = Math.max(min, Math.min(MAX_LIST_WIDTH, paneSpace - MIN_DETAIL_WIDTH));
  const clamp = (width: number) => Math.min(max, Math.max(min, Math.round(width)));
  const width = clamp(dragWidth ?? preferred);
  const detailCompact = paneSpace - width < 620;

  const save = (next: number) => {
    setPreferred(next);
    try {
      localStorage.setItem(storageKey, String(next));
    } catch {
      // 本地存储不可用时仍可在当前页面调整宽度。
    }
  };

  const start = (event: PointerEvent<HTMLDivElement>) => {
    if (event.button !== 0 || drag.current || min === max) return;
    event.currentTarget.focus({ preventScroll: true });
    event.currentTarget.setPointerCapture(event.pointerId);
    drag.current = { pointerId: event.pointerId, startX: event.clientX, startWidth: width, width };
    setDragWidth(width);
  };

  const move = (event: PointerEvent<HTMLDivElement>) => {
    const current = drag.current;
    if (current?.pointerId !== event.pointerId) return;
    current.width = clamp(current.startWidth + event.clientX - current.startX);
    setDragWidth(current.width);
  };

  const finish = (event: PointerEvent<HTMLDivElement>, commit: boolean) => {
    const current = drag.current;
    if (current?.pointerId !== event.pointerId) return;
    drag.current = null;
    setDragWidth(null);
    if (commit && current.width !== current.startWidth) save(clamp(current.width));
  };

  return (
    <div
      ref={root}
      className={["split", className, detailCompact && "split-detail-compact", dragWidth !== null && "split-resizing"].filter(Boolean).join(" ")}
      style={{ "--split-list-width": `${width}px`, "--split-divider-width": `${DIVIDER_WIDTH}px` } as CSSProperties}
    >
      <aside id={listId} aria-label={label} className={listClassName ? `list-pane ${listClassName}` : "list-pane"}>{list}</aside>
      <div
        className="split-divider"
        role="separator"
        tabIndex={0}
        aria-label={`调整${label}宽度`}
        aria-controls={listId}
        aria-orientation="vertical"
        aria-valuemin={min}
        aria-valuemax={max}
        aria-valuenow={width}
        title="拖动调整列表宽度，双击恢复默认"
        onPointerDown={start}
        onPointerMove={move}
        onPointerUp={(event) => finish(event, true)}
        onPointerCancel={(event) => finish(event, false)}
        onLostPointerCapture={(event) => finish(event, false)}
        onDoubleClick={() => save(DEFAULT_WIDTH)}
        onKeyDown={(event) => {
          if (event.metaKey || event.ctrlKey || event.altKey || drag.current) return;
          let next: number;
          switch (event.key) {
            case "ArrowLeft": next = clamp(width - KEY_STEP); break;
            case "ArrowRight": next = clamp(width + KEY_STEP); break;
            case "Home": next = min; break;
            case "End": next = max; break;
            case "Enter": next = DEFAULT_WIDTH; break;
            default: return;
          }
          event.preventDefault();
          if (event.key === "Enter" || next !== width) save(next);
        }}
      />
      {children}
    </div>
  );
}
