import { useId, useMemo, useState } from "react";
import type { Objects } from "@o11y/api";
import { Button } from "@spiraldb/react/controls";
import {
  prepareTraceWaterfall,
  type WaterfallRow,
} from "./trace-waterfall-model.ts";
import "./trace-waterfall.css";

const PAGE_SIZE = 100;
/** Relationships that need no flag in the diagram. */
const normal = new Set(["No parent ID", "Parent in snapshot"]);
function offsetLabel(value: bigint): string {
  if (value < 1_000_000n) return `${value} ns`;
  const fraction = (value % 1_000_000n)
    .toString()
    .padStart(6, "0")
    .replace(/0+$/, "");
  return `${value / 1_000_000n}${fraction ? `.${fraction}` : ""} ms`;
}
function label(row: WaterfallRow): string {
  const duration = row.timingProblem
    ? row.timingProblem
    : `duration ${row.end! - row.start!} ns, offset shown relative to the positioned origin`;
  return `Stored row ${row.sourceIndex + 1}: ${row.span.serviceName ?? "Unknown service"} / ${row.span.name || "Unnamed span"}; span ${row.span.spanId}; ${row.relationship}${row.duplicate ? "; Duplicate span ID" : ""}${row.depthCapped ? "; Depth capped at 32" : ""}; start ${row.span.startTimeUnixNano} ns, end ${row.span.endTimeUnixNano} ns; ${duration}; status ${row.span.statusCode ?? "unset"}${row.span.statusMessage ? `: ${row.span.statusMessage}` : ""}`;
}
export function TraceWaterfall({
  spans,
  traceId,
  truncation,
}: {
  spans: readonly Objects.O11ySpanRow[];
  traceId: string;
  truncation?: Objects.O11yTraceTruncation | null;
}) {
  const model = useMemo(
    () => prepareTraceWaterfall(spans, traceId),
    [spans, traceId],
  );
  const [page, setPage] = useState(0);
  const heading = useId(),
    clip = useId();
  const pages = Math.max(1, Math.ceil(model.rows.length / PAGE_SIZE));
  const currentPage = Math.min(page, pages - 1);
  const first = currentPage * PAGE_SIZE;
  const shown = model.rows.slice(first, first + PAGE_SIZE);
  const rowHeight = 24,
    headerHeight = 22,
    labelWidth = 300,
    timelineWidth = 700;
  const markerCount = model.rows.filter(
    (row) => row.width !== undefined && (row.width / 1000) * timelineWidth < 1,
  ).length;
  if (!model.rows.length) return <p>No spans to diagram in this snapshot.</p>;
  return (
    <section className="trace-waterfall" aria-labelledby={heading}>
      <div className="trace-waterfall-head">
        <h3 id={heading}>Trace waterfall</h3>
        <span>
          {model.invalidTiming} rows have no usable timing. {markerCount} spans
          use minimum-size markers. Red: error status.
        </span>
        <details className="trace-waterfall-reference">
          <summary>About this waterfall</summary>
          <div className="log-menu-panel log-menu-end">
            <p>
              Grouped by unambiguous parents from this lookup. Missing spans and
              sampling can leave gaps; this is not a complete trace. Bar
              positions are approximate; exact times and durations remain in
              span details below.
            </p>
            {model.origin === undefined ? (
              <p>No valid nonzero timing is available.</p>
            ) : (
              <dl>
                <dt>Trace</dt>
                <dd>{traceId}</dd>
                <dt>Origin Unix nanoseconds</dt>
                <dd>{model.origin.toString()}</dd>
                <dt>Positioned extent (nanoseconds)</dt>
                <dd>{model.extent!.toString()}</dd>
              </dl>
            )}
          </div>
        </details>
      </div>
      {truncation ||
      model.excess ||
      model.unresolvedParents ||
      model.duplicates ||
      model.depthCapped ? (
        <p className="trace-waterfall-partial">
          <strong>Partial or ambiguous trace relationships.</strong>{" "}
          {truncation
            ? `The lookup is limited by ${truncation === "spans" ? "span count" : "response size"}. `
            : ""}
          {model.unresolvedParents} rows have missing, ambiguous, cyclic or
          invalid relationships; {model.duplicates} rows have duplicate span
          IDs; {model.depthCapped} rows have indentation capped at 32.
          {model.excess
            ? ` Only the first 1,000 returned rows are prepared; ${model.excess} additional rows are not diagrammed.`
            : ""}
        </p>
      ) : null}
      <div
        className="trace-waterfall-scroll"
        tabIndex={0}
        role="region"
        aria-label="Scrollable waterfall diagram"
      >
        <svg
          role="img"
          aria-label={`Trace waterfall, displayed rows ${first + 1}–${first + shown.length} of ${model.rows.length}; exact span values are in the table below`}
          viewBox={`0 0 1010 ${headerHeight + shown.length * rowHeight}`}
        >
          <title>
            Bounded trace lookup waterfall; exact accessible values remain in
            the span table
          </title>
          <defs>
            <clipPath id={clip}>
              <rect
                width={labelWidth - 10}
                height={headerHeight + shown.length * rowHeight}
              />
            </clipPath>
          </defs>
          <text x={8} y={15} className="trace-waterfall-axis">
            Service / operation · stored row
          </text>
          <text x={labelWidth} y={15} className="trace-waterfall-axis">
            {model.origin === undefined ? "Unpositioned rows" : "Offset 0"}
          </text>
          <text
            x={1000}
            y={15}
            textAnchor="end"
            className="trace-waterfall-axis"
          >
            {model.extent === undefined
              ? "No time axis"
              : offsetLabel(model.extent)}
          </text>
          {shown.map((row, index) => {
            const y = headerHeight + index * rowHeight;
            const x = labelWidth + ((row.x ?? 0) / 1000) * timelineWidth;
            const width = ((row.width ?? 0) / 1000) * timelineWidth;
            return (
              <g
                key={row.sourceIndex}
                data-source-row={row.sourceIndex + 1}
                data-relationship={row.relationship}
              >
                <title>{label(row)}</title>
                <line
                  x1={0}
                  x2={1000}
                  y1={y + rowHeight - 0.5}
                  y2={y + rowHeight - 0.5}
                  className="trace-waterfall-rule"
                />
                <text
                  x={8 + row.depth * 8}
                  y={y + 16}
                  clipPath={`url(#${clip})`}
                  className="trace-waterfall-label"
                >
                  {normal.has(row.relationship) ? null : (
                    <tspan className="trace-waterfall-flag">
                      {row.relationship}
                    </tspan>
                  )}
                  {normal.has(row.relationship) ? "" : " "}
                  {`${row.span.serviceName ?? "Unknown service"} / ${row.span.name || "Unnamed span"}`}
                  <tspan className="trace-waterfall-axis">
                    {" "}
                    #{row.sourceIndex + 1}
                    {row.duplicate ? " · Duplicate span ID" : ""}
                    {row.depthCapped ? " · Depth capped at 32" : ""}
                  </tspan>
                </text>
                {row.timingProblem ? (
                  <text
                    x={labelWidth}
                    y={y + 16}
                    className="trace-waterfall-axis"
                  >
                    {row.timingProblem}
                  </text>
                ) : width < 1 ? (
                  <line
                    x1={x}
                    x2={x}
                    y1={y + 5}
                    y2={y + 19}
                    className={
                      row.span.statusCode === 2
                        ? "trace-waterfall-marker trace-waterfall-error"
                        : "trace-waterfall-marker"
                    }
                  />
                ) : (
                  <rect
                    x={x}
                    y={y + 6}
                    width={width}
                    height={12}
                    rx={2}
                    className={
                      row.span.statusCode === 2
                        ? "trace-waterfall-bar trace-waterfall-error"
                        : "trace-waterfall-bar"
                    }
                  />
                )}
              </g>
            );
          })}
        </svg>
      </div>
      {pages > 1 ? (
      <div className="trace-waterfall-pages" aria-label="Waterfall pages">
        <Button
          size="sm"
          disabled={currentPage === 0}
          onClick={() => setPage(currentPage - 1)}
        >
          Previous waterfall page
        </Button>
        <span>
          Waterfall rows {first + 1}–{first + shown.length} of{" "}
          {model.rows.length} · page {currentPage + 1} of {pages}
        </span>
        <Button
          size="sm"
          disabled={currentPage + 1 >= pages}
          onClick={() => setPage(currentPage + 1)}
        >
          Next waterfall page
        </Button>
      </div>
      ) : null}
    </section>
  );
}
