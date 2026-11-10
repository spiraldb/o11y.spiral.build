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
import { JsonCode, LazyDetails, ValueTree } from "./value-tree.tsx";
import {
  attributeLabel,
  literalFor,
  literalText,
  sameAttribute,
} from "./log-attributes.ts";
import {
  fromJson,
  fromOtlpAnyValue,
  fromOtlpKeyValues,
  type ValueEntry,
} from "./value-tree-model.ts";

/** The current search's attribute columns and filters, and how to change them. */
export interface AttributeActions {
  columns: readonly Objects.O11yLogAttributeRef[];
  filters: readonly Objects.O11yLogAttributeFilter[];
  toggleColumn: (attribute: Objects.O11yLogAttributeRef) => void;
  addFilter: (filter: Objects.O11yLogAttributeFilter) => void;
}

export function LogOtlpDetails({
  runtime,
  sinkId,
  invocation,
  locator,
  attributeActions,
}: {
  runtime: BrowserRuntime;
  sinkId: string;
  invocation: string;
  locator: Objects.O11yGetLogOtlpRequest;
  attributeActions?: AttributeActions;
}) {
  const detail = useScopedQuery(
    ["log-otlp", sinkId, invocation, locator],
    (signal) => runtime.api.getLogOtlp(sinkId, locator, { signal }),
    true,
    explicitQueryPolicy,
  );
  const [copyMessage, setCopyMessage] = useState<string>();
  if (detail.isPending) return <p role="status">Loading OTLP record…</p>;
  if (detail.isError) {
    const overBudget = detail.error instanceof O11yQueryBudgetExceededError;
    return (
      <Callout tone="error" title="Could not load OTLP record">
        <p>
          {overBudget
            ? "This record exceeds the size limit for OTLP inspection."
            : errorMessage(detail.error)}
        </p>
        {overBudget ? null : (
          <Button size="sm" onClick={() => void detail.refetch()}>
            Retry OTLP record
          </Button>
        )}
      </Callout>
    );
  }

  const { record, resource, scope, resourceSchemaUrl, scopeSchemaUrl } =
    detail.data;
  const { body, attributes, ...metadata }: Record<string, JsonValue> =
    isObject(record) ? record : { value: record };
  const attributeEntries = fromOtlpKeyValues(attributes);
  const copyJson = async () => {
    try {
      await navigator.clipboard.writeText(JSON.stringify(detail.data, null, 2));
      setCopyMessage("OTLP JSON copied.");
    } catch {
      setCopyMessage("Could not copy OTLP JSON.");
    }
  };
  return (
    <div className="log-otlp-details">
      <div className="log-otlp-toolbar">
        <span className="hint">Decoded OTLP record</span>
        <Button size="sm" variant="secondary" onClick={() => void copyJson()}>
          Copy JSON
        </Button>
      </div>
      {copyMessage ? <p role="status">{copyMessage}</p> : null}
      <OtlpSection name="Body" open>
        <OtlpBody value={body} />
      </OtlpSection>
      <OtlpSection name="Attributes" count={attributeEntries.length} open>
        <ValueTree
          entries={attributeEntries}
          label="Log attributes"
          actions={rowActions("record", attributeActions)}
        />
      </OtlpSection>
      <OtlpSection name="Record" open>
        <ValueTree entries={recordEntries(metadata)} label="Log record fields" />
      </OtlpSection>
      <ContextSection
        name="Resource"
        value={resource}
        schemaUrl={resourceSchemaUrl}
        actions={rowActions("resource", attributeActions)}
      />
      <ContextSection name="Scope" value={scope} schemaUrl={scopeSchemaUrl} />
      <LazyDetails className="log-otlp-section" summary="Raw OTLP JSON">
        {() => <JsonCode value={detail.data} />}
      </LazyDetails>
    </div>
  );
}

