"""Accumulate flattened batches with their Pub/Sub ack handles until a flush is due."""

import threading
import time
from collections.abc import Callable
from dataclasses import dataclass, field
from datetime import date

import pyarrow as pa

from otel_schema import day_table_name, sort_batch, split_by_day


@dataclass(frozen=True)
class DayBatch:
    """The sorted rows of one flush that belong to one UTC day table."""

    day: date
    table_name: str
    batch: pa.RecordBatch


@dataclass(frozen=True)
class Flush[H]:
    """One flush: per-day batches oldest first, and every handle to settle once they publish."""

    days: list[DayBatch]
    handles: list[H]
    rows: int
    bytes: int


@dataclass
class _Pending[H]:
    batches: list[pa.RecordBatch] = field(default_factory=list)
    handles: list[H] = field(default_factory=list)
    rows: int = 0
    bytes: int = 0
    started_at: float | None = None


class Batcher[H]:
    """Thread-safe accumulator; Pub/Sub callbacks ``add`` and the flush loop ``drain``.

    A flush is due once anything is pending and the oldest addition is ``flush_seconds`` old, or
    the pending rows or Arrow bytes reach their limits. After ``close``, ``add`` refuses input so
    the caller can nack it while the stream is still open.
    """

    def __init__(
        self,
        *,
        flush_seconds: float,
        flush_rows: int,
        flush_bytes: int,
        signal: str = "logs",
        clock: Callable[[], float] = time.monotonic,
    ) -> None:
        self._flush_seconds = flush_seconds
        self._flush_rows = flush_rows
        self._flush_bytes = flush_bytes
        self._signal = signal
        self._clock = clock
        self._lock = threading.Lock()
        self._pending: _Pending[H] = _Pending()
        self._is_closed = False

    def add(self, batch: pa.RecordBatch, handle: H) -> bool:
        """Hold ``batch`` until the next flush; ``False`` when the batcher is closed."""
        with self._lock:
            if self._is_closed:
                return False
            pending = self._pending
            if pending.started_at is None:
                pending.started_at = self._clock()
            if batch.num_rows:
                pending.batches.append(batch)
            pending.handles.append(handle)
            pending.rows += batch.num_rows
            pending.bytes += batch.nbytes
            return True

    def close(self) -> None:
        """Refuse further additions; pending input stays drainable."""
        with self._lock:
            self._is_closed = True

    def is_due(self) -> bool:
        with self._lock:
            pending = self._pending
            if pending.started_at is None:
                return False
            return (
                self._clock() - pending.started_at >= self._flush_seconds
                or pending.rows >= self._flush_rows
                or pending.bytes >= self._flush_bytes
            )

    def drain(self) -> Flush[H] | None:
        """Take everything pending, grouped by day table and sorted; ``None`` when empty."""
        with self._lock:
            pending, self._pending = self._pending, _Pending()
        if not pending.handles:
            return None
        return Flush(
            days=self._group_by_day(pending.batches),
            handles=pending.handles,
            rows=pending.rows,
            bytes=pending.bytes,
        )

    def _group_by_day(self, batches: list[pa.RecordBatch]) -> list[DayBatch]:
        if not batches:
            return []
        combined = pa.concat_batches(batches)
        return [
            DayBatch(day, day_table_name(self._signal, day), sort_batch(rows))
            for day, rows in sorted(split_by_day(combined).items())
        ]
