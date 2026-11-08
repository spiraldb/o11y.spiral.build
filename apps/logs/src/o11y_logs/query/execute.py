"""Run one scan plan against one day table."""

from dataclasses import dataclass

from o11y_logs.logql import LogQLError
from o11y_logs.query.labels import DETECTED_LEVEL
from o11y_logs.query.rows import arrow_rows
from o11y_logs.query.source import DayTable
from o11y_logs.query.translate import BUCKET, CountPlan, LogScanPlan

type CountKey = tuple[int | None, tuple[object, ...]]


@dataclass(frozen=True)
class LogEntry:
    """A log line and the labels of its stream."""

    ts_ns: int
    line: str
    labels: tuple[tuple[str, str], ...]


def execute_log_plan(table: DayTable, plan: LogScanPlan) -> list[LogEntry]:
    result = table.scan(
        projection=dict(plan.projection), filter=plan.filter, top_k=plan.top_k
    ).to_table()
    rows = sorted(arrow_rows(result), key=_ts, reverse=plan.descending)
    return [log_entry(row, plan.stream_columns) for row in rows]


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
    result = table.scan(
        projection=dict(plan.projection), filter=plan.filter, aggregate=plan.aggregate
    ).to_table()
    counts: dict[CountKey, int] = {}
    for row in arrow_rows(result):
        if row.get("scandal.other"):
            raise LogQLError(
                f"query exceeds the {plan.max_groups} group limit; "
                "narrow the time range or grouping"
            )
        counts[_count_key(row, plan)] = int(row["count"])  # type: ignore[arg-type]
    return counts


def _count_key(row: dict[str, object], plan: CountPlan) -> CountKey:
    bucket = row.get(BUCKET) if plan.bucket_ns else None
    group = tuple(row.get(name) for _, name in plan.groups)
    return (None if bucket is None else int(bucket), group)  # type: ignore[call-overload]
