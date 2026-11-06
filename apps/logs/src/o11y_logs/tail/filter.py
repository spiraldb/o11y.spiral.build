"""Evaluate a LogQL log query on flattened rows, and cap the rate of matches."""

import random
import time
from collections.abc import Callable

import pyarrow as pa

from o11y_logs.logql import LogQuery
from o11y_logs.query.conditions import query_conditions
from o11y_logs.query.execute import LogEntry, log_entry
from o11y_logs.query.rows import arrow_rows
from o11y_logs.query.translate import stream_columns


class TailFilter:
    """The rows of a batch that ``query`` selects, as log entries in time order."""

    def __init__(self, query: LogQuery, schema: pa.Schema) -> None:
        self._conditions = query_conditions(query, schema)
        self._streams = stream_columns(query, schema)

    def select(self, batch: pa.RecordBatch | pa.Table) -> list[LogEntry]:
        rows = [r for r in arrow_rows(batch) if all(c.matches(r) for c in self._conditions)]
        entries = [log_entry(r, self._streams) for r in rows]
        return sorted(entries, key=lambda e: e.ts_ns)


class RateLimiter:
    """Admit at most ``max_per_second`` entries per wall-clock second, sampling uniformly."""

    def __init__(
        self,
        max_per_second: int,
        *,
        clock: Callable[[], float] = time.monotonic,
        rng: random.Random | None = None,
    ) -> None:
        self._max = max_per_second
        self._clock = clock
        self._rng = rng or random.Random()
        self._second = -1
        self._sent = 0

    def admit(self, entries: list[LogEntry]) -> tuple[list[LogEntry], list[LogEntry]]:
        """``(kept, dropped)``; kept entries stay in time order."""
        second = int(self._clock())
        if second != self._second:
            self._second, self._sent = second, 0
        budget = max(self._max - self._sent, 0)
        if len(entries) <= budget:
            self._sent += len(entries)
            return entries, []
        chosen = set(self._rng.sample(range(len(entries)), budget))
        kept = [e for i, e in enumerate(entries) if i in chosen]
        dropped = [e for i, e in enumerate(entries) if i not in chosen]
        self._sent += len(kept)
        return kept, dropped
