import { useState } from "react";
import {
  O11yQueryBudgetExceededError,
  type JsonValue,
  type Objects,
} from "@o11y/api";
import { Button, Callout } from "@spiraldb/react/controls";

import type { BrowserRuntime } from "./auth.ts";
import { errorMessage } from "./errors.ts";
import { explicitQueryPolicy, useScopedQuery } from "./queries.ts";

export function LogOtlpDetails({
  runtime,
  sinkId,
  invocation,
  locator,
}: {
  runtime: BrowserRuntime;
  sinkId: string;
  invocation: string;
  locator: Objects.O11yGetLogOtlpRequest;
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
  const { body, attributes, ...metadata } =
    record && typeof record === "object" && !Array.isArray(record)
      ? record
      : { value: record };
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
        <span className="hint">Decoded OTLP JSON</span>
        <Button size="sm" variant="secondary" onClick={() => void copyJson()}>
          Copy JSON
        </Button>
      </div>
      {copyMessage ? <p role="status">{copyMessage}</p> : null}
      <OtlpSection name="Body" value={body} open />
      <OtlpSection name="Attributes" value={attributes === undefined ? [] : attributes} />
      <OtlpSection
        name="Resource"
        value={resource}
        schemaUrl={resourceSchemaUrl}
      />
      <OtlpSection name="Scope" value={scope} schemaUrl={scopeSchemaUrl} />
      <OtlpSection name="Record metadata" value={metadata} />
    </div>
  );
}

function OtlpSection({
  name,
  value,
  schemaUrl,
  open,
}: {
  name: string;
  value: JsonValue | undefined;
  schemaUrl?: string;
  open?: boolean;
}) {
  return (
    <details className="log-otlp-section" open={open}>
      <summary>{name}</summary>
      {schemaUrl !== undefined ? (
        <p>Schema URL <code>{JSON.stringify(schemaUrl)}</code></p>
      ) : null}
      {value == null ? (
        <p className="hint">Absent</p>
      ) : (
        <pre>
          <code>{JSON.stringify(value, null, 2)}</code>
        </pre>
      )}
    </details>
  );
}
