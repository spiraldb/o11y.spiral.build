import {
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
  type PointerEvent,
} from "react";
import { ChartSurface, type ChartOption } from "@spiraldb/react/charts";
import { SERIES_HUES, seriesColor } from "@spiraldb/react/channels";
import {
  brushRange,
  tagId,
  timeLabel,
  timeTicks,
  valueTicks,
  type ChartLine,
  type TimeRangeSpec,
  type ValueFormat,
} from "./metrics-explorer-model.ts";

/** A line as the chart and legend draw it. */
export interface DrawnLine extends ChartLine {
  /** The query letter or formula that produced the line. */
  source: string;
  format: ValueFormat;
  color: string;
}

export function lineColor(index: number) {
  return seriesColor(index % SERIES_HUES);
}

export interface PlotFrame {
  startMs: number;
  intervalSeconds: number;
  bucketCount: number;
}

const DRAG_THRESHOLD_PX = 4;

function utcText(ms: number) {
  return `${new Date(ms).toISOString().replace("T", " ").slice(0, 19)} UTC`;
}

/**
 * Lines over bucket time with one tooltip: the time and every line's value, highest first, with
 * the line nearest the pointer emphasised. Dragging across the plot selects a range to zoom to.
 */
export function MetricChart({
  label,
  frame,
  lines,
  onZoom,
}: {
  label: string;
  frame: PlotFrame;
  lines: DrawnLine[];
  onZoom: (range: TimeRangeSpec) => void;
}) {
  const { startMs, intervalSeconds, bucketCount } = frame;
  const intervalMs = intervalSeconds * 1000;
  const lastX = Math.max(bucketCount - 1, 1) * intervalSeconds;
  const format = lines[0]?.format;
  const [hover, setHover] = useState<{ bucket: number; ratioY: number } | null>(null);
  const [brush, setBrush] = useState<{ from: number; to: number } | null>(null);
  const drag = useRef<{ x: number; ratio: number; active: boolean } | null>(null);

  const extent = useMemo(() => {
    let min = Infinity,
      max = -Infinity;
    for (const line of lines)
      for (const value of line.values)
        if (value !== null) {
          min = Math.min(min, value);
          max = Math.max(max, value);
        }
    return valueTicks(min, max, format?.tickStep ?? ((raw) => raw));
  }, [lines, format]);
  const yDomain = extent.domain;
  const percentX = (seconds: number) => (seconds / lastX) * 100;
  const percentY = (value: number) =>
    ((yDomain[1] - value) / (yDomain[1] - yDomain[0] || 1)) * 100;

  const hovered = useMemo(() => {
    if (hover === null) return [];
    const pointer = yDomain[1] - hover.ratioY * (yDomain[1] - yDomain[0]);
    const rows = lines
      .map((line) => ({ line, value: line.values[hover.bucket] }))
      .filter((row): row is { line: DrawnLine; value: number } => row.value !== null);
    let nearest: string | undefined;
    let distance = Infinity;
    for (const row of rows)
      if (Math.abs(row.value - pointer) < distance) {
        distance = Math.abs(row.value - pointer);
        nearest = row.line.id;
      }
    return rows
      .sort((a, b) => b.value - a.value)
      .map((row) => ({ ...row, isNearest: row.line.id === nearest }));
  }, [hover, lines, yDomain]);
  const nearestId = hovered.find((row) => row.isNearest)?.line.id;

  const option = useMemo(
    () =>
      (resolve: (color: string) => string): ChartOption => ({
        animation: false,
        grid: { left: 0, right: 0, top: 0, bottom: 0 },
        xAxis: { type: "value", show: false },
        yAxis: { type: "value", show: false },
        // The plot's own tooltip would read the series sentinel; the overlay below is the only one.
        tooltip: { show: false },
        series: lines.map((line) => {
          const color = resolve(line.color);
          const lone = new Set(
            line.values.flatMap((value, index) =>
              value !== null &&
              (line.values[index - 1] ?? null) === null &&
              (line.values[index + 1] ?? null) === null
                ? [index]
                : [],
            ),
          );
          return {
            id: line.id,
            name: line.name,
            type: "line",
            data: line.values.map((value, index) => [index * intervalSeconds, value]),
            connectNulls: false,
            symbol: "circle",
            symbolSize: (_value: unknown, params: { dataIndex: number }) =>
              lone.has(params.dataIndex) ? 4 : 0,
            showSymbol: lone.size > 0,
            lineStyle: { color, width: line.id === nearestId ? 2.5 : 1.5 },
            itemStyle: { color },
            emphasis: { disabled: true },
            silent: true,
            animation: false,
          };
        }),
      }),
    [lines, intervalSeconds, nearestId],
  );
  const view = useMemo(
    (): ChartOption => ({
      xAxis: { min: 0, max: lastX },
      yAxis: { min: yDomain[0], max: yDomain[1] },
    }),
    [lastX, yDomain],
  );

  const endMs = startMs + lastX * 1000;
  const ticks = timeTicks(startMs, endMs);
  const ratioAt = (event: PointerEvent<HTMLDivElement>) => {
    const rect = event.currentTarget.getBoundingClientRect();
    return rect.width
      ? {
          x: Math.max(0, Math.min(1, (event.clientX - rect.left) / rect.width)),
          y: rect.height ? Math.max(0, Math.min(1, (event.clientY - rect.top) / rect.height)) : 0.5,
        }
      : undefined;
  };
  const bucketAt = (ratio: number) =>
    Math.max(0, Math.min(bucketCount - 1, Math.round((ratio * lastX) / intervalSeconds)));
  const down = (event: PointerEvent<HTMLDivElement>) => {
    const ratio = ratioAt(event);
    if (event.button !== 0 || !ratio) return;
    drag.current = { x: event.clientX, ratio: ratio.x, active: false };
  };
  const move = (event: PointerEvent<HTMLDivElement>) => {
    const ratio = ratioAt(event);
    if (!ratio) return;
    setHover({ bucket: bucketAt(ratio.x), ratioY: ratio.y });
    const current = drag.current;
    if (!current) return;
    if (!current.active && Math.abs(event.clientX - current.x) >= DRAG_THRESHOLD_PX) {
      current.active = true;
      event.currentTarget.setPointerCapture?.(event.pointerId);
    }
    if (current.active) setBrush({ from: current.ratio, to: ratio.x });
  };
  const up = (event: PointerEvent<HTMLDivElement>) => {
    const current = drag.current;
    drag.current = null;
    setBrush(null);
    const ratio = ratioAt(event);
    if (!current?.active || !ratio) return;
    const range = brushRange({ startMs, intervalMs, bucketCount }, current.ratio, ratio.x);
    if (range) onZoom(range);
  };
  const keys = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key === "Escape") {
      drag.current = null;
      setBrush(null);
      setHover(null);
      return;
    }
    if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
    event.preventDefault();
    const step = event.key === "ArrowLeft" ? -1 : 1;
    setHover((current) => ({
      bucket: Math.max(
        0,
        Math.min(bucketCount - 1, (current?.bucket ?? (step < 0 ? bucketCount : -1)) + step),
      ),
      ratioY: current?.ratioY ?? 0.5,
    }));
  };
  const hoverX = hover === null ? 0 : percentX(hover.bucket * intervalSeconds);
  return (
    <div className="mx-chart">
      <div className="mx-chart-y" aria-hidden="true">
        {extent.ticks.map((tick) => (
          <span key={tick} style={{ top: `${percentY(tick)}%` }}>
            {format ? format.format(tick, extent.step) : tick}
          </span>
        ))}
      </div>
      <div
        className="mx-chart-plot"
        tabIndex={0}
        aria-label={`Chart cursor. Use the left and right arrow keys to read values. Drag across the chart to zoom to a time range.`}
        onPointerDown={down}
        onPointerMove={move}
        onPointerUp={up}
        onPointerCancel={() => {
          drag.current = null;
          setBrush(null);
        }}
        onPointerLeave={() => {
          if (!drag.current?.active) setHover(null);
        }}
        onKeyDown={keys}
        onBlur={() => setHover(null)}
      >
        <div className="mx-chart-grid" aria-hidden="true">
          {extent.ticks.map((tick) => (
            <i key={tick} style={{ top: `${percentY(tick)}%` }} />
          ))}
        </div>
        <div className="mx-chart-surface">
          <ChartSurface label={label} option={option} view={view} />
        </div>
        {brush ? (
          <div
            className="mx-brush"
            aria-hidden="true"
            style={{
              left: `${Math.min(brush.from, brush.to) * 100}%`,
              width: `${Math.abs(brush.to - brush.from) * 100}%`,
            }}
          />
        ) : null}
        {hover !== null && !brush ? (
          <>
            <div className="sp-hover-line" style={{ left: `${hoverX}%` }} />
            <div
              className="mx-tooltip"
              role="status"
              data-side={hoverX > 55 ? "left" : "right"}
              style={{ left: `${hoverX}%` }}
            >
              <strong>{utcText(startMs + hover.bucket * intervalMs)}</strong>
              {hovered.length === 0 ? (
                <span className="mx-muted">No data in this bucket</span>
              ) : null}
              {tooltipRows(hovered).map(({ line, value, isNearest }) => (
                <span
                  key={line.id}
                  className="mx-tooltip-row"
                  data-selected={isNearest || undefined}
                >
                  <i style={{ background: line.color }} />
                  <span className="mx-tooltip-name">
                    <span className="mx-source">{line.source}</span> {line.name}
                  </span>
                  <b>{line.format.format(value)}</b>
                </span>
              ))}
              {hovered.length > TOOLTIP_ROWS ? (
                <span className="mx-muted">{hovered.length - TOOLTIP_ROWS} more lines</span>
              ) : null}
            </div>
          </>
        ) : null}
      </div>
      <div className="mx-chart-x" aria-hidden="true">
        {ticks.map((tick) => (
          <span key={tick} style={{ left: `${percentX((tick - startMs) / 1000)}%` }}>
            {timeLabel(tick, endMs - startMs)}
          </span>
        ))}
      </div>
      <span className="mx-chart-unit">{format?.label ? `${format.label} · ` : ""}UTC</span>
    </div>
  );
}

