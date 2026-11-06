"""Fan a query out over the day tables in range, cache per-table results, and merge them."""

import heapq
from collections import Counter, defaultdict
from collections.abc import Callable, Sequence
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from typing import Literal, Protocol

import pyarrow as pa

from o11y_logs.logql import LogQuery, MetricQuery
from o11y_logs.query.cache import ResultCache
from o11y_logs.query.execute import (
    CountKey,
    LogEntry,
    execute_count_plan,
    execute_log_plan,
)
from o11y_logs.query.labels import DETECTED_LEVEL, UnknownLabel, label_names
from o11y_logs.query.series import RangeSteps, Series, instant_samples, range_series
from o11y_logs.query.source import DayTable, TableSource
from o11y_logs.query.translate import (
    CountPlan,
    plan_label_values,
    plan_log_query,
    plan_metric_query,
    plan_series,
)
from otel_schema import day_tables_in_range

type Direction = Literal["backward", "forward"]


class _Plan(Protocol):
    def cache_key(self) -> str: ...


@dataclass(frozen=True)
class Stream:
    """Log lines sharing one label set, in query direction order."""

    labels: dict[str, str]
    values: list[tuple[int, str]]


class QueryEngine:
    """Runs LogQL against the day tables a ``TableSource`` opens."""

    def __init__(
        self,
        source: TableSource,
        *,
        default_schema: pa.Schema,
        threads: int = 8,
        cache_entries: int = 1024,
        signal: str = "logs",
    ) -> None:
        self._source = source
        self._default_schema = default_schema
        self._pool = ThreadPoolExecutor(max_workers=threads, thread_name_prefix="scan")
        self.cache: ResultCache[object] = ResultCache(cache_entries)
        self._schemas: ResultCache[pa.Schema] = ResultCache(cache_entries)
        self._signal = signal

    def close(self) -> None:
        self._pool.shutdown(wait=False, cancel_futures=True)

    def logs(
        self, query: LogQuery, start_ns: int, end_ns: int, limit: int, direction: Direction
    ) -> list[Stream]:
        """The newest (backward) or oldest (forward) ``limit`` lines in ``[start, end)``."""
        descending = direction == "backward"
        per_table = self._run(
            start_ns,
            end_ns,
            lambda schema: plan_log_query(query, schema, start_ns, end_ns, limit, descending),
            execute_log_plan,
        )
        merged = heapq.merge(*per_table, key=lambda e: e.ts_ns, reverse=descending)
        return group_streams(list(merged)[:limit])

    def metric_range(
        self, query: MetricQuery, start_ns: int, end_ns: int, step_ns: int
    ) -> list[Series]:
        steps = RangeSteps.plan(start_ns, end_ns, step_ns, query.range_ns)
        labels, counts = self._counts(
            steps.scan_start_ns,
            steps.scan_end_ns,
            lambda schema: plan_metric_query(
                query, schema, steps.scan_start_ns, steps.scan_end_ns, steps.bucket_ns
            ),
        )
        return range_series(query, labels, counts, steps)

    def metric_instant(self, query: MetricQuery, time_ns: int) -> list[Series]:
        start_ns = time_ns - query.range_ns
        labels, counts = self._counts(
            start_ns,
            time_ns,
            lambda schema: plan_metric_query(query, schema, start_ns, time_ns, None),
        )
        return instant_samples(query, labels, counts, time_ns)

    def label_names(self, start_ns: int, end_ns: int) -> list[str]:
        tables = self._tables(start_ns, end_ns)
        schemas = [self._schema(t) for t in tables] or [self._default_schema]
        names = dict.fromkeys(name for schema in schemas for name in label_names(schema))
        return sorted(names)

    def label_values(
        self, label: str, start_ns: int, end_ns: int, query: LogQuery | None = None
    ) -> list[str]:
        """Values of ``label`` in range, most frequent first, then by name."""
        _, counts = self._counts(
            start_ns,
            end_ns,
            lambda schema: plan_label_values(label, schema, start_ns, end_ns, query),
        )
        totals: Counter[str] = Counter()
        for (_, (value,)), count in counts.items():
            if value not in (None, ""):
                totals[str(value).lower() if label == DETECTED_LEVEL else str(value)] += count
        return [value for value, _ in sorted(totals.items(), key=lambda kv: (-kv[1], kv[0]))]

    def series(self, queries: Sequence[LogQuery], start_ns: int, end_ns: int) -> list[dict]:
        found: dict[tuple, dict[str, str]] = {}
        for query in queries or [LogQuery(())]:
            labels, counts = self._counts(
                start_ns, end_ns, lambda schema, q=query: plan_series(q, schema, start_ns, end_ns)
            )
            for _, group in counts:
                values = {
                    k: str(v) for k, v in zip(labels, group, strict=True) if v not in (None, "")
                }
                found.setdefault(tuple(sorted(values.items())), values)
        return list(found.values())

    def _counts(
        self, start_ns: int, end_ns: int, plan_for: Callable[[pa.Schema], CountPlan]
    ) -> tuple[tuple[str, ...], dict[CountKey, int]]:
        labels: tuple[str, ...] = ()

        def plan_and_remember(schema: pa.Schema) -> CountPlan:
            nonlocal labels
            plan = plan_for(schema)
            labels = plan.labels
            return plan

        per_table = self._run(start_ns, end_ns, plan_and_remember, execute_count_plan)
        merged: dict[CountKey, int] = defaultdict(int)
        for counts in per_table:
            for key, count in counts.items():
                merged[key] += count
        return labels, merged

    def _tables(self, start_ns: int, end_ns: int) -> list[DayTable]:
        if end_ns <= start_ns:
            return []
        names = day_tables_in_range(self._signal, start_ns, end_ns - 1)
        opened = self._source.open_tables(names)
        return [opened[name] for name in names if name in opened]

    def _schema(self, table: DayTable) -> pa.Schema:
        return self._schemas.get_or_compute(table.version_id, table.schema)

    def _run[P: _Plan, R](
        self,
        start_ns: int,
        end_ns: int,
        plan_for: Callable[[pa.Schema], P],
        execute: Callable[[DayTable, P], R],
    ) -> list[R]:
        """Plan per table (schemas differ by day), then scan the tables concurrently.

        A label missing from some day's schema skips that day; missing from every day it is
        an error.
        """
        tables = self._tables(start_ns, end_ns)
        planned: list[tuple[DayTable, P]] = []
        unknown: list[UnknownLabel] = []
        for table in tables:
            try:
                planned.append((table, plan_for(self._schema(table))))
            except UnknownLabel as error:
                unknown.append(error)
        if not planned:
            if unknown:
                raise unknown[0]
            plan_for(self._default_schema)
            return []
        futures = [self._pool.submit(self._cached, table, plan, execute) for table, plan in planned]
        return [future.result() for future in futures]

    def _cached[P: _Plan, R](
        self, table: DayTable, plan: P, execute: Callable[[DayTable, P], R]
    ) -> R:
        key = (table.version_id, plan.cache_key())
        return self.cache.get_or_compute(key, lambda: execute(table, plan))  # type: ignore[return-value]


def group_streams(entries: list[LogEntry]) -> list[Stream]:
    """Group entries by label set, keeping their order within each stream."""
    streams: dict[tuple[tuple[str, str], ...], list[tuple[int, str]]] = {}
    for entry in entries:
        streams.setdefault(entry.labels, []).append((entry.ts_ns, entry.line))
    return [Stream(dict(labels), values) for labels, values in streams.items()]
