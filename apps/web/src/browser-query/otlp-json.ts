// OTLP JSON for a stored log record and its optional Resource and Scope messages, decoded from
// the protobuf the writer stored. Known fields render with the OTLP JSON encodings; unknown
// fields are skipped. Object keys are in sorted order, as the service rendered them.
import { BinaryReader, WireType } from "@bufbuild/protobuf/wire";

import { base64, hex } from "./wire.ts";

const MAX_ITEMS = 32_768;
// A key/value list adds several JSON containers for each nested OTLP value. Leave room for the
// enclosing record and the API envelope within the standard JSON parser depth.
const MAX_VALUE_DEPTH = 24;

export type Json = null | boolean | number | string | Json[] | { [key: string]: Json };

export class OtlpJsonError extends Error {
  constructor(readonly kind: "malformed" | "structure_limit") {
    super(`stored OTLP payload is ${kind === "malformed" ? "malformed" : "too large to render"}`);
  }
}
const malformed = () => new OtlpJsonError("malformed");

export interface LogPayloadJson {
  record: Json;
  resource?: Json;
  scope?: Json;
}

/** Decode the stored messages. The caller bounds their byte lengths first. */
export function decodeLogPayloadJson(
  record: Uint8Array,
  resource: Uint8Array | null,
  scope: Uint8Array | null,
): LogPayloadJson {
  const budget = { remaining: MAX_ITEMS };
  try {
    const result: LogPayloadJson = { record: logRecord(record, budget) };
    if (resource) result.resource = resourceJson(resource, budget);
    if (scope) result.scope = scopeJson(scope, budget);
    return result;
  } catch (error) {
    if (error instanceof OtlpJsonError) throw error;
    throw malformed();
  }
}

interface Budget {
  remaining: number;
}
function charge(budget: Budget, items: number) {
  budget.remaining -= items;
  if (budget.remaining < 0) throw new OtlpJsonError("structure_limit");
}

const utf8 = new TextDecoder("utf-8", { fatal: true });

/** One field of a message, read with the wire type its schema requires. */
type Field = { no: number; wireType: WireType; reader: BinaryReader };

function* fields(bytes: Uint8Array): Generator<Field> {
  const reader = new BinaryReader(bytes);
  while (reader.pos < reader.len) {
    const [no, wireType] = reader.tag();
    if (no === 0) throw malformed();
    yield { no, wireType, reader };
  }
  if (reader.pos !== reader.len) throw malformed();
}

function expect(field: Field, wireType: WireType) {
  if (field.wireType !== wireType) throw malformed();
}
function string(field: Field): string {
  expect(field, WireType.LengthDelimited);
  return utf8.decode(field.reader.bytes());
}
function bytes(field: Field): Uint8Array {
  expect(field, WireType.LengthDelimited);
  return field.reader.bytes();
}
function varint32(field: Field, signed: boolean): number {
  expect(field, WireType.Varint);
  return signed ? field.reader.int32() : field.reader.uint32();
}

/** Skip a field this decoder does not render, after checking it is well formed. */
function skip(field: Field) {
  field.reader.skip(field.wireType, field.no);
}

function sorted(entries: [string, Json][]): { [key: string]: Json } {
  entries.sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
  return Object.fromEntries(entries);
}

type AnyValue =
  | { case: "stringValue"; value: string }
  | { case: "boolValue"; value: boolean }
  | { case: "intValue"; value: bigint }
  | { case: "doubleValue"; value: number }
  | { case: "bytesValue"; value: Uint8Array }
  | { case: "arrayValue"; value: Uint8Array[] }
  | { case: "kvlistValue"; value: Uint8Array[] }
  | { case: "stringValueStrindex"; value: number };

/** Decode an `AnyValue`; a oneof field that repeats keeps the last one, as prost does. */
function anyValue(message: Uint8Array): AnyValue | undefined {
  let value: AnyValue | undefined;
  for (const field of fields(message)) {
    switch (field.no) {
      case 1:
        value = { case: "stringValue", value: string(field) };
        break;
      case 2:
        expect(field, WireType.Varint);
        value = { case: "boolValue", value: field.reader.bool() };
        break;
      case 3:
        expect(field, WireType.Varint);
        value = { case: "intValue", value: BigInt(field.reader.int64()) };
        break;
      case 4:
        expect(field, WireType.Bit64);
        value = { case: "doubleValue", value: field.reader.double() };
        break;
      case 5:
      case 6: {
        // A repeated message field of an embedded message merges, so a second ArrayValue
        // appends its values to the first.
        const kind = field.no === 5 ? "arrayValue" : "kvlistValue";
        const nested = repeatedMessages(bytes(field), 1);
        value =
          value?.case === kind ? { case: kind, value: [...value.value, ...nested] } : { case: kind, value: nested };
        break;
      }
      case 7:
        value = { case: "bytesValue", value: bytes(field) };
        break;
      case 8:
        value = { case: "stringValueStrindex", value: varint32(field, true) };
        break;
      default:
        skip(field);
    }
  }
  return value;
}

function repeatedMessages(message: Uint8Array, no: number): Uint8Array[] {
  const values: Uint8Array[] = [];
  for (const field of fields(message)) {
    if (field.no === no) values.push(bytes(field));
    else skip(field);
  }
  return values;
}

/** OTLP JSON spells non-finite doubles as strings. */
function double(value: number): Json {
  if (Number.isNaN(value)) return "NaN";
  if (value === Infinity) return "Infinity";
  if (value === -Infinity) return "-Infinity";
  return value;
}

