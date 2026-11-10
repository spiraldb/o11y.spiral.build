import type { Objects } from "@o11y/api";
import { Skeleton } from "@spiraldb/react/controls";

import type { LogTimeWindow } from "./log-correlation.ts";

type Counts = Objects.O11yLogSeverityCounts;

/** Stacked from the bottom: the most severe first, so errors stay visible in small bars. */
const bands = [
  {
    key: "error",
    label: "Error",
    count: (c: Counts) => c.error + c.fatal,
  },
  { key: "warn", label: "Warn", count: (c: Counts) => c.warn },
  { key: "info", label: "Info", count: (c: Counts) => c.info },
  {
    key: "other",
    label: "Other",
    count: (c: Counts) => c.debug + c.trace + c.unspecified,
  },
] as const;

export const severityFacet = [
  { label: "Fatal", minimum: 21, count: (c: Counts) => c.fatal },
  { label: "Error", minimum: 17, count: (c: Counts) => c.error },
  { label: "Warn", minimum: 13, count: (c: Counts) => c.warn },
  { label: "Info", minimum: 9, count: (c: Counts) => c.info },
  { label: "Debug", minimum: 5, count: (c: Counts) => c.debug },
  { label: "Trace", minimum: 1, count: (c: Counts) => c.trace },
] as const;

function total(c: Counts): number {
  return bands.reduce((sum, band) => sum + band.count(c), 0);
}

function clock(unixNano: bigint): string {
  const iso = new Date(Number(unixNano / 1_000_000n)).toISOString();
  return iso.slice(11, 16);
}

function day(unixNano: bigint): string {
  return new Date(Number(unixNano / 1_000_000n)).toISOString().slice(5, 10);
}

export function truncationText(
  truncation: Objects.O11ySummarizeLogsResponse["truncation"],
): string | undefined {
  if (truncation === "rows_inspected")
    return "Partial: counts cover the first 1,000,000 matching records in stored order.";
  if (truncation === "time")
    return "Partial: counting stopped after 10 seconds; counts cover the records read so far.";
  if (truncation) return "Partial: a summary bound was reached.";
  return undefined;
}

const volumeSkeleton = ["30%", "55%", "40%", "70%", "45%", "60%", "35%", "50%", "65%", "40%", "55%", "30%"];

/** Log volume per bucket, stacked by severity. Clicking a bar narrows the window to it. */
export function LogVolume({
  summary,
  window,
  pending,
  error,
  onZoom,
}: {
  summary: Objects.O11ySummarizeLogsResponse | undefined;
  window: LogTimeWindow;
  pending: boolean;
  error?: string;
  onZoom: (window: LogTimeWindow) => void;
}) {
  const start = BigInt(window.startTimeUnixNano);
  const end = BigInt(window.endTimeUnixNano);
  const buckets = summary?.buckets ?? [];
  const peak = Math.max(1, ...buckets.map((bucket) => total(bucket.counts)));
  const width = BigInt(summary?.bucketWidthNanos ?? "1");
  const spansDays = end - start > 86_400_000_000_000n - 1n;
  const ticks = [0n, 1n, 2n, 3n, 4n].map((part) => start + ((end - start) * part) / 4n);
  const partial = truncationText(summary?.truncation);
  return (
    <section className="log-volume" aria-label="Log volume">
      <div className="log-volume-head">
        <strong>
          {summary
            ? `${summary.matchedRows.toLocaleString()} matching ${summary.matchedRows === 1 ? "log" : "logs"}`
            : pending
              ? "Counting logs…"
              : "Log volume"}
        </strong>
        {summary ? (
          <span className="log-volume-legend">
            {bands.map((band) => (
              <span key={band.key}>
                <i className="log-swatch" data-band={band.key} aria-hidden="true" />
                {band.label} {band.count(summary.severities).toLocaleString()}
              </span>
            ))}
          </span>
        ) : null}
        <span className="log-volume-note">
          {error ??
            partial ??
            (summary ? "Click a bar to zoom into its time range" : "")}
        </span>
      </div>
      <div className="log-volume-bars" data-pending={pending || undefined}>
        {pending && !summary
          ? volumeSkeleton.map((height, index) => (
              <Skeleton key={index} className="log-volume-skeleton" style={{ height }} />
            ))
          : null}
        {buckets.map((bucket, index) => {
          const from = BigInt(bucket.startTimeUnixNano);
          const to = from + width > end ? end : from + width;
          const count = total(bucket.counts);
          const range = `${clock(from)}–${clock(to)} UTC`;
          return (
            <button
              key={index}
              type="button"
              className="log-volume-bar"
              title={`${range}: ${count.toLocaleString()} ${count === 1 ? "log" : "logs"}`}
              aria-label={`Zoom to ${range}, ${count.toLocaleString()} logs`}
              disabled={count === 0}
              onClick={() =>
                onZoom({
                  startTimeUnixNano: from.toString(),
                  endTimeUnixNano: to.toString(),
                })
              }
            >
              {bands.map((band) => {
                const value = band.count(bucket.counts);
                return value ? (
                  <i
                    key={band.key}
                    data-band={band.key}
                    style={{ height: `${(value / peak) * 100}%` }}
                  />
                ) : null;
              })}
            </button>
          );
        })}
      </div>
      <div className="log-volume-axis" aria-hidden="true">
        {ticks.map((tick, index) => (
          <span key={index}>
            {spansDays ? `${day(tick)} ` : ""}
            {clock(tick)}
          </span>
        ))}
      </div>
    </section>
  );
}

