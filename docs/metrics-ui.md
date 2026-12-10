# Metric exploration and evaluated ranges

Enable metrics on a sink to create its stable customer-owned points Table. The Metric view
control offers **Explorer** (the default), **Raw points** and **Evaluated range**. The Explorer
charts one metric with tag filters, group-by and time/space aggregations, from values ScanDAL
aggregates server-side by series and time bucket; see [time-bucketed metrics](metrics-timeseries.md)
for its semantics and bounds. Only the active mode is
mounted; changing mode retires its reads and clears its form/results. Metrics/chart code remains
behind the existing lazy, metrics-enabled workspace boundary.

Raw points retain their existing exact-name/series-key/time/service search, stored-order snapshot,
raw duplicate observations, int64 strings, IEEE-754 bit patterns and explicit stale markers. Its
scatter plot does not compute rates, accumulate delta points, or estimate percentiles.

## Evaluate one raw metric

1. Select Evaluated range, enter one exact **raw OTLP metric name**, and load its definition.
2. Choose an **official metric alias** returned by the generated definition API. Family, raw
   unit, temporality, monotonicity, definition snapshot, engine and mapping are displayed.
   The UI constructs an exact-name PromQL selector from that alias; it does not implement OTLP
   name translation or invent suffixes. Changing the alias resets the advanced query.
3. Optionally edit PromQL in the advanced field. Every selector must select an official alias
   of that one raw name. The server decides supported expressions and complete source input.
4. Set inclusive start/end **Unix milliseconds** and a positive millisecond step, then run the
   evaluated range explicitly. Defaults cover the preceding hour with a 30-second step.

The UI uses integer arithmetic for nonnegative signed-int64 decimal millisecond fields. It
rejects ranges above seven days or 10,000 inclusive evaluation steps. The backend has a
20-second deadline and additional complete-input/result/source-window budgets. Exceeding a
budget is an error, never truncated successful math. Host evaluator configuration is required;
an unavailable host does not return fabricated empty results.

The current evaluated slice supports gauges, cumulative sums and classic cumulative histograms.
Delta metrics, exponential histograms, summaries, ambiguous definitions and unsupported selectors
remain explicit errors. Raw exploration remains available for their retained records.

## Interpret results

Evaluated output follows **Prometheus binary64 and millisecond semantics**. This can round an
original OTLP int64; use Raw points when exact original values/nanoseconds matter. Tables retain
the returned decimal millisecond strings and unsigned IEEE-754 bits, including NaN, infinities
and negative zero. Labels remain accessible per result series. Open a series to inspect its
samples in 100-row display pages; this paginates the view, not the completed evaluation.

The public `@spiraldb/react/charts` TimeSeriesView/TimeSeriesPlot renders lines over returned
samples. The UI uses relative-second drawing coordinates from an exact millisecond origin,
retaining absolute timestamps in the table. Non-finite values, unsafe offsets and values outside
the conservative chart coordinate range (±9,007,199,254,740,991) become disclosed gaps. Missing
evaluation steps break lines as well. No missing source observations are synthesized. Warnings
and informational messages are displayed with the evaluation's Table version, engine, mapping
and protocol. A successful empty result is distinct from unsupported input, budget failure,
timeout, authorization failure and unavailable evaluation.

Definition loading and range evaluation use only generated `@o11y/api` methods and the current
public SDK delegated user session. There is no producer or installation credential fallback.
Editing the raw name clears aliases/results and cancels old reads; query/time/alias edits clear
and cancel the prior range. Sink, mode and session changes retire the old component/query scope.
Old responses cannot cross into the new selection. Automatic focus, reconnect, mount refetch and
retries are disabled for these explicitly requested operations. Every explicit definition load and range run uses a fresh invocation key, so repeating identical inputs fetches the current source again. Retired explicit-query entries have zero cache retention. There is no recurring evaluation.
Cancellation does not undo server work already admitted under its own bounded lifecycle.

## Validation scope

DOM tests use generated client transports and real published components with explicit test
responses/auth states. They cover alias-based requests and delegated headers, exact integer-ms
bounds, typed 412 unsupported/budget distinction, empty/unavailable states, nonfinite/missing-step
gaps, sample paging, stale definition/range responses, mode/session cancellation, and no automatic
focus/reconnect reruns or retries. Typecheck and production bundling also run.

The public chart surface is canvas-only in package 0.1.3. JSDOM has zero layout, so observer/media
shims allow its actual accessible component to mount without rendering canvas pixels. Browser
and pixel review are unavailable and remain unqualified; no alternate browser CLI or fixture
access was used for this UI change. These UI tests do not qualify live Prometheus execution or a
human OAuth journey; those have their own service/integration evidence.


The **Find metrics** panel discovers native identifying definitions in a bounded time/prefix/
resource-service selection, shows incomplete discovery and source provenance, and prepares both
explorers with that context without executing them. Literal filters retain wildcard characters
and exact whitespace. Evaluation passes native service selection separately from PromQL labels.
Raw point searches now follow the same explicit invocation/retirement policy as evaluation;
edits clear old results, and focus/reconnect cannot refetch the previous selection. See
[native discovery semantics](metrics-discovery.md).
