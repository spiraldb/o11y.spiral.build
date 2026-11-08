"""Native scans must filter before limiting rows or aggregating them."""

from dataclasses import replace
from datetime import date

import pyarrow as pa
import pytest
from fastapi.testclient import TestClient
from spiral import Client

from o11y_logs.logql import LogQLError, parse
from o11y_logs.query.config import Settings
from o11y_logs.query.engine import QueryEngine
from o11y_logs.query.execute import execute_count_plan
from o11y_logs.query.loki import create_app
from o11y_logs.query.translate import plan_metric_query
from o11y_logs.tail.filter import TailFilter
from otel_schema import day_table_name, logs_schema

SCHEMA = logs_schema()
START = 1_762_300_800_000_000_000
END = START + 100
DAY_TABLE = day_table_name("logs", date(2025, 11, 5))


class LocalSource:
    def __init__(self, table):
        self.table = table

    def open_tables(self, names):
        return {DAY_TABLE: self.table} if DAY_TABLE in names else {}


@pytest.fixture
def native(tmp_path):
    engines = []

    def make(bodies, **columns):
        values = {name: [None] * len(bodies) for name in SCHEMA.names}
        values.update(ts=[START + i + 1 for i in range(len(bodies))], body=bodies, **columns)
        batch = pa.RecordBatch.from_arrays(
            [pa.array(values[field.name], type=field.type) for field in SCHEMA], schema=SCHEMA
        )
        writer = Client._without_control_plane()._create_table_at(
            tmp_path / str(len(engines)), SCHEMA
        )
        writer.append(batch)
        table = writer.finish()
        engine = QueryEngine(LocalSource(table), default_schema=SCHEMA, threads=1)
        engines.append(engine)
        return table, batch, engine

    yield make
    for engine in engines:
        engine.close()


@pytest.mark.parametrize("direction", ["forward", "backward"])
def test_sparse_negative_regex_returns_the_matching_line(native, direction):
    _, _, engine = native(["noise"] * 4 + ["error"] + ["noise"] * 4)
    streams = engine.logs(parse('{} !~ "noise"'), START, END, 1, direction)
    assert [line for stream in streams for _, line in stream.values] == ["error"]


@pytest.mark.parametrize(
    ("text", "expected"),
    [
        ('{host_name=~".*"}', [1, 2, 3]),
        ('{host_name!~".+"}', [1, 2]),
        ('{host_name=~"api"}', [3]),
        ('{host_name=~"ap"}', []),
        ('{host_name=~"(?i)API"}', [3]),
        ('{} |~ "a.b"', [3]),
    ],
)
def test_regex_null_anchoring_and_newline_semantics_match_tail(native, text, expected):
    _, batch, engine = native([None, "", "a\nb"], host_name=[None, "", "api"])
    query = parse(text)
    streams = engine.logs(query, START, END, 10, "forward")
    assert sorted(ts - START for stream in streams for ts, _ in stream.values) == expected
    assert [entry.ts_ns - START for entry in TailFilter(query, SCHEMA).select(batch)] == expected


def test_json_fields_filter_group_and_tail_with_the_same_values(native):
    _, batch, engine = native(
        ['{"status":"200"}'] * 4
        + ['{"status":500,"service_name":"parsed"}', "not json", '{"status":null}', "{}"],
        service_name=["api"] * 8,
    )
    pipeline = '| json status="status", service_name="service_name" | status="500"'
    query = parse("{} " + pipeline)
    streams = engine.logs(query, START, END, 1, "forward")
    assert len(streams) == 1
    assert streams[0].values == [(START + 5, '{"status":500,"service_name":"parsed"}')]
    assert streams[0].labels == {
        "service_name": "api",
        "status": "500",
        "service_name_extracted": "parsed",
    }
    assert dict(TailFilter(query, SCHEMA).select(batch)[0].labels) == streams[0].labels
    missing = engine.logs(parse('{} | json status="status" | status=""'), START, END, 10, "forward")
    assert sorted(ts - START for stream in missing for ts, _ in stream.values) == [6, 7, 8]
    metric = parse("sum by (status) (count_over_time({} " + pipeline + "[1m]))")
    samples = engine.metric_instant(metric, END)
    assert [(sample.metric, sample.points) for sample in samples] == [
        ({"status": "500"}, [(END, 1.0)])
    ]
    # A field exists only after its extraction stage.
    with pytest.raises(LogQLError, match="unknown label"):
        engine.logs(parse('{} | status="500" | json status="status"'), START, END, 1, "forward")


def test_regex_metrics_aggregate_and_group_overflow_is_an_error(native):
    table, _, engine = native(["noise", "error", "error"], service_name=["api", "api", "web"])
    query = parse('sum by (service_name) (count_over_time({} !~ "noise" [1m]))')
    samples = engine.metric_instant(query, END)
    assert [(sample.metric, sample.points) for sample in samples] == [
        ({"service_name": name}, [(END, 1.0)]) for name in ("api", "web")
    ]
    plan = plan_metric_query(query, SCHEMA, START, END, None)
    with pytest.raises(LogQLError, match="group limit"):
        execute_count_plan(table, replace(plan, max_groups=1))


@pytest.mark.parametrize("text", ["{} | logfmt", "{} | json", '{} | json x="nested.key"'])
def test_unsupported_parser_forms_are_rejected(text):
    with pytest.raises(LogQLError):
        parse(text)


def test_native_regex_validation_and_numeric_limits_are_explicit(native):
    _, batch, engine = native(["a", "b"], severity_number=[17, None])
    with pytest.raises(LogQLError, match="regular expression"):
        engine.logs(parse('{} |~ "(?=a)"'), START, END, 1, "forward")
    with pytest.raises(LogQLError, match="numeric filters require"):
        engine.logs(parse("{} | host_name>3"), START, END, 1, "forward")
    streams = engine.logs(parse("{} | severity_number>16.5"), START, END, 1, "forward")
    assert [line for stream in streams for _, line in stream.values] == ["a"]
    assert [
        entry.line for entry in TailFilter(parse("{} | severity_number>16.5"), SCHEMA).select(batch)
    ] == ["a"]
    app = create_app(Settings(), engine_factory=lambda _: engine, tail=False)
    with TestClient(app) as client:
        response = client.get("/loki/api/v1/query_range", params={"query": '{} |~ "(?=a)"'})
        assert response.status_code == 400
        assert "regular expression" in response.json()["error"]
        response = client.get("/loki/api/v1/query_range", params={"query": "{} | logfmt"})
        assert response.status_code == 400
