"""Day tables: what the engine scans, and how it opens them on a branch."""

import threading
import time
from collections.abc import Callable, Mapping, Sequence
from typing import Any, Protocol

import pyarrow as pa
from spiral import Project, SpiralError

from o11y_logs.spiral_errors import is_missing_resource


class ScanResult(Protocol):
    def to_table(self) -> pa.Table: ...


class DayTable(Protocol):
    """The part of ``spiral.Table`` the engine uses."""

    @property
    def version_id(self) -> str: ...

    def schema(self) -> pa.Schema: ...

    def scan(self, columns: Sequence[str] | None = None, **options: Any) -> ScanResult: ...


class TableSource(Protocol):
    def open_tables(self, names: Sequence[str]) -> Mapping[str, DayTable]:
        """The tables among ``names`` that exist; missing names are left out."""
        ...


class SpiralTableSource:
    """Opens day tables on a project branch, remembering each name's version for ``ttl_s``.

    ``project`` is called whenever tables are opened, so each opening uses the current
    credentials; a remembered table keeps its client for at most ``ttl_s``.
    """

    def __init__(
        self,
        project: Callable[[], Project],
        branch: str = "main",
        *,
        ttl_s: float = 10.0,
        clock: Callable[[], float] = time.monotonic,
    ) -> None:
        self._project = project
        self._branch = branch
        self._ttl_s = ttl_s
        self._clock = clock
        self._opened: dict[str, tuple[float, DayTable | None]] = {}
        self._lock = threading.Lock()

    def open_tables(self, names: Sequence[str]) -> dict[str, DayTable]:
        now = self._clock()
        found: dict[str, DayTable] = {}
        stale: list[str] = []
        with self._lock:
            for name in names:
                entry = self._opened.get(name)
                if entry is None or entry[0] <= now:
                    stale.append(name)
                elif entry[1] is not None:
                    found[name] = entry[1]
        if stale:
            head = self._project().branch(self._branch)
            for name in stale:
                table = _open_or_none(lambda name=name: head.table(name))
                with self._lock:
                    self._opened[name] = (now + self._ttl_s, table)
                if table is not None:
                    found[name] = table
        return {name: found[name] for name in names if name in found}


def _open_or_none(open_table: Callable[[], DayTable]) -> DayTable | None:
    try:
        return open_table()
    except SpiralError as error:
        if is_missing_resource(error):
            return None
        raise
