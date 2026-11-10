import type { JsonValue, Objects } from "@o11y/api";

import type { ValueNode } from "./value-tree-model.ts";

export const MAX_ATTRIBUTE_COLUMNS = 16;
export const MAX_ATTRIBUTE_FILTERS = 8;
const MAX_BYTES = 1024;
const INT64_MIN = -(1n << 63n);
const INT64_MAX = (1n << 63n) - 1n;

type Ref = Objects.O11yLogAttributeRef;
type Filter = Objects.O11yLogAttributeFilter;
type Literal = Objects.O11yLogAttributeLiteral;

const utf8Bytes = (value: string) => new TextEncoder().encode(value).length;

export function sameAttribute(a: Ref, b: Ref): boolean {
  return a.source === b.source && a.key === b.key;
}

/** Column and token label: resource attributes carry their source. */
export function attributeLabel(ref: Ref): string {
  return ref.source === "resource" ? `resource.${ref.key}` : ref.key;
}

/** Display text for a literal: strings are quoted so `200` and `"200"` read differently. */
export function literalText(literal: Literal): string {
  switch (literal.type) {
    case "string":
      return JSON.stringify(literal.string);
    case "int":
      return String(literal.int);
    case "bool":
      return String(literal.bool);
    default:
      return literal.type;
  }
}

/** The filter literal for a decoded OTLP value, when equality on it is supported. */
export function literalFor(node: ValueNode): Literal | undefined {
  switch (node.kind) {
    case "string":
      return utf8Bytes(node.value) <= MAX_BYTES
        ? { type: "string", string: node.value }
        : undefined;
    case "int":
      return { type: "int", int: node.value };
    case "bool":
      return { type: "bool", bool: node.value };
    default:
      return undefined;
  }
}

/** Map a returned attribute value onto the shared value tree model. */
export function attributeNode(value: Objects.O11yLogAttributeValue | undefined): ValueNode {
  switch (value?.type) {
    case "string":
      return { kind: "string", value: value.string as string };
    case "int":
      return { kind: "int", value: value.int as string };
    case "double":
      return { kind: "double", value: value.double as string };
    case "bool":
      return { kind: "bool", value: value.bool as boolean };
    case "bytes":
      return { kind: "bytes", value: value.bytes as string };
    case "gap":
      return value.gap === "non_scalar" ? { kind: "nested" } : { kind: "absent" };
    default:
      return { kind: "raw", value: (value ?? null) as JsonValue };
  }
}

/** The distinct scalar types among returned values, ignoring absent and nested ones. */
export function valueKinds(
  values: readonly (Objects.O11yLogAttributeValue | undefined)[],
): string[] {
  const kinds = new Set<string>();
  for (const value of values) if (value && value.type !== "gap") kinds.add(value.type);
  return [...kinds].sort();
}

function fail(): never {
  throw new Error(
    `Attribute keys and string values must fit 1,024 UTF-8 bytes; use at most ${MAX_ATTRIBUTE_COLUMNS} distinct columns and ${MAX_ATTRIBUTE_FILTERS} attribute filters.`,
  );
}

function checkRef(ref: Ref) {
  if (
    (ref.source !== "record" && ref.source !== "resource") ||
    !ref.key ||
    utf8Bytes(ref.key) > MAX_BYTES
  )
    fail();
}

function checkLiteral(literal: Literal) {
  if (literal.type === "string") {
    if (typeof literal.string !== "string" || utf8Bytes(literal.string) > MAX_BYTES) fail();
  } else if (literal.type === "int") {
    if (typeof literal.int !== "string" || !/^-?(0|[1-9][0-9]{0,18})$/.test(literal.int)) fail();
    const value = BigInt(literal.int);
    if (value < INT64_MIN || value > INT64_MAX) fail();
  } else if (literal.type === "bool") {
    if (typeof literal.bool !== "boolean") fail();
  } else fail();
}

/** The same bounds the service enforces, checked before a search is sent. */
export function validateAttributes(columns: readonly Ref[], filters: readonly Filter[]) {
  if (columns.length > MAX_ATTRIBUTE_COLUMNS || filters.length > MAX_ATTRIBUTE_FILTERS) fail();
  columns.forEach((column, index) => {
    checkRef(column);
    if (columns.findIndex((other) => sameAttribute(other, column)) !== index) fail();
  });
  for (const filter of filters) {
    checkRef(filter.attribute);
    checkLiteral(filter.value);
  }
}

function record(value: unknown, keys: string[]): Record<string, unknown> {
  if (!value || typeof value !== "object" || Array.isArray(value)) fail();
  const object = value as Record<string, unknown>;
  if (Object.keys(object).some((key) => !keys.includes(key))) fail();
  return object;
}

function parseRef(value: unknown): Ref {
  const ref = record(value, ["source", "key"]);
  if (typeof ref.key !== "string" || typeof ref.source !== "string") fail();
  return { source: ref.source, key: ref.key };
}

function parseLiteral(value: unknown): Literal {
  const literal = record(value, ["type", "string", "int", "bool"]);
  const arm = literal.type;
  if (
    (arm !== "string" && arm !== "int" && arm !== "bool") ||
    Object.keys(literal).length !== 2 ||
    !(arm in literal)
  )
    fail();
  return { type: arm, [arm]: literal[arm] } as Literal;
}

/** Parse untrusted saved-view JSON into checked attribute columns and filters. */
export function parseAttributes(
  columns: unknown,
  filters: unknown,
): { attributeColumns: Ref[]; attributeFilters: Filter[] } {
  if (
    (columns !== undefined && !Array.isArray(columns)) ||
    (filters !== undefined && !Array.isArray(filters))
  )
    fail();
  const attributeColumns = ((columns ?? []) as unknown[]).map(parseRef);
  const attributeFilters = ((filters ?? []) as unknown[]).map((value) => {
    const filter = record(value, ["attribute", "value"]);
    return { attribute: parseRef(filter.attribute), value: parseLiteral(filter.value) };
  });
  validateAttributes(attributeColumns, attributeFilters);
  return { attributeColumns, attributeFilters };
}
