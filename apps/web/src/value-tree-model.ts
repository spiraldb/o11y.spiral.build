import type { JsonValue } from "@o11y/api";

/**
 * A typed value for display. It is deliberately independent of OTLP so the tree can show any
 * JSON document; `fromOtlpAnyValue` maps the OTLP JSON encoding onto it.
 */
export type ValueNode =
  | { kind: "string"; value: string }
  /** Display text that is not itself a value, such as a formatted timestamp. */
  | { kind: "text"; value: string }
  /** Decimal text, so 64-bit integers keep every digit. */
  | { kind: "int"; value: string }
  /** OTLP JSON spells non-finite doubles as "NaN", "Infinity" and "-Infinity". */
  | { kind: "double"; value: number | string }
  | { kind: "bool"; value: boolean }
  /** A plain JSON number, which carries no integer/double distinction. */
  | { kind: "number"; value: number }
  /** Standard base64, as OTLP JSON encodes bytes. */
  | { kind: "bytes"; value: string }
  | { kind: "null" }
  /** An OTLP AnyValue or KeyValue without a value. */
  | { kind: "empty" }
  /** A requested key that is not present. */
  | { kind: "absent" }
  /** A present value that is not a scalar, shown in full by the OTLP inspector. */
  | { kind: "nested" }
  | { kind: "list"; items: ValueNode[] }
  | { kind: "map"; entries: ValueEntry[] }
  /** Shapes the decoder does not recognise are shown verbatim rather than guessed at. */
  | { kind: "raw"; value: JsonValue };

export type ValueEntry = {
  key: string;
  value: ValueNode;
  /** Human-readable reading of the value, such as the UTC time of a nanosecond timestamp. */
  note?: string;
  /** Set when an earlier sibling has the same key; OTLP leaves the meaning to the receiver. */
  duplicate?: boolean;
};

type JsonObject = { [key: string]: JsonValue };

function isObject(value: JsonValue | undefined): value is JsonObject {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** Map plain JSON onto the tree without interpreting any field. */
export function fromJson(value: JsonValue): ValueNode {
  if (value === null) return { kind: "null" };
  if (typeof value === "string") return { kind: "string", value };
  if (typeof value === "boolean") return { kind: "bool", value };
  if (typeof value === "number") return { kind: "number", value };
  if (Array.isArray(value)) return { kind: "list", items: value.map(fromJson) };
  return {
    kind: "map",
    entries: Object.entries(value).map(([key, child]) => ({
      key,
      value: fromJson(child),
    })),
  };
}

/** Decode one OTLP JSON `AnyValue`. */
export function fromOtlpAnyValue(value: JsonValue | undefined): ValueNode {
  if (value === undefined) return { kind: "empty" };
  if (!isObject(value)) return { kind: "raw", value };
  const keys = Object.keys(value);
  if (keys.length === 0) return { kind: "empty" };
  if (keys.length !== 1) return { kind: "raw", value };
  const v = value[keys[0]!]!;
  switch (keys[0]) {
    case "stringValue":
      if (typeof v === "string") return { kind: "string", value: v };
      break;
    case "boolValue":
      if (typeof v === "boolean") return { kind: "bool", value: v };
      break;
    case "intValue":
      if (typeof v === "string" || typeof v === "number")
        return { kind: "int", value: String(v) };
      break;
    case "doubleValue":
      if (typeof v === "number" || typeof v === "string")
        return { kind: "double", value: v };
      break;
    case "bytesValue":
      if (typeof v === "string") return { kind: "bytes", value: v };
      break;
    case "arrayValue":
      if (isObject(v) && Array.isArray(v.values ?? []))
        return {
          kind: "list",
          items: ((v.values ?? []) as JsonValue[]).map(fromOtlpAnyValue),
        };
      break;
    case "kvlistValue":
      if (isObject(v) && Array.isArray(v.values ?? []))
        return { kind: "map", entries: fromOtlpKeyValues(v.values ?? []) };
      break;
  }
  return { kind: "raw", value };
}

/** Decode an OTLP JSON `KeyValue` list in wire order, marking repeated keys. */
export function fromOtlpKeyValues(list: JsonValue | undefined): ValueEntry[] {
  if (!Array.isArray(list)) return [];
  const seen = new Set<string>();
  return list.map((item, index) => {
    if (!isObject(item) || typeof item.key !== "string")
      return { key: `[${index}]`, value: { kind: "raw", value: item } };
    const duplicate = seen.has(item.key);
    seen.add(item.key);
    return {
      key: item.key,
      value: fromOtlpAnyValue(item.value),
      ...(duplicate ? { duplicate } : {}),
    };
  });
}

/** Decode a base64 OTLP bytes value as lowercase hex, or undefined when it is not base64. */
export function bytesHex(base64: string): string | undefined {
  try {
    return Array.from(atob(base64), (c) =>
      c.charCodeAt(0).toString(16).padStart(2, "0"),
    ).join("");
  } catch {
    return undefined;
  }
}

/** Count the direct children of a container node. */
export function childCount(node: ValueNode): number {
  return node.kind === "list"
    ? node.items.length
    : node.kind === "map"
      ? node.entries.length
      : 0;
}
