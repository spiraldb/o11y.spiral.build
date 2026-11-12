import { useEffect, useRef, useState, type PointerEvent as ReactPointerEvent } from "react";
import type { Objects } from "@o11y/api";
import { Skeleton } from "@spiraldb/react/controls";

import type { LogTimeWindow } from "./log-correlation.ts";

type Counts = Objects.O11yLogSeverityCounts;

/** A wire uint64 count as a number: exact for any count below 2^53. */
const n = (count: string) => Number(count);

/** Stacked from the bottom: the most severe first, so errors stay visible in small bars. */
const bands = [
  {
    key: "error",
    label: "Error",
    count: (c: Counts) => n(c.error) + n(c.fatal),
  },
  { key: "warn", label: "Warn", count: (c: Counts) => n(c.warn) },
  { key: "info", label: "Info", count: (c: Counts) => n(c.info) },
  {
    key: "other",
    label: "Other",
    count: (c: Counts) => n(c.debug) + n(c.trace) + n(c.unspecified),
  },
] as const;

export const severityFacet = [
  { label: "Fatal", minimum: 21, count: (c: Counts) => n(c.fatal) },
  { label: "Error", minimum: 17, count: (c: Counts) => n(c.error) },
  { label: "Warn", minimum: 13, count: (c: Counts) => n(c.warn) },
  { label: "Info", minimum: 9, count: (c: Counts) => n(c.info) },
  { label: "Debug", minimum: 5, count: (c: Counts) => n(c.debug) },
  { label: "Trace", minimum: 1, count: (c: Counts) => n(c.trace) },
] as const;

function total(c: Counts): number {
  return bands.reduce((sum, band) => sum + band.count(c), 0);
}

function clock(unixNano: bigint): string {
  const iso = new Date(Number(unixNano / 1_000_000n)).toISOString();
  return iso.slice(11, 16);
}

function day(unixNano: bigint): string {
  return new Date(Number(unixNano / 1_000_000n)).toISOString().slice(5, 10);
}

/** Wall-clock time of day, to the second; with the date when the window spans days. */
function readout(unixNano: bigint, withDay: boolean): string {
  const iso = new Date(Number(unixNano / 1_000_000n)).toISOString();
  return `${withDay ? `${iso.slice(5, 10)} ` : ""}${iso.slice(11, 19)}`;
}

function duration(nanos: bigint): string {
  let seconds = Number(nanos / 1_000_000_000n);
  if (seconds < 1) return `${Number(nanos / 1_000_000n)}ms`;
  const parts: string[] = [];
  for (const [unit, size] of [["d", 86_400], ["h", 3_600], ["m", 60]] as const) {
    if (seconds >= size) {
      parts.push(`${Math.floor(seconds / size)}${unit}`);
      seconds %= size;
    }
  }
  if (seconds || !parts.length) parts.push(`${seconds}s`);
  return parts.slice(0, 2).join(" ");
}

type Drag = { anchor: number; at: number; moved: boolean };

/** A drag shorter than this many pixels is a click on the bar under it. */
const DRAG_THRESHOLD = 3;

const volumeSkeleton = ["30%", "55%", "40%", "70%", "45%", "60%", "35%", "50%", "65%", "40%", "55%", "30%"];

/**
 * Log volume per bucket, stacked by severity, on a wall-clock axis. A cursor follows the
 * pointer with its time and bucket count. Dragging selects a range and zooms the search to
 * it, Escape cancels a drag, and double-clicking zooms out. Enter on a focused bar zooms to
 * its bucket. The interaction follows Spiral's TimelineView, without playback.
 */
