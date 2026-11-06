"""Loki HTTP parameter parsing: timestamps, steps, limits and directions."""

import itertools
import math
import time
from datetime import datetime

from o11y_logs.logql import parse_duration_ns

NS_PER_S = 1_000_000_000
DEFAULT_LOOKBACK_NS = 3_600 * NS_PER_S
DEFAULT_LIMIT = 100
MAX_LIMIT = 5_000


class BadParameter(ValueError):
    """A request parameter Loki would reject with 400."""


def parse_time_ns(value: str | None, default_ns: int) -> int:
    """A Loki timestamp: float seconds, integer seconds (10 digits or fewer), integer
    nanoseconds, or RFC3339."""
    if value is None or value == "":
        return default_ns
    if "." in value:
        try:
            seconds = float(value)
        except ValueError:
            pass
        else:
            whole = math.floor(seconds)
            return whole * NS_PER_S + round((seconds - whole) * NS_PER_S)
    try:
        number = int(value)
    except ValueError:
        return _rfc3339_ns(value)
    return number * NS_PER_S if len(value.lstrip("-")) <= 10 else number


def _rfc3339_ns(value: str) -> int:
    text = value.strip().replace("Z", "+00:00").replace("z", "+00:00")
    fraction_ns = 0
    if "." in text:
        head, rest = text.split(".", 1)
        digits = "".join(itertools.takewhile(str.isdigit, rest))
        zone = rest[len(digits) :]
        fraction_ns = int((digits + "000000000")[:9]) if digits else 0
        text = head + zone
    try:
        parsed = datetime.fromisoformat(text)
    except ValueError:
        raise BadParameter(f"cannot parse {value!r} as a timestamp") from None
    if parsed.tzinfo is None:
        raise BadParameter(f"timestamp {value!r} has no timezone")
    return int(parsed.timestamp()) * NS_PER_S + fraction_ns


def parse_step_ns(value: str | None, start_ns: int, end_ns: int) -> int:
    """A step as a duration (``15s``) or float seconds; Loki's default otherwise."""
    if value is None or value == "":
        return max((end_ns - start_ns) // 250 // NS_PER_S, 1) * NS_PER_S
    step = parse_duration_ns(value)
    if step is None:
        try:
            step = round(float(value) * NS_PER_S)
        except ValueError:
            raise BadParameter(f"cannot parse step {value!r}") from None
    if step <= 0:
        raise BadParameter("step must be positive")
    return step


def parse_limit(value: str | None) -> int:
    if value is None or value == "":
        return DEFAULT_LIMIT
    try:
        limit = int(value)
    except ValueError:
        raise BadParameter(f"cannot parse limit {value!r}") from None
    if limit <= 0:
        raise BadParameter("limit must be positive")
    return min(limit, MAX_LIMIT)


def parse_direction(value: str | None) -> str:
    direction = (value or "backward").lower()
    if direction not in ("backward", "forward"):
        raise BadParameter(f"direction must be backward or forward, not {value!r}")
    return direction


def time_range(start: str | None, end: str | None) -> tuple[int, int]:
    """``[start, end)`` in nanoseconds; defaults to the last hour."""
    end_ns = parse_time_ns(end, time.time_ns())
    start_ns = parse_time_ns(start, end_ns - DEFAULT_LOOKBACK_NS)
    if end_ns < start_ns:
        raise BadParameter("end is before start")
    return start_ns, end_ns
