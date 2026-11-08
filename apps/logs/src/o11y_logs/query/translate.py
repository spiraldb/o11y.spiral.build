"""LogQL to exact Spiral scan filters, projections and aggregations."""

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
from o11y_logs.query.conditions import QueryPipeline, query_pipeline
from o11y_logs.query.labels import STREAM_COLUMNS, resolve_label

MAX_GROUPS = 100_000
LABEL_VALUES_MAX_GROUPS = 1_000
BUCKET = "__bucket"


def timestamp_literal(ts_ns: int) -> Expression:
    """A ``timestamp[ns, UTC]`` constant; SPQL literals have no timestamp type."""
    epoch = call("spql.dt.from_epoch", literal(ts_ns), literal("ns"))
    return call("spql.dt.tz_localize", epoch, literal("UTC"))


def time_filter(start_ns: int, end_ns: int) -> Expression:
    """``start_ns <= ts < end_ns``."""
    ts = column("ts")
    return and_(gte(ts, timestamp_literal(start_ns)), lt(ts, timestamp_literal(end_ns)))


def _with_time(pipeline: QueryPipeline, start_ns: int, end_ns: int) -> Expression:
    window = time_filter(start_ns, end_ns)
    return window if pipeline.filter is None else and_(window, pipeline.filter)


@dataclass(frozen=True)
class LogScanPlan:
    """A scan whose complete filter runs before top-k."""

    projection: tuple[tuple[str, Expression], ...]
    filter: Expression
    top_k: TopK
    stream_columns: tuple[str, ...]

    @property
    def descending(self) -> bool:
        return self.top_k.keys[0].descending

    @property
    def columns(self) -> tuple[str, ...]:
        return tuple(name for name, _ in self.projection)

    def cache_key(self) -> str:
        return json.dumps(
            {
                "kind": "log",
                "projection": [[name, encode_expression(e)] for name, e in self.projection],
                "filter": encode_expression(self.filter),
                "top_k": self.top_k._wire(),
                "stream": self.stream_columns,
            },
            sort_keys=True,
        )


@dataclass(frozen=True)
class CountPlan:
    """Exact counts per (time bucket, group values), computed inside the scan."""

    projection: tuple[tuple[str, Expression], ...]
    filter: Expression
    groups: tuple[tuple[str, str], ...]
    bucket_ns: int | None
    max_groups: int

    @property
    def aggregate(self) -> Aggregate:
        names = ((BUCKET,) if self.bucket_ns else ()) + tuple(name for _, name in self.groups)
        return Aggregate(names, {"count": agg.count()}, max_groups=self.max_groups)

    @property
    def labels(self) -> tuple[str, ...]:
        return tuple(label for label, _ in self.groups)

    def cache_key(self) -> str:
        return json.dumps(
            {
                "kind": "count",
                "projection": [[name, encode_expression(e)] for name, e in self.projection],
                "filter": encode_expression(self.filter),
                "aggregate": self.aggregate._wire(),
                "bucket_ns": self.bucket_ns,
            },
            sort_keys=True,
        )


def stream_projection(
    query: LogQuery, schema: pa.Schema, pipeline: QueryPipeline
) -> dict[str, Expression]:
    """Stream columns and the named JSON fields that the pipeline introduces."""
    names = [resolve_label(m.label, schema).column for m in query.matchers]
    names += [name for name in STREAM_COLUMNS if name in schema.names]
    fields = {name: column(name) for name in names}
    fields.update((ref.label, ref.expression()) for ref in pipeline.extracted)
    return fields


def log_projection(
    query: LogQuery, schema: pa.Schema, pipeline: QueryPipeline
) -> dict[str, Expression]:
    return {
        "ts": column("ts"),
        "body": column("body"),
        **stream_projection(query, schema, pipeline),
    }


def plan_log_query(
    query: LogQuery, schema: pa.Schema, start_ns: int, end_ns: int, limit: int, descending: bool
) -> LogScanPlan:
    pipeline = query_pipeline(query, schema)
    return LogScanPlan(
        projection=tuple(log_projection(query, schema, pipeline).items()),
        filter=_with_time(pipeline, start_ns, end_ns),
        top_k=TopK(limit, [SortKey("ts", descending)]),
        stream_columns=tuple(stream_projection(query, schema, pipeline)),
    )


def plan_metric_query(
    query: MetricQuery, schema: pa.Schema, start_ns: int, end_ns: int, bucket_ns: int | None
) -> CountPlan:
    pipeline = query_pipeline(query.query, schema)
    if query.grouping is None:
        groups = list(stream_projection(query.query, schema, pipeline).items())
    else:
        groups = [(label, pipeline.resolve(label, schema).expression()) for label in query.grouping]
    return _count_plan(pipeline, start_ns, end_ns, groups, bucket_ns, MAX_GROUPS)


def plan_label_values(
    label: str, schema: pa.Schema, start_ns: int, end_ns: int, query: LogQuery | None
) -> CountPlan:
    pipeline = query_pipeline(query or LogQuery(()), schema)
    groups = [(label, pipeline.resolve(label, schema).expression())]
    return _count_plan(pipeline, start_ns, end_ns, groups, None, LABEL_VALUES_MAX_GROUPS)


def plan_series(query: LogQuery, schema: pa.Schema, start_ns: int, end_ns: int) -> CountPlan:
    pipeline = query_pipeline(query, schema)
    groups = list(stream_projection(query, schema, pipeline).items())
    return _count_plan(pipeline, start_ns, end_ns, groups, None, LABEL_VALUES_MAX_GROUPS)


def _count_plan(
    pipeline: QueryPipeline,
    start_ns: int,
    end_ns: int,
    groups: list[tuple[str, Expression]],
    bucket_ns: int | None,
    max_groups: int,
) -> CountPlan:
    projection: dict[str, Expression] = {}
    if bucket_ns:
        projection[BUCKET] = call("spql.dt.floor", column("ts"), literal(f"{bucket_ns}ns"))
    named_groups = []
    for index, (label, expression) in enumerate(groups):
        name = f"__group{index}"
        projection[name] = expression
        named_groups.append((label, name))
    return CountPlan(
        projection=tuple(projection.items()),
        filter=_with_time(pipeline, start_ns, end_ns),
        groups=tuple(named_groups),
        bucket_ns=bucket_ns,
        max_groups=max_groups,
    )
