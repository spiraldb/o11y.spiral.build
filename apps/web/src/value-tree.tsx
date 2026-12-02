import type { ReactNode } from "react";
import { Badge } from "@spiraldb/react/controls";

import {
  bytesHex,
  childCount,
  type ValueEntry,
  type ValueNode,
} from "./value-tree-model.ts";

/**
 * Key/value pairs with nested maps and lists that collapse, and scalars set by type. It follows
 * the Studio schema tree's disclosure pattern but shows values rather than field types.
 */
export function ValueTree({
  entries,
  label,
  defaultExpandedDepth = 1,
  actions,
}: {
  entries: readonly ValueEntry[];
  label: string;
  /** Containers nested this deep or shallower start open. */
  defaultExpandedDepth?: number;
  /** Controls shown at the end of each top-level row, such as adding it as a column. */
  actions?: (entry: ValueEntry, index: number) => ReactNode;
}) {
  if (entries.length === 0) return <p className="hint">None</p>;
  return (
    <ul className="value-tree" aria-label={label}>
      {entries.map((entry, index) => (
        <ValueRow
          key={`${entry.key}:${index}`}
          entry={entry}
          depth={0}
          defaultExpandedDepth={defaultExpandedDepth}
          actions={actions?.(entry, index)}
        />
      ))}
    </ul>
  );
}

function ValueRow({
  entry,
  depth,
  defaultExpandedDepth,
  actions,
}: {
  entry: ValueEntry;
  depth: number;
  defaultExpandedDepth: number;
  actions?: ReactNode;
}) {
  const { key, value, note, duplicate } = entry;
  const name = (
    <span className="value-tree-key" title={key}>
      {dottedKey(key)}
      {duplicate ? (
        <Badge
          className="value-tree-duplicate"
          title="Repeated key. Columns and filters use the first occurrence."
        >
          duplicate
        </Badge>
      ) : null}
    </span>
  );
  // Every row reserves the caret gutter, so leaf and branch keys align.
  if (value.kind !== "list" && value.kind !== "map") {
    return (
      <li className="value-tree-row">
        <span className="value-tree-caret" aria-hidden="true" />
        {name}
        <span className="value-tree-value">
          <ValueScalar node={value} typeTag={!note} />
          {note ? <span className="value-tree-note">{note}</span> : null}
        </span>
        {actions ? <span className="value-tree-actions">{actions}</span> : null}
      </li>
    );
  }
  const entries: ValueEntry[] =
    value.kind === "map"
      ? value.entries
      : value.items.map((item, index) => ({ key: `[${index}]`, value: item }));
  return (
    <li className="value-tree-branch">
      <details open={depth < defaultExpandedDepth}>
        <summary className="value-tree-row">
          <span className="value-tree-caret" aria-hidden="true" />
          {name}
          <span className="value-tree-value value-tree-shape">
            {containerLabel(value)}
          </span>
          {actions ? <span className="value-tree-actions">{actions}</span> : null}
        </summary>
        {entries.length ? (
          <ul>
            {entries.map((child, index) => (
              <ValueRow
                key={`${child.key}:${index}`}
                entry={child}
                depth={depth + 1}
                defaultExpandedDepth={defaultExpandedDepth}
              />
            ))}
          </ul>
        ) : null}
      </details>
    </li>
  );
}

/** Let dotted semantic-convention keys wrap after a dot rather than mid-word. */
function dottedKey(key: string): ReactNode {
  const parts = key.split(".");
  return parts.length === 1
    ? key
    : parts.map((part, index) => (
        <span key={index}>
          {index ? "." : null}
          {index ? <wbr /> : null}
          {part}
        </span>
      ));
}

/** URLs wrap after a slash rather than mid-segment; other strings are unchanged. */
function breakable(value: string): ReactNode {
  if (!/^[a-z][a-z0-9+.-]*:\/\//i.test(value) || value.length > 2048) return value;
  return value.split(/(?<=\/)/).map((part, index) => (
    <span key={index}>
      {index ? <wbr /> : null}
      {part}
    </span>
  ));
}

function containerLabel(node: ValueNode): string {
  const n = childCount(node);
  return node.kind === "list"
    ? `[ ${n} ${n === 1 ? "item" : "items"} ]`
    : `{ ${n} ${n === 1 ? "field" : "fields"} }`;
}

/** One scalar, coloured by kind; integers, doubles and bytes carry a type tag. */
export function ValueScalar({
  node,
  typeTag = true,
}: {
  node: ValueNode;
  typeTag?: boolean;
}): ReactNode {
  switch (node.kind) {
    case "string":
      return node.value === "" ? (
        <span className="value-empty" title="Empty string">
          ""
        </span>
      ) : (
        <span className="value-string">{breakable(node.value)}</span>
      );
    case "int":
    case "double":
      return (
        <>
          <span className="value-number">{String(node.value)}</span>
          {typeTag ? <span className="value-tree-type">{node.kind}</span> : null}
        </>
      );
    case "text":
      return <span className="value-text">{node.value}</span>;
    case "number":
      return <span className="value-number">{String(node.value)}</span>;
    case "bool":
      return <span className="value-keyword">{String(node.value)}</span>;
    case "null":
      return <span className="value-empty">null</span>;
    case "empty":
      return <span className="value-empty">no value</span>;
    case "absent":
      return <span className="value-empty">—</span>;
    case "nested":
      return (
        <span className="value-empty" title="Array, key/value list or empty value; open the OTLP tab">
          nested
        </span>
      );
    case "bytes": {
      const hex = bytesHex(node.value);
      return (
        <>
          <span className="value-number" title={`base64 ${node.value}`}>
            {hex === undefined ? node.value : hex ? `0x${hex}` : "0x"}
          </span>
          {typeTag ? <span className="value-tree-type">bytes</span> : null}
        </>
      );
    }
    case "raw":
      return <code className="value-raw">{JSON.stringify(node.value)}</code>;
    case "list":
    case "map":
      return <span className="value-tree-shape">{containerLabel(node)}</span>;
  }
}

/** Larger documents stay plain text instead of producing a span per token. */
const HIGHLIGHT_LIMIT = 256 * 1024;
const TOKEN =
  /("(?:\\.|[^"\\])*")(\s*:)?|\b(?:true|false|null)\b|-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?/g;

/** Pretty-printed JSON with keys, strings, numbers and keywords coloured. */
export function JsonCode({ value }: { value: unknown }) {
  const text = JSON.stringify(value, null, 2) ?? "undefined";
  if (text.length > HIGHLIGHT_LIMIT)
    return (
      <pre className="json-code">
        <code>{text}</code>
      </pre>
    );
  const parts: ReactNode[] = [];
  let last = 0;
  for (const match of text.matchAll(TOKEN)) {
    const index = match.index;
    if (index > last) parts.push(text.slice(last, index));
    const [token, quoted, colon] = match;
    const className = quoted
      ? colon
        ? "value-tree-key"
        : "value-string"
      : /^[tfn]/.test(token)
        ? "value-keyword"
        : "value-number";
    parts.push(
      <span key={index} className={className}>
        {quoted ?? token}
      </span>,
    );
    if (colon) parts.push(colon);
    last = index + token.length;
  }
  parts.push(text.slice(last));
  return (
    <pre className="json-code">
      <code>{parts}</code>
    </pre>
  );
}

