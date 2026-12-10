import { Skeleton, VisuallyHidden } from "@spiraldb/react/controls";
import "./metrics-skeleton.css";

/**
 * Placeholders shaped like the metrics explorer's chart, so the arriving chart replaces them in
 * place. `withQuery` adds the query row, for the page before its code has loaded.
 */
export function MetricChartSkeleton({ label, withQuery = false }: { label: string; withQuery?: boolean }) {
  return (
    <div className="mx-skeleton" role="status">
      <VisuallyHidden>{label}</VisuallyHidden>
      {withQuery ? (
        <div className="mx-skeleton-row mx-skeleton-query" aria-hidden="true">
          <Skeleton width="14rem" />
          <Skeleton width="6rem" />
          <Skeleton width="6rem" />
        </div>
      ) : null}
      <div className="mx-skeleton-row" aria-hidden="true">
        <Skeleton width="13rem" />
        <Skeleton width="5rem" />
      </div>
      <div className="mx-skeleton-chart" aria-hidden="true">
        <div className="mx-skeleton-axis">
          {AXIS_TICKS.map((tick) => (
            <Skeleton key={tick} width="2.5rem" />
          ))}
        </div>
        <Skeleton className="mx-skeleton-plot" />
      </div>
      <div className="mx-skeleton-row" aria-hidden="true">
        {LEGEND_WIDTHS.map((width) => (
          <Skeleton key={width} width={width} />
        ))}
      </div>
    </div>
  );
}

/** Placeholder options while the metric names load, shaped like the picker's rows. */
export function MetricNamesSkeleton() {
  return (
    <div className="mx-skeleton-options" role="status">
      <VisuallyHidden>Loading metric names…</VisuallyHidden>
      {OPTION_WIDTHS.map((width) => (
        <Skeleton key={width} width={width} aria-hidden="true" />
      ))}
    </div>
  );
}

const AXIS_TICKS = [0, 1, 2, 3, 4];
const LEGEND_WIDTHS = ["9rem", "7rem", "11rem"];
const OPTION_WIDTHS = ["72%", "54%", "81%", "63%", "47%"];
