import { describe, expect, it } from "vitest";
import { BinaryWriter } from "@bufbuild/protobuf/wire";

import golden from "./fixtures/otlp-log-payload.json";
import { decodeLogPayloadJson, OtlpJsonError } from "./otlp-json.ts";

const bytes = (value: string) => Uint8Array.from(atob(value), (c) => c.charCodeAt(0));

/** An `AnyValue` holding `inner` values as its array. */
function arrayValue(values: Uint8Array[]): Uint8Array {
  const array = new BinaryWriter();
  for (const value of values) array.uint32(10).bytes(value);
  return new BinaryWriter().uint32(42).bytes(array.finish()).finish();
}
const recordWithBody = (body: Uint8Array) => new BinaryWriter().uint32(42).bytes(body).finish();

function kind(run: () => unknown) {
  try {
    run();
  } catch (error) {
    return error instanceof OtlpJsonError ? error.kind : error;
  }
  return "ok";
}

describe("OTLP log payload JSON", () => {
  it("renders exactly what the service rendered, keys sorted", () => {
    const payload = decodeLogPayloadJson(
      bytes(golden.record),
      bytes(golden.resource),
      bytes(golden.scope),
    );
    expect(JSON.stringify(payload)).toBe(JSON.stringify(JSON.parse(golden.json)));
  });

  it("omits absent context messages", () => {
    const payload = decodeLogPayloadJson(bytes(golden.record), null, null);
    expect(payload.resource).toBeUndefined();
    expect(payload.scope).toBeUndefined();
  });

  it("bounds nesting and repeated values before rendering", () => {
    let nested: Uint8Array = new Uint8Array(0);
    for (let depth = 0; depth <= 24; depth++) nested = arrayValue([nested]);
    expect(kind(() => decodeLogPayloadJson(recordWithBody(nested), null, null))).toBe(
      "structure_limit",
    );
    const wide = arrayValue(Array.from({ length: 32_769 }, () => new Uint8Array(0)));
    expect(kind(() => decodeLogPayloadJson(recordWithBody(wide), null, null))).toBe(
      "structure_limit",
    );
  });

  it("rejects malformed protobuf", () => {
    const record = bytes(golden.record);
    const invalidUtf8 = new BinaryWriter().uint32(26).bytes(Uint8Array.of(0xff)).finish();
    const wrongWireType = new BinaryWriter().uint32(24).uint32(1).finish();
    for (const value of [record.subarray(0, record.length - 3), invalidUtf8, wrongWireType])
      expect(kind(() => decodeLogPayloadJson(value, null, null))).toBe("malformed");
  });
});