export function Legend({
  lines,
  isolated,
  onIsolate,
}: {
  lines: DrawnLine[];
  isolated?: string;
  onIsolate: (id: string) => void;
}) {
  const show = (line: DrawnLine, value: number | null) =>
    value === null ? "—" : line.format.format(value);
  return (
    <table className="data-table mx-legend">
      <caption className="sp-sr-only">
        Lines on the chart. Select one to show only that line; select it again to show all.
      </caption>
      <thead>
        <tr>
          <th scope="col">Line</th>
          <th scope="col">Series</th>
          <th scope="col">Avg</th>
          <th scope="col">Min</th>
          <th scope="col">Max</th>
          <th scope="col">Last</th>
        </tr>
      </thead>
      <tbody>
        {lines.map((line) => (
          <tr
            key={line.id}
            data-selected={line.id === isolated || undefined}
            data-muted={(isolated && line.id !== isolated) || undefined}
          >
            <th scope="row">
              <button
                type="button"
                className="mx-legend-name"
                aria-label={`${line.source} ${line.name}`}
                aria-pressed={line.id === isolated}
                onClick={() => onIsolate(line.id)}
              >
                <i style={{ background: line.color }} aria-hidden="true" />
                <span className="mx-source">{line.source}</span>
                {line.group.length ? (
                  line.group.map((tag) => (
                    <span key={tagId(tag)} className="mx-legend-tag" data-source={tag.source}>
                      <span>{tag.key}:</span>
                      {tag.value === "" ? <em>N/A</em> : tag.value}
                    </span>
                  ))
                ) : (
                  <span>{line.name}</span>
                )}
              </button>
            </th>
            <td>{line.seriesCount ? line.seriesCount.toLocaleString() : "—"}</td>
            <td>{show(line, line.avg)}</td>
            <td>{show(line, line.min)}</td>
            <td>{show(line, line.max)}</td>
            <td>{show(line, line.last)}</td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}

const TOOLTIP_ROWS = 12;

/** The highest values, always keeping the line nearest the pointer. */
function tooltipRows<T extends { isNearest: boolean }>(rows: readonly T[]): readonly T[] {
  if (rows.length <= TOOLTIP_ROWS) return rows;
  const top = rows.slice(0, TOOLTIP_ROWS);
  const nearest = rows.find((row) => row.isNearest);
  return nearest && !top.includes(nearest) ? [...top.slice(0, -1), nearest] : top;
}
