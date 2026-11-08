"""Evaluate a LogQL log query on flattened rows, and cap the rate of matches."""

import random
import time
from collections.abc import Callable

import pyarrow as pa
from spiral import literal

from o11y_logs.logql import LogQuery
from o11y_logs.query.conditions import expression_client, query_pipeline
from o11y_logs.query.execute import LogEntry, log_entry
from o11y_logs.query.rows import arrow_rows
from o11y_logs.query.translate import log_projection, stream_projection


class TailFilter:
    """The rows of a batch that ``query`` selects, as log entries in time order."""

    def __init__(self, query: LogQuery, schema: pa.Schema) -> None:
        pipeline = query_pipeline(query, schema)
        self._projection = log_projection(query, schema, pipeline)
        self._streams = tuple(stream_projection(query, schema, pipeline))
        self._keep = "__o11y_keep"
        while self._keep in self._projection:
            self._keep += "_"
        self._projection[self._keep] = (
            pipeline.filter if pipeline.filter is not None else literal(True)
        )
        self._evaluation = expression_client().prepare_evaluation(self._projection, schema)

    def select(self, batch: pa.RecordBatch | pa.Table) -> list[LogEntry]:
        evaluated = self._evaluation.evaluate(batch).read_all()
        rows = arrow_rows(evaluated.filter(evaluated[self._keep]))
        entries = [log_entry(row, self._streams) for row in rows]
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
