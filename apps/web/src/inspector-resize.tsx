import { useState, type CSSProperties } from "react";

const STORAGE_KEY = "o11y.logInspectorWidth";
const DEFAULT_WIDTH = 380;
/** Fits the heading: level, title, a truncated row position and three controls. */
const MIN_WIDTH = 340;
/** The results table keeps at least this much room beside the facets. */
const MIN_RESULTS = 360;
const FACETS = 220;
const STEP = 24;

const clamp = (width: number, container: number) =>
  Math.round(Math.max(MIN_WIDTH, Math.min(width, Math.max(MIN_WIDTH, container - FACETS - MIN_RESULTS))));

/**
 * The record inspector's width: a per-viewer convenience, remembered in this browser only
 * when storage is available. Returns the workspace style that sizes the column.
 */
export function useInspectorWidth() {
  const [width, setWidth] = useState(() => {
    try {
      const stored = Number(localStorage.getItem(STORAGE_KEY));
      return Number.isFinite(stored) && stored >= MIN_WIDTH ? stored : DEFAULT_WIDTH;
    } catch {
      return DEFAULT_WIDTH;
    }
  });
  const save = (next: number) => {
    setWidth(next);
    try {
      localStorage.setItem(STORAGE_KEY, String(next));
    } catch {
      // Storage is optional; the width still applies for this page.
    }
  };
  const style = { "--log-inspector-width": `${width}px` } as CSSProperties;
  return { width, setWidth, save, style };
}

/**
 * A vertical separator on the inspector's left edge. Dragging or the arrow keys resize the
 * inspector; double-click restores the default width.
 */
export function InspectorResizeHandle({
  width,
  onResize,
  onCommit,
}: {
  width: number;
  onResize: (width: number) => void;
  onCommit: (width: number) => void;
}) {
  const [dragging, setDragging] = useState(false);
  const container = (element: Element) =>
    element.closest(".log-workspace")?.getBoundingClientRect();
  return (
    <div
      className="log-inspector-resize"
      role="separator"
      aria-orientation="vertical"
      aria-label="Resize record details"
      aria-valuenow={width}
      aria-valuemin={MIN_WIDTH}
      tabIndex={0}
      title="Drag to resize; double-click to reset"
      data-dragging={dragging}
      onPointerDown={(event) => {
        if (event.button !== 0) return;
        event.preventDefault();
        event.currentTarget.setPointerCapture(event.pointerId);
        setDragging(true);
      }}
      onPointerMove={(event) => {
        if (!dragging) return;
        const rect = container(event.currentTarget);
        if (rect) onResize(clamp(rect.right - event.clientX, rect.width));
      }}
      onPointerUp={(event) => {
        if (!dragging) return;
        setDragging(false);
        const rect = container(event.currentTarget);
        onCommit(rect ? clamp(rect.right - event.clientX, rect.width) : width);
      }}
      onPointerCancel={() => {
        setDragging(false);
        onCommit(width);
      }}
      onDoubleClick={(event) => {
        const rect = container(event.currentTarget);
        onCommit(rect ? clamp(DEFAULT_WIDTH, rect.width) : DEFAULT_WIDTH);
      }}
      onKeyDown={(event) => {
        if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
        event.preventDefault();
        event.stopPropagation();
        const rect = container(event.currentTarget);
        const next = width + (event.key === "ArrowLeft" ? STEP : -STEP);
        onCommit(rect ? clamp(next, rect.width) : next);
      }}
    />
  );
}
