import { useEffect, useRef, useState, type ReactNode } from "react";
import { ChevronLeft, ChevronRight, Copy, Download, Maximize, RotateCcw, ZoomIn, ZoomOut } from "lucide-react";
import { getFocusableElements } from "../lib/useOverlayFocus";
import { usePageActive } from "../state/nav";
import { Spinner } from "./common";

export interface ViewerImage {
  src: string;
  title?: string;
  onCopy?: () => void;
  onDownload?: () => void;
}

export function ViewerNavigation({ index, count, onMove }: { index: number; count: number; onMove: (step: number) => void }) {
  return (
    <div className="viewer-navigation">
      <button type="button" className="btn subtle icon" title="上一项（←）" aria-label="上一项" onClick={() => onMove(-1)}>
        <ChevronLeft size={18} />
      </button>
      <span className="small nowrap tabular-nums" aria-live="polite">{index + 1} / {count}</span>
      <button type="button" className="btn subtle icon" title="下一项（→）" aria-label="下一项" onClick={() => onMove(1)}>
        <ChevronRight size={18} />
      </button>
    </div>
  );
}

export function useViewerKeys(onClose: () => void, onMove?: (step: number) => void) {
  const dialog = useRef<HTMLElement>(null);
  const pageActive = usePageActive();
  const actions = useRef({ onClose, onMove });
  actions.current = { onClose, onMove };
  useEffect(() => {
    const element = dialog.current;
    if (!pageActive || !element) return;
    const previousFocus = document.activeElement;
    element.focus({ preventScroll: true });
    const onKey = (e: KeyboardEvent) => {
      if (e.isComposing || e.metaKey || e.ctrlKey || e.altKey) return;
      const typing = e.target instanceof HTMLElement && e.target.closest("input, textarea, select, [contenteditable=true]");
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopImmediatePropagation();
        actions.current.onClose();
      } else if (!typing && actions.current.onMove && (e.key === "ArrowLeft" || e.key === "ArrowRight")) {
        e.preventDefault();
        e.stopImmediatePropagation();
        actions.current.onMove(e.key === "ArrowLeft" ? -1 : 1);
      } else if (e.key === "Tab") {
        const controls = getFocusableElements(element);
        const first = controls[0];
        const last = controls[controls.length - 1];
        const active = document.activeElement;
        if (first && (!element.contains(active) || (e.shiftKey ? active === first || active === element : active === last))) {
          e.preventDefault();
          (e.shiftKey ? last : first).focus();
        }
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => {
      window.removeEventListener("keydown", onKey, true);
      if (previousFocus instanceof HTMLElement && previousFocus.isConnected) previousFocus.focus({ preventScroll: true });
    };
  }, [pageActive]);
  return dialog;
}

export function ImageViewer({
  images,
  index: initial,
  onClose,
  onIndexChange,
}: {
  images: ViewerImage[];
  index: number;
  onClose: () => void;
  onIndexChange?: (index: number) => void;
}) {
  const [index, setIndex] = useState(initial);
  const image = images[index];
  const count = images.length;
  const move = (step: number) => setIndex((i) => (i + step + count) % count);
  const dialog = useViewerKeys(onClose, count > 1 ? move : undefined);
  useEffect(() => {
    onIndexChange?.(index);
  }, [index, onIndexChange]);
  if (!image) return null;

  return (
    <main ref={dialog} tabIndex={-1} className="image-viewer dark-surface photo-viewer" aria-label="图片查看器">
      <header className="image-viewer-bar">
        <span className="ellipsis attachment-viewer-name" title={image.title}>{image.title || "图片预览"}</span>
        <span className="spacer" />
        {image.onCopy && (
          <button type="button" className="btn subtle icon" title="复制图片" aria-label="复制图片" onClick={image.onCopy}>
            <Copy size={16} />
          </button>
        )}
        {image.onDownload && (
          <button type="button" className="btn subtle icon" title="下载图片" aria-label="下载图片" onClick={image.onDownload}>
            <Download size={16} />
          </button>
        )}
      </header>
      <ImageViewport key={index} src={image.src} alt={image.title}>
        {count > 1 && <ViewerNavigation index={index} count={count} onMove={move} />}
      </ImageViewport>
    </main>
  );
}

type Size = { width: number; height: number };
type Point = { x: number; y: number };
type View = { zoom: number | null; rotation: number; offset: Point };
const CENTER = { x: 0, y: 0 };
const ZOOM_STEP = 1.25;
const MAX_ZOOM = 8;
const STAGE_MARGIN = 24;
const clamp = (value: number, min: number, max: number) => Math.min(Math.max(min, value), max);

export function ImageViewport({ src, alt, children }: { src: string; alt?: string; children?: ReactNode }) {
  const stage = useRef<HTMLDivElement>(null);
  const dragStart = useRef<{ pointer: number; start: Point; offset: Point } | null>(null);
  const [dragging, setDragging] = useState(false);
  const [size, setSize] = useState<Size | null>(null);
  const [viewport, setViewport] = useState<Size>({ width: 0, height: 0 });
  const [failed, setFailed] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const [view, setView] = useState<View>({ zoom: null, rotation: 0, offset: CENTER });
  const pageActive = usePageActive();

  useEffect(() => {
    const element = stage.current;
    if (!element) return;
    const measure = () => setViewport({ width: element.clientWidth, height: element.clientHeight });
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, []);

  const rotated = size && (view.rotation % 180 === 0 ? size : { width: size.height, height: size.width });
  const fit = rotated && viewport.width > 0 && viewport.height > 0
    ? Math.min(1, Math.max(1, viewport.width - STAGE_MARGIN * 2) / rotated.width, Math.max(1, viewport.height - STAGE_MARGIN * 2) / rotated.height)
    : 1;
  const scale = view.zoom ?? fit;
  const restrict = (point: Point, zoom: number): Point => {
    if (!rotated) return CENTER;
    const x = Math.max(0, (rotated.width * zoom - viewport.width) / 2);
    const y = Math.max(0, (rotated.height * zoom - viewport.height) / 2);
    return { x: clamp(point.x, -x, x), y: clamp(point.y, -y, y) };
  };
  const offset = restrict(view.offset, scale);
  const canPan = Boolean(rotated && (rotated.width * scale > viewport.width || rotated.height * scale > viewport.height));
  const minZoom = Math.min(0.1, fit);

  function zoomBy(factor: number, point = CENTER) {
    if (!size) return;
    setView((previous) => {
      const before = previous.zoom ?? fit;
      const zoom = clamp(before * factor, minZoom, MAX_ZOOM);
      const current = restrict(previous.offset, before);
      return {
        ...previous,
        zoom,
        offset: restrict({
          x: point.x - (point.x - current.x) * zoom / before,
          y: point.y - (point.y - current.y) * zoom / before,
        }, zoom),
      };
    });
  }

  const showFit = () => setView((previous) => ({ ...previous, zoom: null, offset: CENTER }));
  const showActual = () => setView((previous) => ({ ...previous, zoom: 1, offset: CENTER }));
  const handlers = useRef({ zoomBy, showFit });
  handlers.current = { zoomBy, showFit };

  useEffect(() => {
    const element = stage.current;
    if (!element) return;
    const wheel = (event: WheelEvent) => {
      if (!pageActive || !event.deltaY) return;
      event.preventDefault();
      const rect = element.getBoundingClientRect();
      const delta = event.deltaY * (event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? rect.height : 1);
      handlers.current.zoomBy(Math.exp(clamp(-delta * 0.0025, -0.6, 0.6)), {
        x: event.clientX - rect.left - rect.width / 2,
        y: event.clientY - rect.top - rect.height / 2,
      });
    };
    const key = (event: KeyboardEvent) => {
      if (!pageActive || event.isComposing || event.metaKey || event.ctrlKey || event.altKey) return;
      if (event.target instanceof HTMLElement && event.target.closest("input, textarea, select, [contenteditable=true]")) return;
      if (!["+", "=", "-", "0"].includes(event.key)) return;
      event.preventDefault();
      if (event.key === "0") handlers.current.showFit();
      else handlers.current.zoomBy(event.key === "-" ? 1 / ZOOM_STEP : ZOOM_STEP);
    };
    element.addEventListener("wheel", wheel, { passive: false });
    window.addEventListener("keydown", key);
    return () => {
      element.removeEventListener("wheel", wheel);
      window.removeEventListener("keydown", key);
    };
  }, [pageActive]);

  function stopDrag(pointer: number) {
    if (dragStart.current?.pointer !== pointer) return;
    dragStart.current = null;
    setDragging(false);
  }

  return (
    <div className="photo-workspace">
      <div
        ref={stage}
        className={`photo-stage${canPan ? " pannable" : ""}${dragging ? " dragging" : ""}`}
        onPointerDown={(e) => {
          if (!canPan || e.button !== 0 || !(e.target instanceof HTMLImageElement)) return;
          e.target.setPointerCapture(e.pointerId);
          dragStart.current = { pointer: e.pointerId, start: { x: e.clientX, y: e.clientY }, offset };
          setDragging(true);
        }}
        onPointerMove={(e) => {
          const drag = dragStart.current;
          if (drag?.pointer !== e.pointerId) return;
          const next = restrict({ x: drag.offset.x + e.clientX - drag.start.x, y: drag.offset.y + e.clientY - drag.start.y }, scale);
          setView((previous) => ({ ...previous, offset: next }));
        }}
        onPointerUp={(e) => stopDrag(e.pointerId)}
        onPointerCancel={(e) => stopDrag(e.pointerId)}
        onLostPointerCapture={(e) => stopDrag(e.pointerId)}
      >
        {!size && !failed && <Spinner label="正在加载图片…" />}
        {failed ? (
          <div className="photo-error">
            <span>图片加载失败</span>
            <button type="button" className="btn subtle" onClick={() => { setFailed(false); setAttempt((v) => v + 1); }}>重试</button>
          </div>
        ) : (
          <img
            key={attempt}
            src={src}
            alt={alt ?? ""}
            draggable={false}
            onLoad={(e) => setSize({ width: e.currentTarget.naturalWidth, height: e.currentTarget.naturalHeight })}
            onError={() => setFailed(true)}
            onDoubleClick={view.zoom === null ? showActual : showFit}
            style={size ? { width: size.width, height: size.height, transform: `translate(-50%, -50%) translate(${offset.x}px, ${offset.y}px) rotate(${view.rotation}deg) scale(${scale})` } : { visibility: "hidden" }}
          />
        )}
      </div>
      <div className="photo-tools">
        <div className="photo-control-bar" role="group" aria-label="图片操作">
          {children}
          {children && <span className="photo-control-separator" />}
          <button type="button" className="btn subtle icon" title="缩小（−）" aria-label="缩小" disabled={!size || scale <= minZoom} onClick={() => zoomBy(1 / ZOOM_STEP)}><ZoomOut size={16} /></button>
          <span className="photo-percent" aria-label="当前缩放比例">{size ? `${Math.round(scale * 100)}%` : "—"}</span>
          <button type="button" className="btn subtle icon" title="放大（+）" aria-label="放大" disabled={!size || scale >= MAX_ZOOM} onClick={() => zoomBy(ZOOM_STEP)}><ZoomIn size={16} /></button>
          <span className="photo-control-separator" />
          <button type="button" className="btn subtle icon" title="适应窗口（0）" aria-label="适应窗口" aria-pressed={view.zoom === null} disabled={!size} onClick={showFit}><Maximize size={16} /></button>
          <button type="button" className="btn subtle photo-actual" title="原始大小" aria-label="原始大小" aria-pressed={view.zoom === 1} disabled={!size} onClick={showActual}>1:1</button>
          <button type="button" className="btn subtle icon" title="向左旋转 90°" aria-label="向左旋转" disabled={!size} onClick={() => setView((previous) => ({ ...previous, rotation: (previous.rotation + 270) % 360, offset: CENTER }))}><RotateCcw size={16} /></button>
        </div>
      </div>
    </div>
  );
}