export function LogVolume({
  summary,
  window,
  pending,
  error,
  onZoom,
  onZoomOut,
}: {
  summary: Objects.O11ySummarizeLogsResponse | undefined;
  window: LogTimeWindow;
  pending: boolean;
  error?: string;
  onZoom: (window: LogTimeWindow) => void;
  onZoomOut: () => void;
}) {
  const start = BigInt(window.startTimeUnixNano);
  const end = BigInt(window.endTimeUnixNano);
  const buckets = summary?.buckets ?? [];
  const peak = Math.max(1, ...buckets.map((bucket) => total(bucket.counts)));
  const width = BigInt(summary?.bucketWidthNanos ?? "1");
  const spansDays = end - start > 86_400_000_000_000n - 1n;
  const ticks = [0n, 1n, 2n, 3n, 4n].map((part) => start + ((end - start) * part) / 4n);
  const bounds = (index: number) => {
    const from = BigInt(buckets[index]!.startTimeUnixNano);
    return { from, to: from + width > end ? end : from + width };
  };

  const bars = useRef<HTMLDivElement>(null);
  /** Pointer position as a fraction of the bars' width, while it is over them. */
  const [hover, setHover] = useState<number>();
  const [drag, setDragState] = useState<Drag>();
  // The document listeners read the drag synchronously; the state only drives drawing.
  const dragRef = useRef<Drag>(undefined);
  const setDrag = (next: Drag | undefined) => {
    dragRef.current = next;
    setDragState(next);
  };

  const fraction = (clientX: number) => {
    const rect = bars.current?.getBoundingClientRect();
    if (!rect || rect.width === 0) return 0;
    return Math.min(1, Math.max(0, (clientX - rect.left) / rect.width));
  };
  // Bars are drawn at equal widths, so a position maps into the bar under it.
  const timeAt = (f: number): bigint => {
    if (!buckets.length) return start + BigInt(Math.round(Number(end - start) * f));
    const scaled = f * buckets.length;
    const index = Math.min(buckets.length - 1, Math.floor(scaled));
    const { from, to } = bounds(index);
    return from + BigInt(Math.round(Number(to - from) * (scaled - index)));
  };
  const bucketAt = (f: number) => Math.min(buckets.length - 1, Math.floor(f * buckets.length));
  /** Round outward to the second, or the millisecond in windows under two minutes. */
  const rangeOf = (a: number, b: number): LogTimeWindow | undefined => {
    const unit = end - start > 120_000_000_000n ? 1_000_000_000n : 1_000_000n;
    let from = timeAt(Math.min(a, b));
    let to = timeAt(Math.max(a, b));
    from = (from / unit) * unit;
    to = ((to + unit - 1n) / unit) * unit;
    if (from < start) from = start;
    if (to > end) to = end;
    return to > from
      ? { startTimeUnixNano: from.toString(), endTimeUnixNano: to.toString() }
      : undefined;
  };

  // The document listeners outlive this render; they call the latest props through here.
  const latest = useRef({ onZoom, rangeOf });
  latest.current = { onZoom, rangeOf };

  // While dragging, follow the pointer outside the bars too, and finish wherever it is released.
  const dragging = drag !== undefined;
  useEffect(() => {
    if (!dragging) return;
    const move = (event: PointerEvent) => {
      const current = dragRef.current;
      if (!current) return;
      const at = fraction(event.clientX);
      const pixels =
        Math.abs(at - current.anchor) * (bars.current?.getBoundingClientRect().width ?? 0);
      setDrag({ ...current, at, moved: current.moved || pixels > DRAG_THRESHOLD });
    };
    const up = (event: PointerEvent) => {
      const current = dragRef.current;
      setDrag(undefined);
      if (!current?.moved) return;
      const range = latest.current.rangeOf(current.anchor, fraction(event.clientX));
      if (range) latest.current.onZoom(range);
    };
    const key = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      event.stopPropagation();
      setDrag(undefined);
    };
    document.addEventListener("pointermove", move);
    document.addEventListener("pointerup", up);
    document.addEventListener("pointercancel", up);
    document.addEventListener("keydown", key, true);
    return () => {
      document.removeEventListener("pointermove", move);
      document.removeEventListener("pointerup", up);
      document.removeEventListener("pointercancel", up);
      document.removeEventListener("keydown", key, true);
    };
  }, [dragging]);

  const interactive = buckets.length > 0;
  const selected = drag?.moved ? rangeOf(drag.anchor, drag.at) : undefined;
  let readoutShown = false;
  let note: string = error ?? (summary ? "Drag to zoom in, double-click to zoom out" : "");
  if (selected) {
    const from = BigInt(selected.startTimeUnixNano);
    const to = BigInt(selected.endTimeUnixNano);
    readoutShown = true;
    note = `${readout(from, spansDays)}–${readout(to, spansDays)} UTC · ${duration(to - from)}`;
  } else if (hover !== undefined && interactive) {
    readoutShown = true;
    const count = total(buckets[bucketAt(hover)]!.counts);
    note = `${readout(timeAt(hover), spansDays)} UTC · ${count.toLocaleString()} ${count === 1 ? "log" : "logs"} in bar`;
  }
  const cursor = drag?.moved ? drag.at : hover;

  return (
    <section className="log-volume" aria-label="Log volume">
      <div className="log-volume-head">
        <strong>
          {summary
            ? `${n(summary.matchedRows).toLocaleString()} matching ${summary.matchedRows === "1" ? "log" : "logs"}`
            : pending
              ? "Counting logs…"
              : "Log volume"}
        </strong>
        {summary ? (
          <span className="log-volume-legend">
            {bands.map((band) => (
              <span key={band.key}>
                <i className="log-swatch" data-band={band.key} aria-hidden="true" />
                {band.label} {band.count(summary.severities).toLocaleString()}
              </span>
            ))}
          </span>
        ) : null}
        <span className="log-volume-note" data-readout={readoutShown || undefined}>
          {note}
        </span>
      </div>
      <div
        ref={bars}
        className="log-volume-bars"
        data-pending={pending || undefined}
        data-dragging={drag?.moved || undefined}
        onPointerMove={interactive ? (event) => setHover(fraction(event.clientX)) : undefined}
        onPointerLeave={() => setHover(undefined)}
        onDoubleClick={interactive ? onZoomOut : undefined}
        onPointerDown={
          interactive
            ? (event: ReactPointerEvent) => {
                if (event.button !== 0) return;
                // Keep the drag from selecting text or starting a native drag.
                event.preventDefault();
                const at = fraction(event.clientX);
                setDrag({ anchor: at, at, moved: false });
              }
            : undefined
        }
      >
        {pending && !summary
          ? volumeSkeleton.map((height, index) => (
              <Skeleton key={index} className="log-volume-skeleton" style={{ height }} />
            ))
          : null}
        {buckets.map((bucket, index) => {
          const { from, to } = bounds(index);
          const count = total(bucket.counts);
          const range = `${clock(from)}–${clock(to)} UTC`;
          return (
            <button
              key={index}
              type="button"
              className="log-volume-bar"
              aria-label={`Zoom to ${range}, ${count.toLocaleString()} logs`}
              // Empty bars stay out of the tab order but still take part in a drag.
              aria-disabled={count === 0 || undefined}
              tabIndex={count === 0 ? -1 : undefined}
              // Only the keyboard zooms to one bar; pointer clicks are left to double-click.
              onClick={(event) => {
                if (event.detail !== 0 || count === 0) return;
                onZoom({
                  startTimeUnixNano: from.toString(),
                  endTimeUnixNano: to.toString(),
                });
              }}
            >
              {bands.map((band) => {
                const value = band.count(bucket.counts);
                return value ? (
                  <i
                    key={band.key}
                    data-band={band.key}
                    style={{ height: `${(value / peak) * 100}%` }}
                  />
                ) : null;
              })}
            </button>
          );
        })}
        {selected && drag ? (
          <span
            className="log-volume-selection"
            aria-hidden="true"
            style={{
              left: `${Math.min(drag.anchor, drag.at) * 100}%`,
              width: `${Math.abs(drag.at - drag.anchor) * 100}%`,
            }}
          />
        ) : null}
        {cursor !== undefined && interactive ? (
          <span
            className="log-volume-cursor"
            aria-hidden="true"
            style={{ left: `${cursor * 100}%` }}
          />
        ) : null}
      </div>
      <div className="log-volume-axis" aria-hidden="true">
        {ticks.map((tick, index) => (
          <span key={index}>
            {spansDays ? `${day(tick)} ` : ""}
            {clock(tick)}
          </span>
        ))}
      </div>
    </section>
  );
}

