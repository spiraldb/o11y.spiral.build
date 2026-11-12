import { useState, type ReactNode } from "react";
import {
  O11yQueryBudgetExceededError,
  type JsonValue,
  type Objects,
} from "@o11y/api";
import { Button, Callout } from "@spiraldb/react/controls";

import type { BrowserRuntime } from "./auth.ts";
import { errorMessage } from "./errors.ts";
import { timestamp } from "./log-time.ts";
import { explicitQueryPolicy, useScopedQuery } from "./queries.ts";
import { JsonCode, ValueTree } from "./value-tree.tsx";
import {
  attributeLabel,
  literalFor,
  sameAttribute,
} from "./log-attributes.ts";
import {
  fromJson,
  fromOtlpAnyValue,
  fromOtlpKeyValues,
  type ValueEntry,
} from "./value-tree-model.ts";

/**
 * Where a draft filter starts: an attribute comparison, or the search's native trace/span
 * filters. `replaces` is the index of an attribute filter being edited.
 */
export type FilterSeed =
  | {
      kind: "attribute";
      attribute: Objects.O11yLogAttributeRef;
      literal: Objects.O11yLogAttributeLiteral;
      operator?: Objects.O11yLogAttributeOperator;
      replaces?: number;
    }
  | { kind: "correlation"; traceId: string; spanId?: string };

/** The current search's attribute columns, and how to change columns and start filters. */
export interface AttributeActions {
  columns: readonly Objects.O11yLogAttributeRef[];
  toggleColumn: (attribute: Objects.O11yLogAttributeRef) => void;
  /** Opens a draft filter in the query field; it applies only when confirmed. */
  startFilter: (seed: FilterSeed) => void;
}

function FilterIcon() {
  return (
    <svg viewBox="0 0 16 16" aria-hidden="true" focusable="false">
      <path d="M2.5 3.5h11l-4.25 5v4l-2.5 1v-5z" />
    </svg>
  );
}

/**
 * One record: what the search returned is shown at once, and the stored OTLP payload adds
 * its attributes, Resource and Scope when it loads. Sections appear only when they have
 * content; the raw payload stays collapsed.
 */
export function LogRecordPanel({
  runtime,
  sinkId,
  invocation,
  snapshot,
  row,
  onTraceSelected,
  attributeActions,
}: {
  runtime: BrowserRuntime;
  sinkId: string;
  invocation: string;
  snapshot: Objects.O11ySearchLogsResponse;
  row: Objects.O11yLogRow;
  onTraceSelected?: (id: string) => void;
  attributeActions?: AttributeActions;
}) {
  const locator = {
    commitId: snapshot.commitId,
    versionId: snapshot.versionId,
    rowId: row.rowId,
  };
  const detail = useScopedQuery(
    ["log-otlp", sinkId, invocation, locator],
    (signal) => runtime.api.getLogOtlp(sinkId, locator, { signal }),
    true,
    explicitQueryPolicy,
  );
  const otlp = detail.data;
  const { body, attributes, ...extra }: Record<string, JsonValue> = otlp
    ? isObject(otlp.record)
      ? otlp.record
      : { value: otlp.record }
    : {};
  const attributeEntries = fromOtlpKeyValues(attributes);
  const details = detailEntries(row, extra, otlp ? body : undefined);
  return (
    <div className="log-record-body">
      {detail.isPending ? (
        // Attributes come first, so their place is held while the payload loads. The
        // placeholder fades in only after a short delay, so a fast load shows nothing.
        <OtlpSection name="Attributes">
          <div className="log-otlp-skeleton" role="status" aria-label="Loading attributes">
            <span />
            <span />
            <span />
          </div>
        </OtlpSection>
      ) : detail.isError ? (
        <Callout tone="error" title="Could not load the stored OTLP record">
          <p>
            {detail.error instanceof O11yQueryBudgetExceededError
              ? "This record exceeds the size limit for OTLP inspection."
              : errorMessage(detail.error)}
          </p>
          {detail.error instanceof O11yQueryBudgetExceededError ? null : (
            <Button size="sm" onClick={() => void detail.refetch()}>
              Retry
            </Button>
          )}
        </Callout>
      ) : null}
      {attributeEntries.length ? (
        <OtlpSection name="Attributes" count={attributeEntries.length}>
          <ValueTree
            entries={attributeEntries}
            label="Log attributes"
            actions={rowActions("record", attributeActions)}
          />
        </OtlpSection>
      ) : null}
      <OtlpSection name="Details" count={details.length}>
        <ValueTree
          entries={details}
          label="Log record fields"
          actions={fieldActions(row, attributeActions, onTraceSelected)}
        />
      </OtlpSection>
      {otlp ? (
        <>
          <ContextSection
            name="Resource"
            value={otlp.resource}
            schemaUrl={otlp.resourceSchemaUrl}
            actions={rowActions("resource", attributeActions)}
          />
          <ContextSection
            name="Scope"
            value={otlp.scope}
            schemaUrl={otlp.scopeSchemaUrl}
            actions={rowActions("scope", attributeActions)}
          />
        </>
      ) : null}
      {snapshot.httpColumnsAvailable ? <OtlpSection name="HTTP columns" count={2}>
        <dl><dt>http_request_method</dt><dd>{row.httpMethod == null ? "null" : JSON.stringify(row.httpMethod)}</dd>
          <dt>http_response_status_code</dt><dd>{row.httpStatusCode ?? "null"}</dd></dl>
      </OtlpSection> : null}
      {snapshot.resourceColumns.length ? (
        <OtlpSection name="Resource columns" count={snapshot.resourceColumns.length}>
          <ValueTree
            entries={snapshot.resourceColumns.map((column) => ({
              key: column.attributeKey,
              value: Object.hasOwn(row.resourceValues, column.columnName)
                ? fromJson(row.resourceValues[column.columnName] ?? null)
                : { kind: "absent" },
            }))}
            label="Native resource values"
          />
          <p className="hint">
            Stored native column values. Null can mean a missing or non-string attribute,
            an earlier revision or unfilled data.
          </p>
        </OtlpSection>
      ) : null}
      {otlp ? <RawJson value={otlp} /> : null}
    </div>
  );
}

