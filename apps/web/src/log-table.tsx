import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { tableFromArrays } from "apache-arrow";
import type { Objects } from "@o11y/api";
import { VisuallyHidden } from "@spiraldb/react/controls";
import { TableView, type TableColumn } from "@spiraldb/react/table";

import { attributeLabel, attributeNode, valueKinds } from "./log-attributes.ts";
import { bestLogTime } from "./log-time.ts";
import { ValueScalar } from "./value-tree.tsx";

export type LogLines = "one" | "three";

const FIXED_WIDTHS = { time: 196, level: 64, service: 136 };
const MIN_BODY_WIDTH = 320;
const ATTRIBUTE_WIDTH = 140;

export function severityLabel(number: number): string {
  if (number < 0 || number > 24) return String(number);
  if (number >= 21) return "Fatal";
  if (number >= 17) return "Error";
  if (number >= 13) return "Warn";
  if (number >= 9) return "Info";
  if (number >= 5) return "Debug";
  if (number >= 1) return "Trace";
  return "Unspecified";
}

/** Compact UTC wall time to the millisecond; details keep the exact nanoseconds. */
export function compactTime(unixNano: string): string {
  try {
    const nanos = BigInt(unixNano);
    if (nanos === 0n) return "Unknown time";
    const iso = new Date(Number(nanos / 1_000_000n)).toISOString();
    return `${iso.slice(0, 10)} ${iso.slice(11, 23)}`;
  } catch {
    return "Invalid time";
  }
}

export function LogMessage({ text }: { text?: string | null }) {
  if (text == null) return <span className="muted">No string body</span>;
  if (text === "") return <span className="muted">Empty string</span>;
  return text;
}

export function LogSeverity({ row }: { row: Objects.O11yLogRow }) {
  return (
    <span
      className="log-severity"
      data-level={severityLabel(row.severityNumber).toLowerCase()}
    >
      {row.severityText || severityLabel(row.severityNumber)}
    </span>
  );
}

function TimeCell({ row }: { row: Objects.O11yLogRow }) {
  const time = bestLogTime(row);
  if (time.kind === "unknown") return <span className="muted">Unknown time</span>;
  if (time.kind === "invalid") return <span className="muted">Invalid time</span>;
  return (
    <span className="log-time-cell" title={`${time.source} time · ${time.unixNano} ns`}>
      {compactTime(time.unixNano)}
      {time.source !== "Event" ? (
        <span className="log-time-source">{time.source.toLowerCase()}</span>
      ) : null}
    </span>
  );
}