function FacetValues({
  values,
  otherCount,
  complete,
  matched,
  onSelect,
  selected,
}: {
  values: { label: string; count: number; muted?: boolean; value: string | null }[];
  otherCount: number;
  complete: boolean;
  matched: number;
  onSelect: (value: string) => void;
  selected?: string;
}) {
  return (
    <>
      <ul>
        {values.map((item) => (
          <li key={`${item.value === null ? "null" : "v"}:${item.value}`}>
            <button
              type="button"
              className="log-facet-value"
              aria-pressed={item.value !== null && item.value === selected}
              disabled={item.value === null}
              title={
                item.value === null
                  ? "Null values cannot be selected as an exact filter"
                  : `Filter to ${JSON.stringify(item.value)}`
              }
              onClick={() => item.value !== null && onSelect(item.value)}
            >
              <span
                className="log-facet-fill"
                style={{ width: `${matched ? (item.count / matched) * 100 : 0}%` }}
                aria-hidden="true"
              />
              <span className={item.muted ? "log-facet-label muted" : "log-facet-label"}>
                {item.label}
              </span>
              <span className="log-facet-count">{item.count.toLocaleString()}</span>
            </button>
          </li>
        ))}
      </ul>
      {otherCount ? (
        <p className="log-facet-other">
          {otherCount.toLocaleString()} in other values
          {complete ? "" : " (more than 1,024 distinct values; listed counts can be low)"}
        </p>
      ) : null}
    </>
  );
}