/** The decoded payload as JSON. The code stays hidden until shown; Copy works either way. */
function RawJson({ value }: { value: Objects.O11yGetLogOtlpResponse }) {
  const [shown, setShown] = useState(false);
  const [message, setMessage] = useState<string>();
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(JSON.stringify(value, null, 2));
      setMessage("Copied");
    } catch {
      setMessage("Could not copy");
    }
  };
  return (
    <OtlpSection
      name="OTLP JSON"
      actions={
        <>
          <Button size="sm" variant="ghost" onClick={() => void copy()}>
            {message ?? "Copy"}
          </Button>
          <Button
            size="sm"
            variant="ghost"
            aria-expanded={shown}
            aria-controls="log-otlp-json"
            onClick={() => setShown(!shown)}
          >
            {shown ? "Hide" : "Show"}
          </Button>
        </>
      }
    >
      {shown ? (
        <div id="log-otlp-json">
          <JsonCode value={value} />
        </div>
      ) : null}
    </OtlpSection>
  );
}

const COVERED = new Set([
  "timeUnixNano",
  "observedTimeUnixNano",
  "severityNumber",
  "severityText",
  "eventName",
  "traceId",
  "spanId",
  "flags",
]);

/**
 * The body, then record fields from the search row, then any other OTLP fields such as
 * dropped counts. The body is the search's text until the payload loads; a structured
 * body then becomes a tree. Clocks get their UTC reading; zero clocks are unset.
 */
function detailEntries(
  row: Objects.O11yLogRow,
  extra: Record<string, JsonValue>,
  body: JsonValue | undefined,
): ValueEntry[] {
  // The UTC reading leads; the stored nanoseconds follow. A zero clock is unset.
  const clock = (key: string, value: string): ValueEntry => ({
    key,
    value: /^0*$/.test(value) ? { kind: "absent" } : { kind: "text", value: timestamp(value) },
    note: value,
  });
  const text = (key: string, value: string): ValueEntry => ({
    key,
    value: { kind: "string", value },
  });
  const entries: ValueEntry[] = [
    {
      key: "body",
      value:
        body !== undefined
          ? fromOtlpAnyValue(body)
          : row.bodyText == null
            ? { kind: "empty" }
            : { kind: "string", value: row.bodyText },
    },
    clock("timeUnixNano", row.timeUnixNano),
    clock("observedTimeUnixNano", row.observedTimeUnixNano),
    clock("ingestedAtUnixNano", row.ingestedAtUnixNano),
    { key: "severityNumber", value: { kind: "number", value: row.severityNumber } },
  ];
  if (row.severityText) entries.push(text("severityText", row.severityText));
  if (row.eventName) entries.push(text("eventName", row.eventName));
  if (hexId(row.traceId, 32)) entries.push(text("traceId", row.traceId));
  if (hexId(row.spanId, 16)) entries.push(text("spanId", row.spanId));
  entries.push({ key: "flags", value: { kind: "number", value: row.flags } });
  for (const [key, value] of Object.entries(extra))
    if (!COVERED.has(key)) entries.push({ key, value: fromJson(value) });
  entries.push(text("sinkRevision", row.sinkRevision));
  return entries;
}

