// The canonical V1 series key that ingestion writes for every metric point, decoded back into
// the metric's descriptor and its tags, and the display text of attribute values: the inverse
// of the service's `series_identity`, rejecting whatever it could not have produced.
import { rustDouble } from "./logs.ts";
import { hex } from "./wire.ts";

const PREFIX = new TextEncoder().encode("o11y/otel-series/v1\0");
const MAX_DEPTH = 64;

export class SeriesKeyError extends Error {
  constructor() {
    super("malformed series key");
  }
}

/** An OTLP `AnyValue`; `empty` is a value with no field set. */
export type AnyValue =
  | { type: "empty" }
  | { type: "string"; value: string }
  | { type: "bool"; value: boolean }
  | { type: "int"; value: bigint }
  | { type: "double"; value: number }
  | { type: "bytes"; value: Uint8Array }
  | { type: "array"; values: AnyValue[] }
  | { type: "map"; values: KeyValue[] };
/** An attribute; `value` is undefined when the key has no value at all. */
export interface KeyValue {
  key: string;
  value?: AnyValue;
}

export type SeriesFamily =
  | { family: 0 }
  | { family: 1; isMonotonic: boolean; temporality: number }
  | { family: 2 | 3; temporality: number }
  | { family: 4 };

export interface DecodedSeries {
  resourceAttributes: KeyValue[];
  scopeName: string;
  scopeVersion: string;
  scopeAttributes: KeyValue[];
  metricName: string;
  unit: string;
  family: SeriesFamily;
  pointAttributes: KeyValue[];
}

const decoder = new TextDecoder("utf-8", { fatal: true });

class Reader {
  private offset = 0;
  constructor(private readonly bytes: Uint8Array) {}
  get remaining() {
    return this.bytes.length - this.offset;
  }
  take(n: number): Uint8Array {
    if (n > this.remaining) throw new SeriesKeyError();
    const out = this.bytes.subarray(this.offset, this.offset + n);
    this.offset += n;
    return out;
  }
  byte(): number {
    return this.take(1)[0];
  }
  private view(n: number): DataView {
    const bytes = this.take(n);
    return new DataView(bytes.buffer, bytes.byteOffset, n);
  }
  i32(): number {
    return this.view(4).getInt32(0);
  }
  u64(): bigint {
    return this.view(8).getBigUint64(0);
  }
  /** A collection count no larger than the remaining bytes allow at `minBytes` per element. */
  count(minBytes: number): number {
    const n = this.u64();
    if (n > BigInt(Math.floor(this.remaining / minBytes))) throw new SeriesKeyError();
    return Number(n);
  }
  bytesField(): Uint8Array {
    const n = this.u64();
    if (n > BigInt(this.remaining)) throw new SeriesKeyError();
    return this.take(Number(n));
  }
  string(): string {
    try {
      return decoder.decode(this.bytesField());
    } catch (error) {
      if (error instanceof SeriesKeyError) throw error;
      throw new SeriesKeyError();
    }
  }
  bool(): boolean {
    const value = this.byte();
    if (value > 1) throw new SeriesKeyError();
    return value === 1;
  }
  attributes(depth: number): KeyValue[] {
    if (depth > MAX_DEPTH) throw new SeriesKeyError();
    const n = this.count(9);
    const out: KeyValue[] = [];
    for (let i = 0; i < n; i++) {
      const key = this.string();
      const previous = out.at(-1);
      if (previous && compareUtf8(previous.key, key) >= 0) throw new SeriesKeyError();
      out.push({ key, value: this.value(depth + 1) });
    }
    return out;
  }
  /** Undefined for an absent value (tag 0), which only a map entry can hold. */
  value(depth: number): AnyValue | undefined {
    if (depth > MAX_DEPTH) throw new SeriesKeyError();
    switch (this.byte()) {
      case 0:
        return undefined;
      case 1:
        return { type: "empty" };
      case 2:
        return { type: "string", value: this.string() };
      case 3:
        return { type: "bool", value: this.bool() };
      case 4:
        return { type: "int", value: this.view(8).getBigInt64(0) };
      case 5:
        return { type: "double", value: this.view(8).getFloat64(0) };
      case 6:
        return { type: "bytes", value: this.bytesField().slice() };
      case 7: {
        const n = this.count(1);
        const values: AnyValue[] = [];
        for (let i = 0; i < n; i++) {
          const value = this.value(depth + 1);
          if (!value) throw new SeriesKeyError();
          values.push(value);
        }
        return { type: "array", values };
      }
      case 8:
        return { type: "map", values: this.attributes(depth + 1) };
      default:
        throw new SeriesKeyError();
    }
  }
}

