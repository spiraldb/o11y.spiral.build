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
type Operator = Objects.O11yLogAttributeOperator;
export type LiteralType = "string" | "int" | "double" | "bool";

export const OPERATOR_SYMBOLS: Record<string, string> = {
  eq: "=",
  neq: "≠",
  lt: "<",
  lte: "≤",
  gt: ">",
  gte: "≥",
};
const EQUALITY: Operator[] = ["eq", "neq"];
const ORDERED: Operator[] = ["eq", "neq", "lt", "lte", "gt", "gte"];

/** Strings and booleans compare by equality only; numbers also order. */
export function operatorsFor(type: LiteralType): Operator[] {
  return type === "int" || type === "double" ? ORDERED : EQUALITY;
}

const DOUBLE = /^[+-]?(\d+\.?\d*|\.\d+)([eE][+-]?\d+)?$/;

/** Parse typed text from the filter draft; undefined when it is not a valid literal. */
export function parseLiteral(type: LiteralType, text: string): Literal | undefined {
  const trimmed = text.trim();
  switch (type) {
    case "string":
      return utf8Bytes(text) <= MAX_BYTES ? { type: "string", string: text } : undefined;
    case "int": {
      if (!/^-?(0|[1-9][0-9]{0,18})$/.test(trimmed)) return undefined;
      const value = BigInt(trimmed);
      return value < INT64_MIN || value > INT64_MAX ? undefined : { type: "int", int: trimmed };
    }
    case "double":
      return DOUBLE.test(trimmed) && Number.isFinite(Number(trimmed)) && trimmed.length <= 64
        ? { type: "double", double: trimmed }
        : undefined;
    case "bool":
      return trimmed === "true" || trimmed === "false"
        ? { type: "bool", bool: trimmed === "true" }
        : undefined;
  }
}

/** The draft's editable text for a literal; strings are unquoted. */
export function literalInput(literal: Literal): string {
  return literal.type === "string" ? (literal.string as string) : literalText(literal);
}

export function sameFilter(a: Filter, b: Filter): boolean {
  return (
    sameAttribute(a.attribute, b.attribute) &&
    a.operator === b.operator &&
    a.value.type === b.value.type &&
    literalText(a.value) === literalText(b.value)
  );
}

const utf8Bytes = (value: string) => new TextEncoder().encode(value).length;

export function sameAttribute(a: Ref, b: Ref): boolean {
  return a.source === b.source && a.key === b.key;
}

/** Column and token label: resource and scope attributes carry their source. */
export function attributeLabel(ref: Ref): string {
  return ref.source === "record" ? ref.key : `${ref.source}.${ref.key}`;
}

/** Display text for a literal: strings are quoted so `200` and `"200"` read differently. */
export function literalText(literal: Literal): string {
  switch (literal.type) {
    case "string":
      return JSON.stringify(literal.string);
    case "int":
      return String(literal.int);
    case "double":
      return String(literal.double);
    case "bool":
      return String(literal.bool);
    default:
      return literal.type;
  }
}

/** The filter literal for a decoded OTLP value, when it can be compared. */
export function literalFor(node: ValueNode): Literal | undefined {
  switch (node.kind) {
    case "string":
      return utf8Bytes(node.value) <= MAX_BYTES
        ? { type: "string", string: node.value }
        : undefined;
    case "int":
      return { type: "int", int: node.value };
    case "double":
      return parseLiteral("double", String(node.value));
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
    !["record", "resource", "scope"].includes(ref.source) ||
    !ref.key ||
    utf8Bytes(ref.key) > MAX_BYTES
  )
    fail();
}

function checkFilter(filter: Filter) {
  const { type } = filter.value;
  if (type !== "string" && type !== "int" && type !== "double" && type !== "bool") fail();
  const value = (filter.value as Record<string, unknown>)[type];
  if (type === "bool" ? typeof value !== "boolean" : typeof value !== "string") fail();
  if (type !== "bool") {
    const parsed = parseLiteral(type, value as string) as Record<string, unknown> | undefined;
    // Numbers must already be in the canonical form the parser accepts, untrimmed.
    if (!parsed || parsed[type] !== value) fail();
  }
  if (!operatorsFor(type).includes(filter.operator)) fail();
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
    checkFilter(filter);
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

function parseSavedLiteral(value: unknown): Literal {
  const literal = record(value, ["type", "string", "int", "double", "bool"]);
  const arm = literal.type;
  if (
    (arm !== "string" && arm !== "int" && arm !== "double" && arm !== "bool") ||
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
    const filter = record(value, ["attribute", "operator", "value"]);
    if (typeof filter.operator !== "string") fail();
    return {
      attribute: parseRef(filter.attribute),
      operator: filter.operator,
      value: parseSavedLiteral(filter.value),
    };
  });
  validateAttributes(attributeColumns, attributeFilters);
  return { attributeColumns, attributeFilters };
}
