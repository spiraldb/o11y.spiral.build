// Test support: a Table whose scans run their filters and projections in ScanDAL's own WASM
// runtime, so tests exercise the real kernels the hosted ScanDAL runs. Emits are applied here as
// ScanDAL defines them: top-k by keys, and exact group counts with an `other` row past the cap.
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import {
  Bool,
  makeData,
  makeVector,
  RecordBatch,
  Table as ArrowTable,
  Uint64,
  vectorFromArray,
  type Vector,
} from "apache-arrow";
import * as wasm from "@spiraldb/sdk/wasm";
import { BrowserScandalClient } from "@spiraldb/sdk/browser";
import {
  encodeExpression,
  OTHER_COLUMN,
  ROWS_COLUMN,
  type Expression,
  type ScanOptions,
  type Table,
} from "@spiraldb/sdk";
import { sinkBinding, type BrowserQueries, type SignalName, type TableBinding } from "./session.ts";
import type * as Wire from "./types.ts";

let client: BrowserScandalClient | undefined;
function scandal(): BrowserScandalClient {
  if (!client) {
    const require = createRequire(import.meta.url);
    wasm.initSync({ module: readFileSync(require.resolve("@spiraldb/sdk/wasm/scandal_bg.wasm")) });
    client = new BrowserScandalClient({
      wasm,
      transport: {
        open() {
          throw new Error("test tables hold no stored objects");
        },
      },
    } as never);
  }
  return client;
}

/** Evaluate named expressions row for row over `rows` with ScanDAL's kernels. */
export async function evaluate(
  rows: ArrowTable,
  projection: ReadonlyArray<{ name: string; expression: Expression }>,
): Promise<ArrowTable> {
  const batches: RecordBatch[] = [];
  for await (const batch of scandal().evaluate(
    projection.map(({ name, expression }) => ({ name, expression: encodeExpression(expression) })),
    rows,
    [],
  ))
    batches.push(batch);
  return new ArrowTable(batches);
}

/** One row per index of `rows`, as one batch per row: Arrow JS has no take. */
function take(rows: ArrowTable, indices: number[]): ArrowTable {
  if (indices.length === 0) return rows.slice(0, 0);
  return new ArrowTable(indices.flatMap((index) => rows.slice(index, index + 1).batches));
}

function values(vector: Vector): unknown[] {
  return Array.from({ length: vector.length }, (_, i) => (vector.isValid(i) ? vector.get(i) : null));
}

function compare(left: unknown, right: unknown): number {
  if (left === null || left === undefined) return right === null || right === undefined ? 0 : -1;
  if (right === null || right === undefined) return 1;
  if (left instanceof Uint8Array && right instanceof Uint8Array) {
    for (let i = 0; i < Math.min(left.length, right.length); i++)
      if (left[i] !== right[i]) return left[i] - right[i];
    return left.length - right.length;
  }
  return (left as number) < (right as number) ? -1 : (left as number) > (right as number) ? 1 : 0;
}

function withColumn(rows: ArrowTable, name: string, vector: Vector): ArrowTable {
  return rows.assign(new ArrowTable({ [name]: vector }));
}

function u64(values: bigint[]): Vector {
  return makeVector(
    makeData({ type: new Uint64(), length: values.length, data: BigUint64Array.from(values) }),
  );
}

export interface TestTableOptions {
  resourceId: string;
  versionId: string;
  /** Stable row IDs; positions by default. */
  rowIds?: bigint[];
  /** The Table's logical schema, when it differs from the rows'. */
  schema?: ArrowTable["schema"];
  /** Rows per batch the scan yields. */
  batchRows?: number;
}

/** Scans this test Table received, in order. */
export type ScanLog = ScanOptions[];

/**
 * A Table over `rows`. Scans filter with ScanDAL's kernels, then apply the emit, projection,
 * columns, row ID column and limit.
 */