function FacetValues({
  values,
  otherCount,
  complete,
  matched,
  onSelect,
  selected,
}: {
  values: { label: string; count: number; muted?: boolean; value: string | null }[];
  otherCount: number;
  complete: boolean;
  matched: number;
  onSelect: (value: string) => void;
  selected?: string;
}) {
  return (
    <>
      <ul>
        {values.map((item) => (
          <li key={`${item.value === null ? "null" : "v"}:${item.value}`}>
            <button
              type="button"
              className="log-facet-value"
              aria-pressed={item.value !== null && item.value === selected}
              disabled={item.value === null}
              title={
                item.value === null
                  ? "Null values cannot be selected as an exact filter"
                  : `Filter to ${JSON.stringify(item.value)}`
              }
              onClick={() => item.value !== null && onSelect(item.value)}
            >
              <span
                className="log-facet-fill"
                style={{ width: `${matched ? (item.count / matched) * 100 : 0}%` }}
                aria-hidden="true"
              />
              <span className={item.muted ? "log-facet-label muted" : "log-facet-label"}>
                {item.label}
              </span>
              <span className="log-facet-count">{item.count.toLocaleString()}</span>
            </button>
          </li>
        ))}
      </ul>
      {otherCount ? (
        <p className="log-facet-other">
          {otherCount.toLocaleString()} in other values
          {complete ? "" : " (more distinct values than tracked)"}
        </p>
      ) : null}
    </>
  );
}

function facetLabel(value: string | null | undefined): { label: string; muted: boolean } {
  if (value === null || value === undefined) return { label: "null", muted: true };
  if (value === "") return { label: "Empty string", muted: true };
  return { label: value, muted: false };
}

/** Value counts from the summary. Selecting a value applies it as an exact filter. */
export function LogFacets({
  summary,
  resourceColumns,
  service,
  severity,
  resourceFilters,
  onService,
  onSeverity,
  onResource,
  pending = false,
}: {
  summary: Objects.O11ySummarizeLogsResponse | undefined;
  pending?: boolean;
  resourceColumns: Objects.O11yLogResourceColumn[];
  service: string | undefined;
  severity: string;
  resourceFilters: Objects.O11yLogResourceFilter[];
  onService: (value: string) => void;
  onSeverity: (minimum: number) => void;
  onResource: (columnName: string, value: string) => void;
}) {
  if (!summary)
    return (
      <aside className="log-facets" aria-label="Field values">
        {pending ? (
          <div className="log-facets-skeleton" aria-hidden="true">
            {[0, 1].map((group) => (
              <section key={group}>
                <Skeleton width="5rem" />
                {[78, 52, 64, 40].map((width) => (
                  <Skeleton key={width} width={`${width}%`} />
                ))}
              </section>
            ))}
          </div>
        ) : (
          <p className="hint">Value counts are unavailable for this search.</p>
        )}
      </aside>
    );
  const matched = summary.matchedRows;
  return (
    <aside className="log-facets" aria-label="Field values">
      <section>
        <h3>Severity</h3>
        <ul>
          {severityFacet.map((level) => {
            const count = level.count(summary.severities);
            return (
              <li key={level.label}>
                <button
                  type="button"
                  className="log-facet-value"
                  data-level={level.label.toLowerCase()}
                  aria-pressed={severity === String(level.minimum)}
                  title={`Show ${level.label} and more severe`}
                  onClick={() => onSeverity(level.minimum)}
                >
                  <span
                    className="log-facet-fill"
                    style={{ width: `${matched ? (count / matched) * 100 : 0}%` }}
                    aria-hidden="true"
                  />
                  <span className="log-facet-label">
                    <i className="log-swatch" aria-hidden="true" />
                    {level.label}
                  </span>
                  <span className="log-facet-count">{count.toLocaleString()}</span>
                </button>
              </li>
            );
          })}
        </ul>
      </section>
      <section>
        <h3>
          service.name
        </h3>
        <FacetValues
          values={summary.services.values.map((item) => ({
            ...facetLabel(item.value),
            value: item.value ?? null,
            count: item.count,
          }))}
          otherCount={summary.services.otherCount}
          complete={summary.services.complete}
          matched={matched}
          selected={service}
          onSelect={onService}
        />
      </section>
      {summary.resourceFacets.map((facet) => {
        const column = resourceColumns.find(
          (value) => value.columnName === facet.columnName,
        );
        return (
          <section key={facet.columnName}>
            <h3 title={`Column ${facet.columnName}`}>
              {column?.attributeKey ?? facet.columnName}
            </h3>
            <FacetValues
              values={facet.facet.values.map((item) => ({
                ...facetLabel(item.value),
                value: item.value ?? null,
                count: item.count,
              }))}
              otherCount={facet.facet.otherCount}
              complete={facet.facet.complete}
              matched={matched}
              selected={
                resourceFilters.find((filter) => filter.columnName === facet.columnName)
                  ?.value
              }
              onSelect={(value) => onResource(facet.columnName, value)}
            />
          </section>
        );
      })}
    </aside>
  );
}