function isObject(value: JsonValue | undefined): value is { [key: string]: JsonValue } {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function OtlpSection({
  name,
  count,
  detail,
  open,
  children,
}: {
  name: string;
  count?: number;
  detail?: string;
  open?: boolean;
  children: ReactNode;
}) {
  return (
    <details className="log-otlp-section" open={open}>
      <summary>
        {name}
        {count !== undefined ? <span className="log-otlp-count">{count}</span> : null}
        {detail ? <span className="log-otlp-summary-detail">{detail}</span> : null}
      </summary>
      {children}
    </details>
  );
}

/** A string body is the log message; structured bodies are a tree. */
function OtlpBody({ value }: { value: JsonValue | undefined }) {
  const node = fromOtlpAnyValue(value);
  if (value === undefined || node.kind === "empty")
    return <p className="hint">No body</p>;
  if (node.kind === "string")
    return <pre className="log-record-message">{node.value === "" ? <span className="value-empty">""</span> : node.value}</pre>;
  if (node.kind === "map")
    return <ValueTree entries={node.entries} label="Log body" />;
  if (node.kind === "list")
    return (
      <ValueTree
        entries={node.items.map((item, index) => ({ key: `[${index}]`, value: item }))}
        label="Log body"
      />
    );
  return (
    <ValueTree entries={[{ key: "body", value: node }]} label="Log body" />
  );
}

/** Record fields in OTLP order; nanosecond clocks get their UTC reading alongside. */
function recordEntries(fields: Record<string, JsonValue>): ValueEntry[] {
  return Object.entries(fields).map(([key, raw]) => {
    if (key.endsWith("UnixNano") && typeof raw === "string" && /^\d+$/.test(raw))
      return { key, value: { kind: "int", value: raw }, note: timestamp(raw) };
    return { key, value: fromJson(raw) };
  });
}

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
  if (value == null)
    return (
      <OtlpSection name={name} detail="absent">
        <p className="hint">Absent</p>
      </OtlpSection>
    );
  const { attributes, ...rest }: Record<string, JsonValue> = isObject(value)
    ? value
    : { value };
  const attributeEntries = fromOtlpKeyValues(attributes);
  const scopeName =
    name === "Scope" && typeof rest.name === "string" && rest.name
      ? [rest.name, typeof rest.version === "string" ? rest.version : ""]
          .filter(Boolean)
          .join(" ")
      : undefined;
  const fields: ValueEntry[] = [
    { key: "schemaUrl", value: { kind: "string", value: schemaUrl } },
    ...Object.entries(rest).map(([key, child]) => ({ key, value: fromJson(child) })),
  ];
  return (
    <OtlpSection
      name={name}
      detail={
        scopeName ??
        `${attributeEntries.length} ${attributeEntries.length === 1 ? "attribute" : "attributes"}`
      }
    >
      {attributeEntries.length ? (
        <ValueTree
          entries={attributeEntries}
          label={`${name} attributes`}
          actions={actions}
        />
      ) : null}
      <ValueTree entries={fields} label={`${name} fields`} defaultExpandedDepth={0} />
    </OtlpSection>
  );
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
    if (entry.duplicate) return null;
    const attribute = { source, key: entry.key };
    const label = attributeLabel(attribute);
    const added = actions.columns.some((column) => sameAttribute(column, attribute));
    const literal = literalFor(entry.value);
    const filtered =
      literal !== undefined &&
      actions.filters.some(
        (filter) =>
          sameAttribute(filter.attribute, attribute) &&
          literalText(filter.value) === literalText(literal),
      );
    return (
      <>
        <Button
          size="sm"
          variant="ghost"
          className="value-tree-action"
          aria-pressed={added}
          aria-label={added ? `Remove ${label} column` : `Add ${label} as a column`}
          title={added ? "Remove column" : "Add as a column"}
          onClick={() => actions.toggleColumn(attribute)}
        >
          {added ? "−" : "+"}
        </Button>
        {literal !== undefined ? (
          <Button
            size="sm"
            variant="ghost"
            className="value-tree-action"
            disabled={filtered}
            aria-label={`Filter to ${label} = ${literalText(literal)}`}
            title="Filter to this value"
            onClick={() => actions.addFilter({ attribute, value: literal })}
          >
            =
          </Button>
        ) : null}
      </>
    );
  };
}