function useWidth<T extends HTMLElement>() {
  const ref = useRef<T>(null);
  const [width, setWidth] = useState(0);
  useEffect(() => {
    const element = ref.current;
    if (!element || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(([entry]) =>
      setWidth(Math.floor(entry?.contentRect.width ?? 0)),
    );
    observer.observe(element);
    return () => observer.disconnect();
  }, []);
  return [ref, width] as const;
}

/**
 * The returned rows in a virtualized `TableView`. Rows keep the server's stored
 * order and are never re-sorted, so the table cannot imply a newest-first order.
 */
export function LogTable({
  rows,
  caption,
  lines,
  inspected,
  onInspect,
  footer,
  attributeColumns = [],
  onRemoveColumn,
}: {
  rows: Objects.O11yLogRow[];
  caption: string;
  lines: LogLines;
  inspected: number | undefined;
  onInspect: (index: number | undefined, trigger?: HTMLElement) => void;
  footer?: ReactNode;
  /** The attribute columns this search requested; each row's values follow this order. */
  attributeColumns?: readonly Objects.O11yLogAttributeRef[];
  onRemoveColumn?: (attribute: Objects.O11yLogAttributeRef) => void;
}) {
  const data = useMemo(
    () => tableFromArrays({ row: Int32Array.from(rows, (_row, index) => index) }),
    [rows],
  );
  const [frame, width] = useWidth<HTMLDivElement>();
  const [widths, setWidths] = useState<Record<string, number>>(FIXED_WIDTHS);
  const attributeIds = attributeColumns.map(
    (column) => `attribute:${column.source}:${column.key}`,
  );
  const attributeWidths = Object.fromEntries(
    attributeIds.map((id) => [id, widths[id] ?? ATTRIBUTE_WIDTH]),
  );
  const fixed =
    (widths.time ?? 0) +
    (widths.level ?? 0) +
    (widths.service ?? 0) +
    Object.values(attributeWidths).reduce((sum, value) => sum + value, 0);
  const columnWidths = {
    ...widths,
    ...attributeWidths,
    body: Math.max(MIN_BODY_WIDTH, width - fixed - 2),
  };
  const latest = useRef({ inspected, onInspect });
  latest.current = { inspected, onInspect };
  const columns = useMemo<TableColumn[]>(
    () => [
      {
        id: "time",
        header: "Log time (UTC)",
        mono: true,
        sortable: false,
        cell: (row) => <TimeCell row={rows[row.position]!} />,
      },
      {
        id: "level",
        header: "Level",
        sortable: false,
        cell: (row) => <LogSeverity row={rows[row.position]!} />,
      },
      {
        id: "service",
        header: "Service",
        sortable: false,
        cell: (row) => {
          const service = rows[row.position]!.serviceName;
          return service === "" ? (
            <span className="muted">Empty string</span>
          ) : (
            (service ?? <span className="muted">—</span>)
          );
        },
      },
      ...attributeColumns.map((column, position): TableColumn => {
        const kinds = valueKinds(rows.map((row) => row.attributeValues[position]));
        // Tag cells only when the column mixes types, since filters match one type.
        const typeTag = kinds.length > 1;
        const title = `${attributeLabel(column)}${kinds.length ? ` (${kinds.join(", ")})` : ""}`;
        return {
          id: attributeIds[position]!,
          header: (
            <span className="log-attribute-header" title={title}>
              <span className="log-attribute-name">{attributeLabel(column)}</span>
              {onRemoveColumn ? (
                <button
                  type="button"
                  className="log-attribute-remove"
                  aria-label={`Remove ${attributeLabel(column)} column`}
                  onClick={(event) => {
                    event.stopPropagation();
                    onRemoveColumn(column);
                  }}
                >
                  ×
                </button>
              ) : null}
            </span>
          ),
          mono: true,
          sortable: false,
          cell: (row) => (
            <ValueScalar
              node={attributeNode(rows[row.position]!.attributeValues[position])}
              typeTag={typeTag}
            />
          ),
        };
      }),
      {
        id: "body",
        header: "Message",
        mono: true,
        sortable: false,
        resizable: false,
        cell: (row) => {
          const index = row.position;
          const open = latest.current.inspected === index;
          return (
            <button
              type="button"
              tabIndex={-1}
              className="log-record-trigger"
              aria-expanded={open}
              aria-controls={open ? "log-record-inspector" : undefined}
              onClick={(event) => {
                event.stopPropagation();
                latest.current.onInspect(
                  latest.current.inspected === index ? undefined : index,
                  event.currentTarget,
                );
              }}
            >
              <VisuallyHidden>Inspect log row {index + 1}: </VisuallyHidden>
              <span className="log-body-text">
                <LogMessage text={rows[index]!.bodyText} />
              </span>
            </button>
          );
        },
      },
    ],
    // The inspected row changes the trigger's expanded state.
    [rows, inspected, attributeColumns, onRemoveColumn],
  );
  const selected = useMemo(
    () => new Set(inspected === undefined ? [] : [String(inspected)]),
    [inspected],
  );
  return (
    <div className="log-table-frame" ref={frame} data-lines={lines}>
      <TableView
        // Row height is measured once per mount; remount when it changes.
        key={lines}
        className="log-grid"
        label={caption}
        data={data}
        rowKey="row"
        columns={columns}
        columnWidths={columnWidths}
        onColumnWidthsChange={({ body: _body, ...next }) => setWidths(next)}
        selectionMode="single"
        selectedKeys={selected}
        onSelectionChange={(keys) => {
          const [key] = keys;
          if (key !== undefined) onInspect(Number(key));
        }}
        onRowOpen={(key) => onInspect(Number(key))}
        footer={footer}
      />
    </div>
  );
}
