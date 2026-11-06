"""Arrow tables as Python rows, with timestamps as nanosecond integers."""

import pyarrow as pa


def arrow_rows(table: pa.Table | pa.RecordBatch) -> list[dict[str, object]]:
    """Rows of ``table`` as dicts; timestamp columns become int64 nanoseconds."""
    columns = {}
    for name, array in zip(table.column_names, table.columns, strict=True):
        if pa.types.is_timestamp(array.type):
            array = array.cast(pa.timestamp("ns", tz=array.type.tz)).cast(pa.int64())
        columns[name] = array.to_pylist()
    names = list(columns)
    return [dict(zip(names, values, strict=True)) for values in zip(*columns.values(), strict=True)]