function anyValueJson(message: Uint8Array, budget: Budget, depth: number): Json {
  if (depth > MAX_VALUE_DEPTH) throw new OtlpJsonError("structure_limit");
  const value = anyValue(message);
  if (!value) return {};
  switch (value.case) {
    case "stringValue":
    case "boolValue":
    case "stringValueStrindex":
      return { [value.case]: value.value };
    case "intValue":
      return { intValue: value.value.toString() };
    case "doubleValue":
      return { doubleValue: double(value.value) };
    case "bytesValue":
      return { bytesValue: base64(value.value) };
    case "arrayValue":
      charge(budget, value.value.length);
      return {
        arrayValue: { values: value.value.map((item) => anyValueJson(item, budget, depth + 1)) },
      };
    case "kvlistValue":
      return { kvlistValue: { values: keyValues(value.value, budget, depth + 1) } };
  }
}

function keyValues(messages: Uint8Array[], budget: Budget, depth: number): Json[] {
  charge(budget, messages.length);
  return messages.map((message) => {
    let key = "";
    let value: Uint8Array | undefined;
    let keyStrindex = 0;
    for (const field of fields(message)) {
      if (field.no === 1) key = string(field);
      else if (field.no === 2) value = merge(value, bytes(field));
      else if (field.no === 3) keyStrindex = varint32(field, true);
      else skip(field);
    }
    const entries: [string, Json][] = [["key", key]];
    if (value) entries.push(["value", anyValueJson(value, budget, depth)]);
    if (keyStrindex !== 0) entries.push(["keyStrindex", keyStrindex]);
    return sorted(entries);
  });
}

/** A singular message field that repeats merges, which for these messages is concatenation. */
function merge(previous: Uint8Array | undefined, next: Uint8Array): Uint8Array {
  if (!previous) return next;
  const merged = new Uint8Array(previous.length + next.length);
  merged.set(previous);
  merged.set(next, previous.length);
  return merged;
}

function logRecord(message: Uint8Array, budget: Budget): Json {
  let time = 0n;
  let observed = 0n;
  let severityNumber = 0;
  let severityText = "";
  let body: Uint8Array | undefined;
  const attributes: Uint8Array[] = [];
  let dropped = 0;
  let flags = 0;
  let traceId: Uint8Array = new Uint8Array(0);
  let spanId: Uint8Array = new Uint8Array(0);
  let eventName = "";
  for (const field of fields(message)) {
    switch (field.no) {
      case 1:
        expect(field, WireType.Bit64);
        time = BigInt(field.reader.fixed64());
        break;
      case 11:
        expect(field, WireType.Bit64);
        observed = BigInt(field.reader.fixed64());
        break;
      case 2:
        severityNumber = varint32(field, true);
        break;
      case 3:
        severityText = string(field);
        break;
      case 5:
        body = merge(body, bytes(field));
        break;
      case 6:
        attributes.push(bytes(field));
        break;
      case 7:
        dropped = varint32(field, false);
        break;
      case 8:
        expect(field, WireType.Bit32);
        flags = field.reader.fixed32();
        break;
      case 9:
        traceId = bytes(field);
        break;
      case 10:
        spanId = bytes(field);
        break;
      case 12:
        eventName = string(field);
        break;
      default:
        skip(field);
    }
  }
  const entries: [string, Json][] = [
    ["timeUnixNano", BigInt.asUintN(64, time).toString()],
    ["observedTimeUnixNano", BigInt.asUintN(64, observed).toString()],
    ["severityNumber", severityNumber],
    ["severityText", severityText],
    ["attributes", keyValues(attributes, budget, 0)],
    ["droppedAttributesCount", dropped],
    ["flags", flags],
    ["traceId", hex(traceId)],
    ["spanId", hex(spanId)],
    ["eventName", eventName],
  ];
  if (body) entries.push(["body", anyValueJson(body, budget, 0)]);
  return sorted(entries);
}

function resourceJson(message: Uint8Array, budget: Budget): Json {
  const attributes: Uint8Array[] = [];
  let dropped = 0;
  const entities: Uint8Array[] = [];
  for (const field of fields(message)) {
    if (field.no === 1) attributes.push(bytes(field));
    else if (field.no === 2) dropped = varint32(field, false);
    else if (field.no === 3) entities.push(bytes(field));
    else skip(field);
  }
  charge(budget, entities.length);
  const entityRefs = entities.map((entity) => entityJson(entity, budget));
  return sorted([
    ["attributes", keyValues(attributes, budget, 0)],
    ["droppedAttributesCount", dropped],
    ["entityRefs", entityRefs],
  ]);
}

function entityJson(message: Uint8Array, budget: Budget): Json {
  let schemaUrl = "";
  let type = "";
  const idKeys: string[] = [];
  const descriptionKeys: string[] = [];
  for (const field of fields(message)) {
    if (field.no === 1) schemaUrl = string(field);
    else if (field.no === 2) type = string(field);
    else if (field.no === 3) idKeys.push(string(field));
    else if (field.no === 4) descriptionKeys.push(string(field));
    else skip(field);
  }
  charge(budget, idKeys.length + descriptionKeys.length);
  return sorted([
    ["schemaUrl", schemaUrl],
    ["type", type],
    ["idKeys", idKeys],
    ["descriptionKeys", descriptionKeys],
  ]);
}

function scopeJson(message: Uint8Array, budget: Budget): Json {
  let name = "";
  let version = "";
  const attributes: Uint8Array[] = [];
  let dropped = 0;
  for (const field of fields(message)) {
    if (field.no === 1) name = string(field);
    else if (field.no === 2) version = string(field);
    else if (field.no === 3) attributes.push(bytes(field));
    else if (field.no === 4) dropped = varint32(field, false);
    else skip(field);
  }
  return sorted([
    ["name", name],
    ["version", version],
    ["attributes", keyValues(attributes, budget, 0)],
    ["droppedAttributesCount", dropped],
  ]);
}
