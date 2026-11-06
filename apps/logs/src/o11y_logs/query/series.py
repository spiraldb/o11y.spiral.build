"""Turn per-bucket counts into Loki matrix series and vector samples."""

import bisect
from collections import defaultdict
from collections.abc import Mapping
from dataclasses import dataclass
from math import gcd

from o11y_logs.logql import MetricQuery

type GroupKey = tuple[object, ...]
type Counts = Mapping[tuple[int | None, GroupKey], int]

NS_PER_S = 1_000_000_000


@dataclass(frozen=True)
class Series:
    """One labelled series of ``(timestamp ns, value)`` points."""

    metric: dict[str, str]
    points: list[tuple[int, float]]


@dataclass(frozen=True)
class RangeSteps:
    """Evaluation times of a range query and the bucket width that makes windows exact.

    Buckets are ``gcd(step, range)`` wide and epoch-aligned, so each window
    ``[t - range, t)`` is a whole number of buckets.
    """

    first_ns: int
    last_ns: int
    step_ns: int
    bucket_ns: int
    range_ns: int

    @classmethod
    def plan(cls, start_ns: int, end_ns: int, step_ns: int, range_ns: int) -> "RangeSteps":
        bucket = gcd(step_ns, range_ns)
        first = -(-start_ns // bucket) * bucket
        if end_ns < first:
            return cls(first, first - step_ns, step_ns, bucket, range_ns)
        last = first + (end_ns - first) // step_ns * step_ns
        return cls(first, last, step_ns, bucket, range_ns)

    @property
    def scan_start_ns(self) -> int:
        return self.first_ns - self.range_ns

    @property
    def scan_end_ns(self) -> int:
        return self.last_ns

    def times(self) -> range:
        return range(self.first_ns, self.last_ns + 1, self.step_ns)


def metric_label_dict(labels: tuple[str, ...], values: GroupKey) -> dict[str, str]:
    return {
        label: str(value)
        for label, value in zip(labels, values, strict=True)
        if value is not None and value != ""
    }


def scale(query: MetricQuery, count: int) -> float:
    """The sample value of ``count`` entries: itself, or per second for ``rate``."""
    if query.function == "rate":
        return count / (query.range_ns / NS_PER_S)
    return float(count)


def range_series(
    query: MetricQuery, labels: tuple[str, ...], counts: Counts, steps: RangeSteps
) -> list[Series]:
    """Series with a point at each step whose window holds entries."""
    by_group: dict[GroupKey, dict[int, int]] = defaultdict(lambda: defaultdict(int))
    for (bucket, group), count in counts.items():
        if bucket is not None:
            by_group[_normalized(group)][bucket] += count
    result = []
    for group, buckets in by_group.items():
        starts = sorted(buckets)
        prefix = [0]
        for bucket in starts:
            prefix.append(prefix[-1] + buckets[bucket])
        points = []
        for t in steps.times():
            low = bisect.bisect_left(starts, t - steps.range_ns)
            high = bisect.bisect_left(starts, t)
            total = prefix[high] - prefix[low]
            if total:
                points.append((t, scale(query, total)))
        if points:
            result.append(Series(metric_label_dict(labels, group), points))
    return sorted(result, key=lambda s: sorted(s.metric.items()))


def instant_samples(
    query: MetricQuery, labels: tuple[str, ...], counts: Counts, time_ns: int
) -> list[Series]:
    """One sample at ``time_ns`` per group, from counts over ``[time - range, time)``."""
    totals: dict[GroupKey, int] = defaultdict(int)
    for (_, group), count in counts.items():
        totals[_normalized(group)] += count
    result = [
        Series(metric_label_dict(labels, group), [(time_ns, scale(query, total))])
        for group, total in totals.items()
        if total
    ]
    return sorted(result, key=lambda s: sorted(s.metric.items()))


def _normalized(group: GroupKey) -> GroupKey:
    return tuple(None if value == "" else value for value in group)
