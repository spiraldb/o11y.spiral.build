import type { JsonValue } from "@o11y/api";
import { expect, it } from "vitest";

import { valueKinds } from "./log-attributes.ts";

import {
  bytesHex,
  fromJson,
  fromOtlpAnyValue,
  fromOtlpKeyValues,
} from "./value-tree-model.ts";

it("keeps OTLP scalar types distinct and 64-bit integers exact", () => {
  expect(fromOtlpAnyValue({ intValue: "-9223372036854775808" })).toEqual({
    kind: "int",
    value: "-9223372036854775808",
  });
  expect(fromOtlpAnyValue({ stringValue: "42" })).toEqual({ kind: "string", value: "42" });
  expect(fromOtlpAnyValue({ doubleValue: "NaN" })).toEqual({ kind: "double", value: "NaN" });
  expect(fromOtlpAnyValue({})).toEqual({ kind: "empty" });
  expect(fromOtlpAnyValue(undefined)).toEqual({ kind: "empty" });
  expect(bytesHex("AP8=")).toBe("00ff");
  expect(bytesHex("not base64!")).toBeUndefined();
});

it("shows unrecognised or mistyped shapes verbatim instead of guessing", () => {
  const shapes: JsonValue[] = [
    { stringValue: 1 },
    { stringValueStrindex: 3 },
    { stringValue: "a", intValue: "1" },
    "bare",
  ];
  for (const value of shapes)
    expect(fromOtlpAnyValue(value)).toEqual({ kind: "raw", value });
  expect(fromOtlpKeyValues([{ value: { stringValue: "x" } }])).toEqual([
    { key: "[0]", value: { kind: "raw", value: { value: { stringValue: "x" } } } },
  ]);
});

it("keeps wire order and marks later repeats of a key", () => {
  const entries = fromOtlpKeyValues([
    { key: "a", value: { boolValue: true } },
    { key: "b" },
    { key: "a", value: { kvlistValue: { values: [{ key: "a", value: { stringValue: "" } }] } } },
  ]);
  expect(entries.map((e) => [e.key, e.value.kind, e.duplicate ?? false])).toEqual([
    ["a", "bool", false],
    ["b", "empty", false],
    ["a", "map", true],
  ]);
  // Keys repeat independently inside each nested list.
  expect(entries[2]!.value).toEqual({
    kind: "map",
    entries: [{ key: "a", value: { kind: "string", value: "" } }],
  });
});

it("maps plain JSON without reinterpreting strings", () => {
  expect(fromJson({ n: 1.5, s: "1", l: [null] })).toEqual({
    kind: "map",
    entries: [
      { key: "n", value: { kind: "number", value: 1.5 } },
      { key: "s", value: { kind: "string", value: "1" } },
      { key: "l", value: { kind: "list", items: [{ kind: "null" }] } },
    ],
  });
});

it("reports a column's scalar types so only mixed columns tag their cells", () => {
  expect(
    valueKinds([
      { type: "double", double: "1.5" },
      { type: "gap", gap: "absent" },
      { type: "double", double: "2" },
      undefined,
    ]),
  ).toEqual(["double"]);
  expect(
    valueKinds([
      { type: "string", string: "200" },
      { type: "int", int: "200" },
      { type: "gap", gap: "non_scalar" },
    ]),
  ).toEqual(["int", "string"]);
});