function facetLabel(value: string | null | undefined): { label: string; muted: boolean } {
  if (value === null || value === undefined) return { label: "null", muted: true };
  if (value === "") return { label: "Empty string", muted: true };
  return { label: value, muted: false };
}

/** Value counts from the summary. Selecting a value applies it as an exact filter. */
export function LogFacets({
  summary,
  resourceColumns,
  service,
  severity,
  resourceFilters,
  httpStatusCode,
  onHttpStatus,
  onService,
  onSeverity,
  onResource,
  pending = false,
}: {
  summary: Objects.O11ySummarizeLogsResponse | undefined;
  pending?: boolean;
  resourceColumns: Objects.O11yLogResourceColumn[];
  service: string | undefined;
  severity: string;
  resourceFilters: Objects.O11yLogResourceFilter[];
  httpStatusCode?: string;
  onHttpStatus: (value: string) => void;
  onService: (value: string) => void;
  onSeverity: (minimum: number) => void;
  onResource: (columnName: string, value: string) => void;
}) {
  if (!summary)
    return (
      <aside className="log-facets" aria-label="Field values">
        {pending ? (
          <div className="log-facets-skeleton" aria-hidden="true">
            {[0, 1].map((group) => (
              <section key={group}>
                <Skeleton width="5rem" />
                {[78, 52, 64, 40].map((width) => (
                  <Skeleton key={width} width={`${width}%`} />
                ))}
              </section>
            ))}
          </div>
        ) : (
          <p className="hint">Value counts are unavailable for this search.</p>
        )}
      </aside>
    );
  const matched = n(summary.matchedRows);
  return (
    <aside className="log-facets" aria-label="Field values">
      <section>
        <h3>Severity</h3>
        <ul>
          {severityFacet.map((level) => {
            const count = level.count(summary.severities);
            return (
              <li key={level.label}>
                <button
                  type="button"
                  className="log-facet-value"
                  data-level={level.label.toLowerCase()}
                  aria-pressed={severity === String(level.minimum)}
                  title={`Show ${level.label} and more severe`}
                  onClick={() => onSeverity(level.minimum)}
                >
                  <span
                    className="log-facet-fill"
                    style={{ width: `${matched ? (count / matched) * 100 : 0}%` }}
                    aria-hidden="true"
                  />
                  <span className="log-facet-label">
                    <i className="log-swatch" aria-hidden="true" />
                    {level.label}
                  </span>
                  <span className="log-facet-count">{count.toLocaleString()}</span>
                </button>
              </li>
            );
          })}
        </ul>
      </section>
      <section>
        <h3>
          service.name
        </h3>
        <FacetValues
          values={summary.services.values.map((item) => ({
            ...facetLabel(item.value),
            value: item.value ?? null,
            count: n(item.count),
          }))}
          otherCount={n(summary.services.otherCount)}
          complete={summary.services.complete}
          matched={matched}
          selected={service}
          onSelect={onService}
        />
      </section>
      {summary.httpStatusCodes ? <section>
        <h3>HTTP status</h3>
        <FacetValues
          values={summary.httpStatusCodes.values.map((item) => ({
            ...facetLabel(item.statusCode == null ? null : item.statusCode),
            value: item.statusCode ?? null,
            count: n(item.count),
          }))}
          otherCount={n(summary.httpStatusCodes.otherCount)}
          complete={summary.httpStatusCodes.complete}
          matched={matched}
          selected={httpStatusCode}
          onSelect={onHttpStatus}
        />
      </section> : null}
      {summary.resourceFacets.map((facet) => {
        const column = resourceColumns.find(
          (value) => value.columnName === facet.columnName,
        );
        return (
          <section key={facet.columnName}>
            <h3 title={`Column ${facet.columnName}`}>
              {column?.attributeKey ?? facet.columnName}
            </h3>
            <FacetValues
              values={facet.facet.values.map((item) => ({
                ...facetLabel(item.value),
                value: item.value ?? null,
                count: n(item.count),
              }))}
              otherCount={n(facet.facet.otherCount)}
              complete={facet.facet.complete}
              matched={matched}
              selected={
                resourceFilters.find((filter) => filter.columnName === facet.columnName)
                  ?.value
              }
              onSelect={(value) => onResource(facet.columnName, value)}
            />
          </section>
        );
      })}
    </aside>
  );
}
