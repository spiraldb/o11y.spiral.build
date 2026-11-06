"""Micro-batch sort order applied before appending to a day table."""

from collections.abc import Sequence

import pyarrow as pa
import pyarrow.compute as pc

DEFAULT_SORT_KEYS: tuple[str, ...] = ("service_name", "severity_number", "ts")


def sort_batch[T: (pa.RecordBatch, pa.Table)](
    batch: T, keys: Sequence[str] = DEFAULT_SORT_KEYS
) -> T:
    """Sort ``batch`` ascending by ``keys``, nulls last."""
    indices = pc.sort_indices(batch, sort_keys=[(key, "ascending") for key in keys])
    return batch.take(indices)
