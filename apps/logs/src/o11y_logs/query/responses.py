"""Loki's JSON response shapes."""

from collections.abc import Sequence
from typing import Any

from o11y_logs.query.engine import Stream
from o11y_logs.query.series import NS_PER_S, Series


def success(data: Any) -> dict[str, Any]:
    return {"status": "success", "data": data}


def error(message: str) -> dict[str, Any]:
    return {"status": "error", "error": message}


def streams_result(streams: Sequence[Stream]) -> dict[str, Any]:
    return success(
        {
            "resultType": "streams",
            "result": [
                {"stream": s.labels, "values": [[str(ts), line] for ts, line in s.values]}
                for s in streams
            ],
            "stats": {},
        }
    )


def matrix_result(series: Sequence[Series]) -> dict[str, Any]:
    return success(
        {
            "resultType": "matrix",
            "result": [
                {"metric": s.metric, "values": [_sample(t, v) for t, v in s.points]} for s in series
            ],
            "stats": {},
        }
    )


def vector_result(series: Sequence[Series]) -> dict[str, Any]:
    return success(
        {
            "resultType": "vector",
            "result": [{"metric": s.metric, "value": _sample(*s.points[0])} for s in series],
            "stats": {},
        }
    )


def tail_frame(
    streams: Sequence[Stream], dropped: Sequence[tuple[dict[str, str], int]]
) -> dict[str, Any]:
    return {
        "streams": [
            {"stream": s.labels, "values": [[str(ts), line] for ts, line in s.values]}
            for s in streams
        ],
        "dropped_entries": [{"labels": labels, "timestamp": str(ts)} for labels, ts in dropped],
    }


def _sample(ts_ns: int, value: float) -> list[Any]:
    seconds = ts_ns / NS_PER_S if ts_ns % NS_PER_S else ts_ns // NS_PER_S
    return [seconds, format_value(value)]


def format_value(value: float) -> str:
    """A sample value as Prometheus prints it: integers without a decimal point."""
    if value.is_integer():
        return str(int(value))
    return repr(value)
