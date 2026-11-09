import type { Objects } from "@o11y/api";

type Source = "Event" | "Observed" | "Ingested";
export type LogTime =
  | { kind: "known"; source: Source; unixNano: string }
  | { kind: "invalid"; source: Source; unixNano: string }
  | { kind: "unknown" };

/** Select a display time without rewriting any original timestamp. */
export function bestLogTime(
  row: Pick<
    Objects.O11yLogRow,
    "timeUnixNano" | "observedTimeUnixNano" | "ingestedAtUnixNano"
  >,
): LogTime {
  const candidates: readonly [Source, string][] = [
    ["Event", row.timeUnixNano],
    ["Observed", row.observedTimeUnixNano],
    ["Ingested", row.ingestedAtUnixNano],
  ];
  for (const [source, unixNano] of candidates) {
    if (
      !/^\d+$/.test(unixNano) ||
      unixNano.length > 20 ||
      BigInt(unixNano) > (1n << 64n) - 1n
    )
      return { kind: "invalid", source, unixNano };
    if (BigInt(unixNano) !== 0n) return { kind: "known", source, unixNano };
  }
  return { kind: "unknown" };
}
