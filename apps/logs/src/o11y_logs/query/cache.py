"""A thread-safe LRU of per-table scan results."""

import threading
from collections import OrderedDict
from collections.abc import Callable, Hashable


class ResultCache[V]:
    """Results keyed by ``(table version_id, plan key)``.

    A new table version gets new keys, so a writer commit retires a day's entries without
    explicit invalidation; the LRU evicts them.
    """

    def __init__(self, max_entries: int) -> None:
        self._max_entries = max_entries
        self._entries: OrderedDict[Hashable, V] = OrderedDict()
        self._lock = threading.Lock()
        self.hits = 0
        self.misses = 0

    def get_or_compute(self, key: Hashable, compute: Callable[[], V]) -> V:
        with self._lock:
            if key in self._entries:
                self._entries.move_to_end(key)
                self.hits += 1
                return self._entries[key]
            self.misses += 1
        value = compute()
        if self._max_entries > 0:
            with self._lock:
                self._entries[key] = value
                self._entries.move_to_end(key)
                while len(self._entries) > self._max_entries:
                    self._entries.popitem(last=False)
        return value

    def __len__(self) -> int:
        return len(self._entries)
