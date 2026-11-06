import random

import pyarrow as pa
from opentelemetry.proto.collector.logs.v1.logs_service_pb2 import ExportLogsServiceRequest
from opentelemetry.proto.common.v1.common_pb2 import AnyValue, KeyValue
from opentelemetry.proto.logs.v1.logs_pb2 import LogRecord, ResourceLogs, ScopeLogs
from opentelemetry.proto.resource.v1.resource_pb2 import Resource

from o11y_logs.logql import parse_log_query
from o11y_logs.query.execute import LogEntry
from o11y_logs.tail.filter import RateLimiter, TailFilter
from otel_schema import flatten_logs, logs_schema

SCHEMA = logs_schema(["http.route"])


def request(records: list[tuple[int, str, str, str]], service: str = "api"):
    resource = Resource(
        attributes=[KeyValue(key="service.name", value=AnyValue(string_value=service))]
    )
    log_records = [
        LogRecord(
            time_unix_nano=ts,
            severity_text=severity,
            body=AnyValue(string_value=body),
            attributes=[KeyValue(key="http.route", value=AnyValue(string_value=route))],
            trace_id=bytes.fromhex("0af7651916cd43dd8448eb211c80319c"),
        )
        for ts, severity, body, route in records
    ]
    return ExportLogsServiceRequest(
        resource_logs=[
            ResourceLogs(resource=resource, scope_logs=[ScopeLogs(log_records=log_records)])
        ]
    )


RECORDS = [
    (3, "ERROR", "GET /users/7 took 12ms", "/users/{id}"),
    (1, "INFO", "GET /health", "/health"),
    (2, "WARN", "GET /users/8 took 900ms", "/users/{id}"),
]


def test_filter_evaluates_selector_label_and_line_filters():
    batch = flatten_logs(request(RECORDS), promoted=["http.route"])
    query = parse_log_query(
        '{service_name="api", attr_http_route=~"/users/.*"} |~ "took [0-9]+ms" | level!="info"'
    )
    entries = TailFilter(query, SCHEMA).select(batch)
    assert [(e.ts_ns, e.line) for e in entries] == [
        (2, "GET /users/8 took 900ms"),
        (3, "GET /users/7 took 12ms"),
    ]
    assert dict(entries[1].labels) == {
        "service_name": "api",
        "attr_http_route": "/users/{id}",
        "severity_text": "ERROR",
        "detected_level": "error",
    }


def test_filter_rejects_other_services():
    batch = flatten_logs(request(RECORDS, service="web"), promoted=["http.route"])
    assert TailFilter(parse_log_query('{service_name="api"}'), SCHEMA).select(batch) == []


def test_filter_accepts_tables():
    batch = flatten_logs(request(RECORDS), promoted=["http.route"])
    table = pa.Table.from_batches([batch])
    assert len(TailFilter(parse_log_query('{} |= "GET"'), SCHEMA).select(table)) == 3


def entries(n: int) -> list[LogEntry]:
    return [LogEntry(i, f"line {i}", ()) for i in range(n)]


def test_rate_limiter_samples_beyond_the_per_second_cap():
    now = [100.0]
    limiter = RateLimiter(5, clock=lambda: now[0], rng=random.Random(1))
    kept, dropped = limiter.admit(entries(3))
    assert (len(kept), dropped) == (3, [])
    kept, dropped = limiter.admit(entries(10))
    assert (len(kept), len(dropped)) == (2, 8)
    assert kept == sorted(kept, key=lambda e: e.ts_ns)
    assert limiter.admit(entries(1)) == ([], entries(1))
    now[0] = 101.2
    kept, dropped = limiter.admit(entries(10))
    assert (len(kept), len(dropped)) == (5, 5)