/** Order strings by their UTF-8 bytes, as Rust orders `String`. */
export function compareUtf8(left: string, right: string): number {
  // UTF-16 order differs from code point order only for astral characters.
  const a = Array.from(left);
  const b = Array.from(right);
  for (let i = 0; i < Math.min(a.length, b.length); i++) {
    const difference = a[i].codePointAt(0)! - b[i].codePointAt(0)!;
    if (difference !== 0) return difference;
  }
  return a.length - b.length;
}

export function decodeSeriesKey(key: Uint8Array): DecodedSeries {
  if (key.length < PREFIX.length || PREFIX.some((byte, i) => key[i] !== byte))
    throw new SeriesKeyError();
  const reader = new Reader(key.subarray(PREFIX.length));
  const resourceAttributes = reader.attributes(0);
  const scopeName = reader.string();
  const scopeVersion = reader.string();
  const scopeAttributes = reader.attributes(0);
  const metricName = reader.string();
  const unit = reader.string();
  let family: SeriesFamily;
  switch (reader.byte()) {
    case 0:
      family = { family: 0 };
      break;
    case 1: {
      const isMonotonic = reader.bool();
      family = { family: 1, isMonotonic, temporality: reader.i32() };
      break;
    }
    case 2:
      family = { family: 2, temporality: reader.i32() };
      break;
    case 3:
      family = { family: 3, temporality: reader.i32() };
      break;
    case 4:
      family = { family: 4 };
      break;
    default:
      throw new SeriesKeyError();
  }
  const pointAttributes = reader.attributes(0);
  if (reader.remaining !== 0) throw new SeriesKeyError();
  return {
    resourceAttributes,
    scopeName,
    scopeVersion,
    scopeAttributes,
    metricName,
    unit,
    family,
    pointAttributes,
  };
}

/** A double as Rust's `Display` prints it, including `NaN`, `inf` and `-inf`. */
function displayDouble(value: number): string {
  if (Number.isNaN(value)) return "NaN";
  if (value === Infinity) return "inf";
  if (value === -Infinity) return "-inf";
  return rustDouble(value);
}

/**
 * A finite double as serde_json writes it: the shortest round-trip digits, positional with a
 * `.0` for integral values when the decimal exponent is in [-5, 16), otherwise `1.5e-7` or
 * `1e+16`.
 */
function jsonDouble(value: number): string {
  const [mantissa, exponentText] = value.toExponential().split("e");
  const exponent = Number(exponentText);
  if (exponent < -5 || exponent >= 16) return `${mantissa}e${exponent < 0 ? "-" : "+"}${Math.abs(exponent)}`;
  const text = rustDouble(value);
  return text.includes(".") ? text : `${text}.0`;
}

/** Compact JSON of a nested value: bytes and non-finite doubles as their display text. */
function json(value: AnyValue | undefined): string {
  if (!value || value.type === "empty") return "null";
  switch (value.type) {
    case "string":
      return JSON.stringify(value.value);
    case "bool":
      return String(value.value);
    case "int":
      return value.value.toString();
    case "double":
      return Number.isFinite(value.value)
        ? jsonDouble(value.value)
        : JSON.stringify(displayDouble(value.value));
    case "bytes":
      return JSON.stringify(hex(value.value));
    case "array":
      return `[${value.values.map(json).join(",")}]`;
    case "map":
      // Decoded keys are already in canonical (sorted) order.
      return `{${value.values.map((kv) => `${JSON.stringify(kv.key)}:${json(kv.value)}`).join(",")}}`;
  }
}

/**
 * Display text of an attribute value: a string as-is, an integer in decimal, a boolean as
 * `true` or `false`, a double as Rust displays it, bytes in lowercase hex, and arrays and maps
 * as compact JSON. An absent or empty value is the empty string.
 */
export function attributeText(value: AnyValue | undefined): string {
  if (!value) return "";
  switch (value.type) {
    case "empty":
      return "";
    case "string":
      return value.value;
    case "bool":
      return String(value.value);
    case "int":
      return value.value.toString();
    case "double":
      return displayDouble(value.value);
    case "bytes":
      return hex(value.value);
    case "array":
    case "map":
      return json(value);
  }
}