export function testTable(rows: ArrowTable, options: TestTableOptions, log: ScanLog = []): Table {
  const rowIds = options.rowIds ?? rows.toArray().map((_, i) => BigInt(i));
  return {
    identity: { resourceId: options.resourceId, versionId: options.versionId },
    async schema() {
      return options.schema ?? rows.schema;
    },
    async scan(scan: ScanOptions) {
      log.push(scan);
      let indices = rows.toArray().map((_, i) => i);
      if (scan.rowIds)
        indices = indices.filter((i) =>
          scan.rowIds!.some(({ start, end }) => rowIds[i] >= start && rowIds[i] < end),
        );
      if (scan.filter) {
        const mask = values(
          (await evaluate(rows, [{ name: "m", expression: scan.filter }])).getChild("m")!,
        );
        indices = indices.filter((i) => mask[i] === true);
      }
      let selected = take(rows, indices);
      let ids = indices.map((i) => rowIds[i]);
      const emit = scan.emit as
        | { type: "topK"; topK: { keys: { column: string; descending?: boolean | null; nullsFirst?: boolean | null }[]; k: number } }
        | { type: "aggregate"; aggregate: { groups: string[]; maxGroups?: number | null } }
        | undefined;
      if (emit?.type === "topK") {
        const projected = scan.projection ? await evaluate(selected, scan.projection) : selected;
        const order = ids.map((_, i) => i);
        for (const key of [...emit.topK.keys].reverse()) {
          const keyValues = values(projected.getChild(key.column)!);
          order.sort((a, b) => {
            const left = keyValues[a];
            const right = keyValues[b];
            const nullsFirst = key.nullsFirst ?? !key.descending;
            if (left === null || right === null)
              return left === right ? 0 : (left === null) === nullsFirst ? -1 : 1;
            return key.descending ? compare(right, left) : compare(left, right);
          });
        }
        const winners = order.slice(0, emit.topK.k);
        selected = take(selected, winners);
        ids = winners.map((i) => ids[i]);
      }
      let output = scan.projection
        ? await evaluate(selected, scan.projection)
        : scan.columns
          ? selected.select(scan.columns)
          : selected;
      if (emit?.type === "aggregate") {
        output = aggregateCounts(output, emit.aggregate.groups, emit.aggregate.maxGroups ?? null);
      } else {
        if (scan.rowIdColumn) output = withColumn(output, scan.rowIdColumn, u64(ids));
        if (scan.limit !== undefined && output.numRows > 0)
          output = output.slice(0, Number(scan.limit));
      }
      const batchRows = options.batchRows ?? Math.max(output.numRows, 1);
      const batches: RecordBatch[] = [];
      for (let start = 0; start < output.numRows; start += batchRows)
        batches.push(...output.slice(start, start + batchRows).batches);
      const merged = batches.length ? new ArrowTable(batches) : output;
      return {
        schema: output.schema,
        async *batches() {
          for (const batch of merged.batches) yield batch;
          if (emit?.type === "aggregate" && merged.batches.length === 0)
            yield output.batches[0];
        },
      };
    },
  } as unknown as Table;
}

/**
 * Exact counts by distinct group values. Past `maxGroups` groups, later groups fold into one
 * row with null groups and `other` set.
 */
function aggregateCounts(rows: ArrowTable, groups: string[], maxGroups: number | null): ArrowTable {
  const columns = groups.map((name) => values(rows.getChild(name)!));
  const counts = new Map<string, { key: unknown[]; rows: bigint }>();
  let other = 0n;
  for (let i = 0; i < rows.numRows; i++) {
    const key = columns.map((column) => column[i]);
    const id = JSON.stringify(key, (_, value) => (typeof value === "bigint" ? `${value}n` : value));
    const existing = counts.get(id);
    if (existing) existing.rows += 1n;
    else if (maxGroups !== null && counts.size >= maxGroups) other += 1n;
    else counts.set(id, { key, rows: 1n });
  }
  const entries = [...counts.values()];
  const result: Record<string, Vector> = {};
  groups.forEach((name, index) => {
    const type = rows.getChild(name)!.type;
    const groupValues = entries.map((entry) => entry.key[index]);
    if (other > 0n) groupValues.push(null);
    result[name] = vectorFromArray(groupValues as never[], type);
  });
  result[ROWS_COLUMN] = u64([...entries.map((entry) => entry.rows), ...(other > 0n ? [other] : [])]);
  result[OTHER_COLUMN] = vectorFromArray(
    [...entries.map(() => false), ...(other > 0n ? [true] : [])],
    new Bool(),
  );
  return new ArrowTable(result);
}

/**
 * Browser queries over one test Table, for a sink whose signals all bind it. The Table answers
 * as missing when its resource ID is not the binding's.
 */
export function testQueries(table: Table, sink: Wire.Sink, commitId = "commit"): BrowserQueries {
  const queries = {
    rowSinkId: (sinkId: string) => sinkId,
    async binding(_sinkId: string, signal: SignalName) {
      return sinkBinding(sink, signal);
    },
    async resolve(_sinkId: string, binding: TableBinding) {
      if (table.identity.resourceId !== binding.tableId)
        throw Object.assign(new Error("missing"), { errorName: "O11Y:NotFound", status: 404 });
      return { table, commitId };
    },
  };
  return queries as unknown as BrowserQueries;
}

/** The HTTP status a query failed with, or 200. */
export async function status(promise: Promise<unknown>): Promise<number | undefined> {
  try {
    await promise;
    return 200;
  } catch (error) {
    return (error as { status?: number }).status;
  }
}