function isObject(value: JsonValue | undefined): value is { [key: string]: JsonValue } {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/**
 * One part of the OTLP log data model: the record's attributes and fields, then the
 * Resource that produced it and the instrumentation Scope that emitted it. Every heading
 * carries its row count (or the Scope's library), and section actions sit on its right.
 */
function OtlpSection({
  name,
  count,
  detail,
  actions,
  children,
}: {
  name: string;
  count?: number;
  detail?: string;
  actions?: ReactNode;
  children?: ReactNode;
}) {
  const aside = detail ?? (count === undefined ? undefined : String(count));
  return (
    <section className="log-otlp-section" aria-label={name}>
      <header className="log-otlp-heading">
        <h4>{name}</h4>
        {aside ? <span className="log-otlp-summary-detail">{aside}</span> : null}
        {actions ? <span className="log-otlp-heading-actions">{actions}</span> : null}
      </header>
      {children}
    </section>
  );
}

/** Resource and Scope: attributes first, then any other fields; the schema URL only when set. */
function ContextSection({
  name,
  value,
  schemaUrl,
  actions,
}: {
  name: "Resource" | "Scope";
  value: JsonValue | undefined;
  schemaUrl: string;
  actions?: (entry: ValueEntry) => ReactNode;
}) {
  if (value == null) return null;
  const { attributes, ...rest }: Record<string, JsonValue> = isObject(value)
    ? value
    : { value };
  const attributeEntries = fromOtlpKeyValues(attributes);
  // The Scope is named by its instrumentation library; that heads the section instead of rows.
  let detail = attributeEntries.length ? String(attributeEntries.length) : undefined;
  if (name === "Scope" && typeof rest.name === "string" && rest.name) {
    detail = [rest.name, typeof rest.version === "string" ? rest.version : ""]
      .filter(Boolean)
      .join(" ");
    delete rest.name;
    delete rest.version;
  }
  const fields: ValueEntry[] = [
    ...Object.entries(rest).map(([key, child]) => ({ key, value: fromJson(child) })),
    ...(schemaUrl ? [{ key: "schemaUrl", value: { kind: "string" as const, value: schemaUrl } }] : []),
  ];
  if (!attributeEntries.length && !fields.length && !detail) return null;
  return (
    <OtlpSection name={name} detail={detail}>
      {attributeEntries.length ? (
        <ValueTree
          entries={attributeEntries}
          label={`${name} attributes`}
          actions={actions}
        />
      ) : null}
      {fields.length ? (
        <ValueTree entries={fields} label={`${name} fields`} defaultExpandedDepth={0} />
      ) : null}
    </OtlpSection>
  );
}

const hexId = (value: JsonValue | undefined, length: number): string | undefined =>
  typeof value === "string" && new RegExp(`^[0-9a-f]{${length}}$`).test(value) && /[1-9a-f]/.test(value)
    ? value
    : undefined;

/**
 * Trace and span IDs filter with the search's own native correlation filters; a span ID
 * needs its trace ID. Other fields are shown in the table or the Summary tab.
 */
function fieldActions(
  row: Objects.O11yLogRow,
  actions: AttributeActions | undefined,
  onTraceSelected: ((id: string) => void) | undefined,
): (entry: ValueEntry) => ReactNode {
  const traceId = hexId(row.traceId, 32);
  const spanId = hexId(row.spanId, 16);
  return function FieldActions(entry) {
    if (!traceId || (entry.key !== "traceId" && entry.key !== "spanId")) return null;
    const span = entry.key === "spanId" ? spanId : undefined;
    if (entry.key === "spanId" && !span) return null;
    return (
      <>
        {actions ? (
          <button
            type="button"
            className="value-tree-action"
            aria-label={span ? `Filter by span ${span}` : `Filter by trace ${traceId}`}
            title={span ? "Filter by this span" : "Filter by this trace"}
            onClick={() => actions.startFilter({ kind: "correlation", traceId, spanId: span })}
          >
            <FilterIcon />
          </button>
        ) : null}
        {onTraceSelected && !span ? (
          <button
            type="button"
            className="value-tree-action"
            aria-label={`Open trace ${traceId}`}
            title="Open trace"
            onClick={() => onTraceSelected(traceId)}
          >
            <svg viewBox="0 0 16 16" aria-hidden="true" focusable="false">
              <path d="M6.5 3.5h-3v9h9v-3M9 3.5h3.5V7M12.5 3.5L7 9" />
            </svg>
          </button>
        ) : null}
      </>
    );
  };
}

/**
 * Column and filter controls for top-level attributes. Repeated keys get none: a column or
 * filter reads the first occurrence, which the earlier row already offers.
 */
function rowActions(
  source: Objects.O11yLogAttributeSource,
  actions: AttributeActions | undefined,
): ((entry: ValueEntry) => ReactNode) | undefined {
  if (!actions) return undefined;
  return function AttributeRowActions(entry) {
    // Nested lists and maps would show only "nested" in a cell, so they get no controls.
    if (entry.duplicate || entry.value.kind === "list" || entry.value.kind === "map")
      return null;
    const attribute = { source, key: entry.key };
    const label = attributeLabel(attribute);
    const added = actions.columns.some((column) => sameAttribute(column, attribute));
    const literal = literalFor(entry.value);
    return (
      <>
        <button
          type="button"
          className="value-tree-action"
          aria-pressed={added}
          aria-label={added ? `Remove ${label} column` : `Add ${label} as a column`}
          title={added ? "Remove column" : "Add as a column"}
          onClick={() => actions.toggleColumn(attribute)}
        >
          {added ? "−" : "+"}
        </button>
        {literal !== undefined ? (
          <button
            type="button"
            className="value-tree-action"
            aria-label={`Filter by ${label}`}
            title="Filter by this value"
            onClick={() => actions.startFilter({ kind: "attribute", attribute, literal })}
          >
            <FilterIcon />
          </button>
        ) : null}
      </>
    );
  };
}
