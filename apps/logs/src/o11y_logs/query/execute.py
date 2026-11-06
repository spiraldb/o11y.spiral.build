"""Run one scan plan against one day table."""

import logging
from collections import Counter
from dataclasses import dataclass

from o11y_logs.query.labels import DETECTED_LEVEL
from o11y_logs.query.rows import arrow_rows
from o11y_logs.query.source import DayTable
from o11y_logs.query.translate import BUCKET, ROW_SCAN_LIMIT, CountPlan, LogScanPlan

log = logging.getLogger(__name__)

type CountKey = tuple[int | None, tuple[object, ...]]


@dataclass(frozen=True)
class LogEntry:
    """A log line and the labels of its stream."""

    ts_ns: int
    line: str
    labels: tuple[tuple[str, str], ...]


def execute_log_plan(table: DayTable, plan: LogScanPlan) -> list[LogEntry]:
    result = table.scan(list(plan.columns), filter=plan.filter, top_k=plan.top_k).to_table()
    rows = [row for row in arrow_rows(result) if all(c.matches(row) for c in plan.residual)]
    rows.sort(key=_ts, reverse=plan.descending)
    return [log_entry(row, plan.stream_columns) for row in rows[: plan.limit]]


def log_entry(row: dict[str, object], columns: tuple[str, ...]) -> LogEntry:
    return LogEntry(_ts(row), str(row.get("body") or ""), stream_labels(row, columns))


def _ts(row: dict[str, object]) -> int:
    return int(row["ts"])  # type: ignore[call-overload]


def stream_labels(row: dict[str, object], columns: tuple[str, ...]) -> tuple[tuple[str, str], ...]:
    """A row's stream labels, plus ``detected_level`` from its severity text."""
    labels = {name: str(row[name]) for name in columns if row.get(name) not in (None, "")}
    severity = row.get("severity_text")
    if isinstance(severity, str) and severity:
        labels[DETECTED_LEVEL] = severity.lower()
    return tuple(sorted(labels.items()))


def execute_count_plan(table: DayTable, plan: CountPlan) -> dict[CountKey, int]:
    aggregate = plan.aggregate
    projection = dict(plan.projection)
    if aggregate is None:
        return _count_rows(table, plan, projection)
    result = table.scan(projection=projection, filter=plan.filter, aggregate=aggregate).to_table()
    counts: dict[CountKey, int] = {}
    for row in arrow_rows(result):
        if row.get("scandal.other"):
            log.warning("group cap %d reached; folded groups are dropped", plan.max_groups)
            continue
        counts[_count_key(row, plan)] = int(row["count"])  # type: ignore[arg-type]
    return counts


def _count_rows(table: DayTable, plan: CountPlan, projection: dict) -> dict[CountKey, int]:
    result = table.scan(projection=projection, filter=plan.filter, limit=ROW_SCAN_LIMIT).to_table()
    if result.num_rows >= ROW_SCAN_LIMIT:
        log.warning("regex metric scan reached %d rows; counts are partial", ROW_SCAN_LIMIT)
    counts: Counter[CountKey] = Counter()
    for row in arrow_rows(result):
        if all(c.matches(row) for c in plan.residual):
            counts[_count_key(row, plan)] += 1
    return dict(counts)


def _count_key(row: dict[str, object], plan: CountPlan) -> CountKey:
    bucket = row.get(BUCKET) if plan.bucket_ns else None
    group = tuple(row.get(name) for _, name in plan.groups)
    return (None if bucket is None else int(bucket), group)  # type: ignore[call-overload]
