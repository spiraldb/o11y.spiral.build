"""Day-table naming and routing: one table per (signal, UTC day) at the project root."""

import re
from datetime import UTC, date, datetime, timedelta

import pyarrow as pa
import pyarrow.compute as pc

_PREFIX = "o11y"
_NAME = re.compile(rf"^{_PREFIX}-([a-z]+)-(\d{{4}}-\d{{2}}-\d{{2}})$")
_NS_PER_DAY = 86_400 * 1_000_000_000


def day_table_name(signal: str, day: date) -> str:
    """Name of the day table for ``signal`` on ``day``, e.g. ``o11y-logs-2026-11-05``."""
    return f"{_PREFIX}-{signal}-{day.isoformat()}"


def parse_day_table_name(name: str) -> tuple[str, date] | None:
    """Inverse of :func:`day_table_name`; ``None`` when ``name`` is not a day table."""
    match = _NAME.match(name)
    if match is None:
        return None
    try:
        return match.group(1), date.fromisoformat(match.group(2))
    except ValueError:
        return None


def utc_day(ts_ns: int) -> date:
    """UTC calendar day containing the nanosecond Unix timestamp ``ts_ns``."""
    return datetime.fromtimestamp(ts_ns // 1_000_000_000, tz=UTC).date()


def day_tables_in_range(signal: str, start_ns: int, end_ns: int) -> list[str]:
    """Day tables covering ``[start_ns, end_ns]`` by UTC day, inclusive, oldest first."""
    if end_ns < start_ns:
        return []
    first, last = utc_day(start_ns), utc_day(end_ns)
    return [
        day_table_name(signal, first + timedelta(days=i)) for i in range((last - first).days + 1)
    ]


def split_by_day(batch: pa.RecordBatch, column: str = "ts") -> dict[date, pa.RecordBatch]:
    """Split ``batch`` into one batch per UTC day of its timestamp ``column``."""
    days = pc.divide(batch.column(column).cast(pa.int64()), _NS_PER_DAY)
    result: dict[date, pa.RecordBatch] = {}
    for day_number in pc.unique(days).to_pylist():
        mask = pc.equal(days, day_number)
        result[date(1970, 1, 1) + timedelta(days=day_number)] = batch.filter(mask)
    return result
