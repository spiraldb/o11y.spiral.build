// Vortex expressions encoded exactly as the o11y Rust service encoded them, so ScanDAL runs the
// same kernels with the same options. The SDK's `eq`/`gte`/`and` builders emit the legacy
// `vortex.binary` function instead; these nodes use the current `vortex.compare`,
// `vortex.boolean`, `vortex.numeric` and `vortex.case_when` functions with their option bytes.
import { call, column, literal, type Expression, type Literal } from "@spiraldb/sdk";
import { BinaryWriter } from "@bufbuild/protobuf/wire";

export { column };
export type { Expression };

function node(id: string, children: Expression[], metadata: Uint8Array): Expression {
  const expression = call(id, ...children);
  expression.metadata = metadata;
  return expression;
}

/** `CompareOperator` of `vortex.compare`. */
const COMPARE = { eq: 0, notEq: 1, gt: 2, gte: 3, lt: 4, lte: 5 } as const;
export type CompareOperator = keyof typeof COMPARE;

/** `CompareOpts { op = 1; options = 2 { options = 1 { field 1 = true } } }`, proto3: a zero `op` is omitted. */
function compareOptions(op: number): Uint8Array {
  const writer = new BinaryWriter();
  if (op !== 0) writer.uint32(8).int32(op);
  return writer.uint32(18).bytes(Uint8Array.of(10, 2, 8, 1)).finish();
}

export function compare(op: CompareOperator, left: Expression, right: Expression): Expression {
  return node("vortex.compare", [left, right], compareOptions(COMPARE[op]));
}
export const eq = (left: Expression, right: Expression) => compare("eq", left, right);
export const gte = (left: Expression, right: Expression) => compare("gte", left, right);
export const lt = (left: Expression, right: Expression) => compare("lt", left, right);
export const lte = (left: Expression, right: Expression) => compare("lte", left, right);

/** Kleene conjunction, as `vortex_expr::and` builds it. */
export function and(left: Expression, right: Expression): Expression {
  return node("vortex.boolean", [left, right], new Uint8Array(0));
}

/**
 * Conjunction of two whole filters, as the Rust SDK's `Expression::and` chains them: the
 * legacy `vortex.binary` And operator.
 */
export function andFilter(left: Expression, right: Expression): Expression {
  return node("vortex.binary", [left, right], Uint8Array.of(8, 6));
}

export function isNotNull(input: Expression): Expression {
  return node("vortex.is_not_null", [input], new Uint8Array(0));
}

/** The integer storage of an extension value, such as a timestamp's i64 nanoseconds. */
export function extStorage(input: Expression): Expression {
  return node("vortex.ext.storage", [input], new Uint8Array(0));
}

const NUMERIC = { add: 0, sub: 1, mul: 2, div: 3 } as const;
export function numeric(op: keyof typeof NUMERIC, left: Expression, right: Expression): Expression {
  const metadata = NUMERIC[op] === 0 ? new Uint8Array(0) : Uint8Array.of(8, NUMERIC[op]);
  return node("vortex.numeric", [left, right], metadata);
}

/** `CASE WHEN c1 THEN v1 ... ELSE otherwise END`; option field 1 is `2 * branches + 1`. */
export function caseWhen(
  branches: ReadonlyArray<readonly [Expression, Expression]>,
  otherwise: Expression,
): Expression {
  const metadata = new BinaryWriter().uint32(8).uint32(branches.length * 2 + 1).finish();
  return node("vortex.case_when", [...branches.flat(), otherwise], metadata);
}

/** An unbound SPQL function call; ScanDAL resolves the overload from the argument types. */
export function spql(id: string, ...args: Expression[]): Expression {
  return node(id, args, new Uint8Array(0));
}

export const utf8 = (value: string) => literal({ type: "utf8", value });
export const binary = (value: Uint8Array) => literal({ type: "binary", value });
export const i32 = (value: number) => literal({ type: "i32", value });
export const i64 = (value: bigint) => literal({ type: "i64", value });
export const u8 = (value: number) => literal({ type: "u8", value });
export const f64 = (value: number) => literal({ type: "f64", value });
export const bool = (value: boolean) => literal({ type: "bool", value });
export const lit = (value: Literal) => literal(value);

const I64_MAX = (1n << 63n) - 1n;

/** An i64, saturating unsigned values past its range as `i64::try_from(..).unwrap_or(MAX)` does. */
export function saturatingI64(value: bigint): bigint {
  return value > I64_MAX ? I64_MAX : value;
}

/**
 * A UTC nanosecond timestamp literal. Times past the largest timestamp saturate, so a window
 * starting there selects nothing.
 */
export function timestampNanos(nanos: bigint): Expression {
  return literal({ type: "timestamp", unit: "ns", timezone: "UTC", value: saturatingI64(nanos) });
}

/**
 * A non-nullable struct literal of UTF-8 strings, in field order: `spql.proto.decode`'s
 * named paths. The SDK's literal builder has no struct type.
 */
export function utf8Struct(fields: ReadonlyArray<readonly [string, string]>): Expression {
  // DType { struct = 7 { names = 1; dtypes = 2 (Utf8 {}) } }
  const struct = new BinaryWriter();
  for (const [name] of fields) struct.uint32(10).string(name);
  for (let i = 0; i < fields.length; i++) struct.uint32(18).bytes(Uint8Array.of(42, 0));
  const dtype = new BinaryWriter().uint32(58).bytes(struct.finish()).finish();
  // ScalarValue { list_value = 9 { values = 1 (ScalarValue { string_value = 7 }) } }
  const list = new BinaryWriter();
  for (const [, value] of fields)
    list.uint32(10).bytes(new BinaryWriter().uint32(58).string(value).finish());
  const value = new BinaryWriter().uint32(74).bytes(list.finish()).finish();
  const scalar = new BinaryWriter().uint32(10).bytes(dtype).uint32(18).bytes(value).finish();
  return node("vortex.literal", [], new BinaryWriter().uint32(10).bytes(scalar).finish());
}

/** SQL `LIKE` with `\` escapes, as `vortex_functions::expr::like` builds it. */
export function like(input: Expression, pattern: Expression): Expression {
  return node("vortex.like", [input, pattern], new Uint8Array(0));
}

export const u64 = (value: bigint) => literal({ type: "u64", value });
