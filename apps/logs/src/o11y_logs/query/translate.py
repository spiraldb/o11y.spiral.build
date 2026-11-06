"""LogQL to Spiral scan parameters for one day table."""

import json
from dataclasses import dataclass

import pyarrow as pa
from spiral import (
    Aggregate,
    Expression,
    SortKey,
    TopK,
    agg,
    and_,
    call,
    column,
    encode_expression,
    gte,
    literal,
    lt,
)

from o11y_logs.logql import LogQuery, MetricQuery
from o11y_logs.query.conditions import Condition, combined_filter, query_conditions, residual
from o11y_logs.query.labels import STREAM_COLUMNS, resolve_label

MAX_GROUPS = 100_000
LABEL_VALUES_MAX_GROUPS = 1_000
ROW_SCAN_LIMIT = 1_000_000
OVERFETCH = 4
BUCKET = "__bucket"


def timestamp_literal(ts_ns: int) -> Expression:
    """A ``timestamp[ns, UTC]`` constant; SPQL literals have no timestamp type."""
    epoch = call("spql.dt.from_epoch", literal(ts_ns), literal("ns"))
    return call("spql.dt.tz_localize", epoch, literal("UTC"))


def time_filter(start_ns: int, end_ns: int) -> Expression:
    """``start_ns <= ts < end_ns``."""
    ts = column("ts")
    return and_(gte(ts, timestamp_literal(start_ns)), lt(ts, timestamp_literal(end_ns)))


def _with_time(conditions: list[Condition], start_ns: int, end_ns: int) -> Expression:
    condition_filter = combined_filter(conditions)
    window = time_filter(start_ns, end_ns)
    return window if condition_filter is None else and_(window, condition_filter)


def _encoded(expression: Expression | None) -> str | None:
    return None if expression is None else encode_expression(expression)


@dataclass(frozen=True)
class LogScanPlan:
    """A top-k scan of log lines, then a Python check of the residual conditions."""

    columns: tuple[str, ...]
    filter: Expression
    top_k: TopK
    residual: tuple[Condition, ...]
    limit: int
    stream_columns: tuple[str, ...]

    @property
    def descending(self) -> bool:
        return self.top_k.keys[0].descending

    def cache_key(self) -> str:
        return json.dumps(
            {
                "kind": "log",
                "columns": self.columns,
                "filter": _encoded(self.filter),
                "top_k": self.top_k._wire(),
                "residual": [c.key for c in self.residual],
                "limit": self.limit,
                "stream": self.stream_columns,
            },
            sort_keys=True,
        )


@dataclass(frozen=True)
class CountPlan:
    """Counts per (time bucket, group values).

    Without residual conditions the scan aggregates; otherwise it reads up to
    ``ROW_SCAN_LIMIT`` rows and counts the ones the residual conditions keep.
    """

    projection: tuple[tuple[str, Expression], ...]
    filter: Expression | None
    groups: tuple[tuple[str, str], ...]
    bucket_ns: int | None
    residual: tuple[Condition, ...]
    max_groups: int

    @property
    def aggregate(self) -> Aggregate | None:
        if self.residual:
            return None
        names = ((BUCKET,) if self.bucket_ns else ()) + tuple(name for _, name in self.groups)
        return Aggregate(names, {"count": agg.count()}, max_groups=self.max_groups)

    @property
    def labels(self) -> tuple[str, ...]:
        return tuple(label for label, _ in self.groups)

    def cache_key(self) -> str:
        aggregate = self.aggregate
        return json.dumps(
            {
                "kind": "count",
                "projection": [[name, _encoded(e)] for name, e in self.projection],
                "filter": _encoded(self.filter),
                "aggregate": None if aggregate is None else aggregate._wire(),
                "residual": [c.key for c in self.residual],
                "bucket_ns": self.bucket_ns,
            },
            sort_keys=True,
        )


def stream_columns(query: LogQuery, schema: pa.Schema) -> tuple[str, ...]:
    """Columns whose values label a stream: the selector's labels, service and severity."""
    names = [resolve_label(m.label, schema).column for m in query.matchers]
    names += [name for name in STREAM_COLUMNS if name in schema.names]
    return tuple(dict.fromkeys(names))


def plan_log_query(
    query: LogQuery, schema: pa.Schema, start_ns: int, end_ns: int, limit: int, descending: bool
) -> LogScanPlan:
    conditions = query_conditions(query, schema)
    leftover = residual(conditions)
    streams = stream_columns(query, schema)
    needed = ["ts", "body", *streams, *(name for c in leftover for name in c.columns)]
    fetch = limit * OVERFETCH if leftover else limit
    return LogScanPlan(
        columns=tuple(dict.fromkeys(needed)),
        filter=_with_time(conditions, start_ns, end_ns),
        top_k=TopK(fetch, [SortKey("ts", descending)]),
        residual=tuple(leftover),
        limit=limit,
        stream_columns=streams,
    )


def plan_metric_query(
    query: MetricQuery, schema: pa.Schema, start_ns: int, end_ns: int, bucket_ns: int | None
) -> CountPlan:
    if query.grouping is None:
        groups = [(name, column(name)) for name in stream_columns(query.query, schema)]
    else:
        groups = [(label, resolve_label(label, schema).expression()) for label in query.grouping]
    return _count_plan(query.query, schema, start_ns, end_ns, groups, bucket_ns, MAX_GROUPS)


def plan_label_values(
    label: str, schema: pa.Schema, start_ns: int, end_ns: int, query: LogQuery | None
) -> CountPlan:
    groups = [(label, resolve_label(label, schema).expression())]
    return _count_plan(
        query or LogQuery(()), schema, start_ns, end_ns, groups, None, LABEL_VALUES_MAX_GROUPS
    )


def plan_series(query: LogQuery, schema: pa.Schema, start_ns: int, end_ns: int) -> CountPlan:
    groups = [(name, column(name)) for name in STREAM_COLUMNS if name in schema.names]
    return _count_plan(query, schema, start_ns, end_ns, groups, None, LABEL_VALUES_MAX_GROUPS)


def _count_plan(
    query: LogQuery,
    schema: pa.Schema,
    start_ns: int,
    end_ns: int,
    groups: list[tuple[str, Expression]],
    bucket_ns: int | None,
    max_groups: int,
) -> CountPlan:
    conditions = query_conditions(query, schema)
    leftover = residual(conditions)
    projection: dict[str, Expression] = {}
    if bucket_ns:
        projection[BUCKET] = call("spql.dt.floor", column("ts"), literal(f"{bucket_ns}ns"))
    named_groups = []
    for index, (label, expression) in enumerate(groups):
        name = f"__group{index}"
        projection[name] = expression
        named_groups.append((label, name))
    for condition in leftover:
        for name in condition.columns:
            projection.setdefault(name, column(name))
    return CountPlan(
        projection=tuple(projection.items()),
        filter=_with_time(conditions, start_ns, end_ns),
        groups=tuple(named_groups),
        bucket_ns=bucket_ns,
        residual=tuple(leftover),
        max_groups=max_groups,
    )
