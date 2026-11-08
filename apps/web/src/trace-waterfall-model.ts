import type { Objects } from "@o11y/api";

export const MAX_WATERFALL_ROWS = 1000;
export const MAX_TRACE_DEPTH = 32;
const U64_MAX = (1n << 64n) - 1n;
const GEOMETRY_UNITS = 1_000_000n;
export type TraceRelationship =
  | "No parent ID"
  | "Parent in snapshot"
  | "Missing parent"
  | "Ambiguous parent ID"
  | "Invalid identifiers"
  | "Different trace ID"
  | "Cycle"
  | "Cyclic ancestry";
export type WaterfallRow = {
  span: Objects.O11ySpanRow;
  sourceIndex: number;
  relationship: TraceRelationship;
  duplicate: boolean;
  depth: number;
  depthCapped: boolean;
  start?: bigint;
  end?: bigint;
  timingProblem?: string;
  x?: number;
  width?: number;
};
function identifier(value: string, length: number): string | undefined {
  return value.length === length &&
    /^[0-9a-f]+$/i.test(value) &&
    !/^0+$/.test(value)
    ? value.toLowerCase()
    : undefined;
}
function nanos(value: string): bigint | undefined {
  if (!value.length || value.length > 20 || !/^\d+$/.test(value)) return;
  const time = BigInt(value);
  return time <= U64_MAX ? time : undefined;
}

/** Prepare one bounded snapshot, retaining every admitted row including duplicate IDs.
 * Only fixed-point relative coordinates (0..1,000,000) become Numbers. All times stay BigInt.
 * Parent resolution, cycle detection, depth calculation and traversal each visit <=1,000 rows.
 */
export function prepareTraceWaterfall(
  spans: readonly Objects.O11ySpanRow[],
  traceId: string,
) {
  const expectedTrace = identifier(traceId, 32);
  const input = spans.slice(0, MAX_WATERFALL_ROWS);
  const identities = new Map<string, number[]>();
  const keys = input.map((span, index) => {
    const trace = identifier(span.traceId, 32),
      id = identifier(span.spanId, 16);
    if (!trace || !id || trace !== expectedTrace) return;
    const key = `${trace}:${id}`;
    const matches = identities.get(key) ?? [];
    matches.push(index);
    identities.set(key, matches);
    return key;
  });
  const parents: (number | undefined)[] = [];
  const rows: WaterfallRow[] = input.map((span, sourceIndex) => {
    const key = keys[sourceIndex];
    let relationship: TraceRelationship = !key
      ? identifier(span.traceId, 32) !== expectedTrace
        ? "Different trace ID"
        : "Invalid identifiers"
      : "No parent ID";
    if (key && span.parentSpanId) {
      const parent = identifier(span.parentSpanId, 16);
      const matches = parent
        ? identities.get(`${expectedTrace}:${parent}`)
        : undefined;
      relationship = !parent
        ? "Invalid identifiers"
        : !matches
          ? "Missing parent"
          : matches.length > 1
            ? "Ambiguous parent ID"
            : "Parent in snapshot";
      if (matches?.length === 1) parents[sourceIndex] = matches[0];
    }
    const start = nanos(span.startTimeUnixNano),
      end = nanos(span.endTimeUnixNano);
    const timingProblem = !key
      ? "Identifiers prevent positioning"
      : start === undefined || end === undefined
        ? "Invalid uint64 timestamp"
        : start === 0n || end === 0n
          ? "Unspecified zero timestamp"
          : end < start
            ? "End precedes start"
            : undefined;
    return {
      span,
      sourceIndex,
      relationship,
      duplicate: !!key && identities.get(key)!.length > 1,
      depth: 0,
      depthCapped: false,
      start,
      end,
      timingProblem,
    };
  });
  // Follow parent pointers once per component. Grey nodes belong to the current trail.
  const color = new Uint8Array(rows.length),
    position = new Int32Array(rows.length);
  const cyclic = new Uint8Array(rows.length);
  for (let index = 0; index < rows.length; index++) {
    if (color[index]) continue;
    const trail: number[] = [];
    let cursor: number | undefined = index;
    while (cursor !== undefined && color[cursor] === 0) {
      color[cursor] = 1;
      position[cursor] = trail.length;
      trail.push(cursor);
      cursor = parents[cursor];
    }
    const touchesCycle =
      cursor !== undefined && (color[cursor] === 1 || cyclic[cursor] === 1);
    if (cursor !== undefined && color[cursor] === 1) {
      for (let offset = position[cursor]; offset < trail.length; offset++)
        rows[trail[offset]].relationship = "Cycle";
    }
    for (const node of trail) {
      color[node] = 2;
      if (touchesCycle) {
        cyclic[node] = 1;
        if (rows[node].relationship !== "Cycle")
          rows[node].relationship = "Cyclic ancestry";
      }
    }
  }
  for (let index = 0; index < rows.length; index++)
    if (cyclic[index]) parents[index] = undefined;
  const depths = new Int32Array(rows.length).fill(-1);
  for (let index = 0; index < rows.length; index++) {
    if (depths[index] !== -1) continue;
    const trail: number[] = [];
    let cursor: number | undefined = index;
    while (cursor !== undefined && depths[cursor] === -1) {
      trail.push(cursor);
      cursor = parents[cursor];
    }
    let depth = cursor === undefined ? -1 : depths[cursor];
    for (let offset = trail.length - 1; offset >= 0; offset--) {
      const node = trail[offset];
      depths[node] = ++depth;
      rows[node].depth = Math.min(depth, MAX_TRACE_DEPTH);
      rows[node].depthCapped = depth > MAX_TRACE_DEPTH;
    }
  }
  const roots: number[] = [],
    children = rows.map(() => [] as number[]);
  for (let index = 0; index < rows.length; index++) {
    const parent = parents[index];
    if (parent === undefined) roots.push(index);
    else children[parent].push(index);
  }
  const ordered: WaterfallRow[] = [],
    stack = roots.reverse();
  while (stack.length) {
    const index = stack.pop()!;
    ordered.push(rows[index]);
    for (let child = children[index].length - 1; child >= 0; child--)
      stack.push(children[index][child]);
  }
  let origin: bigint | undefined, end: bigint | undefined;
  for (const row of rows)
    if (!row.timingProblem) {
      if (origin === undefined || row.start! < origin) origin = row.start;
      if (end === undefined || row.end! > end) end = row.end;
    }
  const extent = origin === undefined ? undefined : end! - origin;
  const denominator = extent && extent > 0n ? extent : 1n;
  for (const row of rows)
    if (!row.timingProblem && origin !== undefined) {
      const first = ((row.start! - origin) * GEOMETRY_UNITS) / denominator;
      const last = ((row.end! - origin) * GEOMETRY_UNITS) / denominator;
      row.x = Number(first) / 1000;
      row.width = Number(last - first) / 1000;
    }
  return {
    rows: ordered,
    origin,
    extent,
    excess: Math.max(0, spans.length - MAX_WATERFALL_ROWS),
    invalidTiming: rows.filter((row) => row.timingProblem).length,
    duplicates: rows.filter((row) => row.duplicate).length,
    unresolvedParents: rows.filter(
      (row) =>
        !["No parent ID", "Parent in snapshot"].includes(row.relationship),
    ).length,
    depthCapped: rows.filter((row) => row.depthCapped).length,
  };
}
