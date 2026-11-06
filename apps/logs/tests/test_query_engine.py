from datetime import date

import pyarrow as pa
import pytest
from spiral import Client

from o11y_logs.logql import parse
from o11y_logs.query.engine import QueryEngine
from o11y_logs.query.labels import UnknownLabel
from o11y_logs.query.series import NS_PER_S
from otel_schema import day_table_name, logs_schema

SCHEMA = logs_schema([])
DAY1 = 1_762_300_800 * NS_PER_S
DAY2 = DAY1 + 86_400 * NS_PER_S
MINUTE = 60 * NS_PER_S


def batch(rows: list[tuple[int, str, str, str]]) -> pa.RecordBatch:
    columns: dict[str, list] = {name: [None] * len(rows) for name in SCHEMA.names}
    columns["ts"] = [r[0] for r in rows]
    columns["service_name"] = [r[1] for r in rows]
    columns["severity_text"] = [r[2] for r in rows]
    columns["body"] = [r[3] for r in rows]
    arrays = [pa.array(columns[f.name], type=f.type) for f in SCHEMA]
    return pa.RecordBatch.from_arrays(arrays, schema=SCHEMA)


class LocalSource:
    def __init__(self, tables):
        self.tables = tables
        self.requested: list[list[str]] = []

    def open_tables(self, names):
        self.requested.append(list(names))
        return {name: self.tables[name] for name in names if name in self.tables}


@pytest.fixture(scope="module")
def tables(tmp_path_factory):
    client = Client._without_control_plane()
    result = {}
    for day, start in ((date(2025, 11, 5), DAY1), (date(2025, 11, 6), DAY2)):
        root = tmp_path_factory.mktemp(day.isoformat())
        writer = client._create_table_at(root, SCHEMA)
        writer.append(
            batch(
                [
                    (
                        start + i * MINUTE,
                        "api" if i % 2 else "web",
                        "ERROR" if i % 3 else "INFO",
                        f"request {i} took {i}ms",
                    )
                    for i in range(10)
                ]
            )
        )
        result[day_table_name("logs", day)] = writer.finish()
    return result


@pytest.fixture
def engine(tables):
    return QueryEngine(LocalSource(tables), default_schema=SCHEMA, threads=2)


def values(streams):
    return sorted((ts for s in streams for ts, _ in s.values), reverse=True)


def test_backward_merges_day_tables_and_cuts_to_limit(engine):
    streams = engine.logs(parse("{}"), DAY1, DAY2 + 86_400 * NS_PER_S, 3, "backward")
    assert values(streams) == [DAY2 + 9 * MINUTE, DAY2 + 8 * MINUTE, DAY2 + 7 * MINUTE]


def test_forward_returns_the_oldest_lines(engine):
    streams = engine.logs(parse("{}"), DAY1, DAY2 + 86_400 * NS_PER_S, 2, "forward")
    assert sorted(ts for s in streams for ts, _ in s.values) == [DAY1, DAY1 + MINUTE]


def test_streams_group_by_labels_and_filters_apply(engine):
    query = parse('{service_name="api"} | detected_level="error" |~ "took [0-9]ms"')
    streams = engine.logs(query, DAY2, DAY2 + 86_400 * NS_PER_S, 100, "backward")
    assert len(streams) == 1
    assert streams[0].labels == {
        "service_name": "api",
        "severity_text": "ERROR",
        "detected_level": "error",
    }
    assert [ts for ts, _ in streams[0].values] == [DAY2 + i * MINUTE for i in (7, 5, 1)]


def test_time_range_is_half_open(engine):
    streams = engine.logs(parse("{}"), DAY1 + MINUTE, DAY1 + 3 * MINUTE, 100, "forward")
    assert values(streams) == [DAY1 + 2 * MINUTE, DAY1 + MINUTE]


def test_metric_range_counts_each_window(engine):
    query = parse("sum by (service_name) (count_over_time({}[2m]))")
    series = engine.metric_range(query, DAY1 + 2 * MINUTE, DAY1 + 4 * MINUTE, MINUTE)
    assert {s.metric["service_name"]: s.points for s in series} == {
        name: [(DAY1 + i * MINUTE, 1.0) for i in (2, 3, 4)] for name in ("api", "web")
    }


def test_metric_range_spans_day_tables(engine):
    query = parse("sum(count_over_time({}[1d]))")
    at = DAY2 + 5 * MINUTE
    series = engine.metric_range(query, at, at, 5 * MINUTE)
    assert [(s.metric, s.points) for s in series] == [({}, [(at, 10.0)])]


def test_rate_divides_by_the_range_and_regex_metrics_count_in_python(engine):
    query = parse('sum(rate({} |~ "took [0-9]ms" [10m]))')
    series = engine.metric_instant(query, DAY1 + 10 * MINUTE)
    assert [(s.metric, s.points) for s in series] == [({}, [(DAY1 + 10 * MINUTE, 10 / 600)])]


def test_label_values_order_by_count(engine):
    end = DAY2 + 86_400 * NS_PER_S
    assert engine.label_values("detected_level", DAY1, end) == ["error", "info"]
    assert engine.label_values("service_name", DAY1, end, parse('{} |= "took 3ms"')) == ["api"]


def test_results_are_cached_per_table_version(engine):
    query = parse('{service_name="web"}')
    engine.logs(query, DAY1, DAY2 + 86_400 * NS_PER_S, 5, "backward")
    misses = engine.cache.misses
    engine.logs(query, DAY1, DAY2 + 86_400 * NS_PER_S, 5, "backward")
    assert engine.cache.misses == misses
    assert engine.cache.hits >= 2


def test_missing_days_are_skipped_and_never_opened_outside_range(tables):
    source = LocalSource(tables)
    engine = QueryEngine(source, default_schema=SCHEMA, threads=1)
    before = DAY1 - 86_400 * NS_PER_S
    assert engine.logs(parse("{}"), before, DAY1 + MINUTE, 10, "backward")[0].values == [
        (DAY1, "request 0 took 0ms")
    ]
    assert source.requested == [["o11y-logs-2025-11-04", "o11y-logs-2025-11-05"]]


def test_unknown_labels_fail_even_without_tables():
    engine = QueryEngine(LocalSource({}), default_schema=SCHEMA, threads=1)
    with pytest.raises(UnknownLabel):
        engine.logs(parse('{nope="x"}'), DAY1, DAY2, 10, "backward")
    assert engine.logs(parse('{service_name="x"}'), DAY1, DAY2, 10, "backward") == []
