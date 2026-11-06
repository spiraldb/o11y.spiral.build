import json
import time
from datetime import UTC, date, datetime

import pyarrow as pa
import pytest
from opentelemetry.proto.collector.logs.v1.logs_service_pb2 import ExportLogsServiceRequest
from opentelemetry.proto.common.v1.common_pb2 import (
    AnyValue,
    ArrayValue,
    InstrumentationScope,
    KeyValue,
    KeyValueList,
)
from opentelemetry.proto.logs.v1.logs_pb2 import LogRecord, ResourceLogs, ScopeLogs
from opentelemetry.proto.resource.v1.resource_pb2 import Resource

from otel_schema import (
    RESOURCE_COLUMNS,
    day_table_name,
    flatten_logs,
    logs_schema,
    promoted_column_name,
    sort_batch,
    split_by_day,
)

PROMOTED = ("http.route", "user-id", "retry.count")
TRACE_ID = bytes(range(16))
SPAN_ID = bytes([0xAB] * 8)
NOV_5 = int(datetime(2026, 11, 5, 23, 59, 59, tzinfo=UTC).timestamp()) * 1_000_000_000
NOV_6 = NOV_5 + 2_000_000_000
INGEST = NOV_6 + 5_000_000_000


def kv(key: str, value: AnyValue) -> KeyValue:
    return KeyValue(key=key, value=value)


def s(value: str) -> AnyValue:
    return AnyValue(string_value=value)


def request() -> ExportLogsServiceRequest:
    api = ResourceLogs(
        resource=Resource(
            attributes=[
                kv("service.name", s("api")),
                kv("deployment.environment", s("staging")),
                kv("k8s.namespace.name", s("prod-ns")),
                kv("k8s.pod.name", s("api-7f9")),
                kv("host.name", s("node-1")),
                kv("cloud.region", s("us-east4")),
                kv("replicas", AnyValue(int_value=3)),
            ]
        ),
        scope_logs=[
            ScopeLogs(
                scope=InstrumentationScope(name="app.http", version="1.2.0"),
                log_records=[
                    LogRecord(
                        time_unix_nano=NOV_5,
                        observed_time_unix_nano=NOV_5 + 7,
                        severity_number=17,
                        severity_text="ERROR",
                        body=s("request failed"),
                        trace_id=TRACE_ID,
                        span_id=SPAN_ID,
                        flags=1,
                        event_name="http.failure",
                        dropped_attributes_count=2,
                        attributes=[
                            kv("http.route", s("/v1/items")),
                            kv("user-id", AnyValue(int_value=42)),
                            kv("retry.count", AnyValue(bool_value=True)),
                            kv("payload", AnyValue(bytes_value=b"\x00\x01")),
                            kv("ratio", AnyValue(double_value=0.5)),
                        ],
                    ),
                    LogRecord(
                        observed_time_unix_nano=NOV_6,
                        severity_number=9,
                        severity_text="INFO",
                        body=AnyValue(
                            kvlist_value=KeyValueList(
                                values=[
                                    kv("msg", s("hello")),
                                    kv(
                                        "tags",
                                        AnyValue(
                                            array_value=ArrayValue(
                                                values=[s("a"), AnyValue(int_value=1)]
                                            )
                                        ),
                                    ),
                                ]
                            )
                        ),
                    ),
                ],
            )
        ],
    )
    worker = ResourceLogs(
        resource=Resource(
            attributes=[
                kv("deployment.environment.name", s("prod")),
                kv("deployment.environment", s("legacy")),
            ]
        ),
        scope_logs=[
            ScopeLogs(
                log_records=[
                    LogRecord(
                        severity_number=5,
                        attributes=[
                            kv(
                                "http.route",
                                AnyValue(array_value=ArrayValue(values=[s("x"), s("y")])),
                            )
                        ],
                    )
                ]
            )
        ],
    )
    return ExportLogsServiceRequest(resource_logs=[api, worker])


def as_rows(batch: pa.RecordBatch) -> list[dict[str, object]]:
    """Rows with nanosecond timestamps as int64, which ``datetime`` cannot hold."""
    columns = [
        column.cast(pa.int64()) if pa.types.is_timestamp(column.type) else column
        for column in batch.columns
    ]
    return pa.RecordBatch.from_arrays(columns, names=batch.schema.names).to_pylist()


@pytest.fixture
def rows() -> list[dict[str, object]]:
    return as_rows(flatten_logs(request(), promoted=PROMOTED, ingest_time_ns=INGEST))


def test_promoted_column_name() -> None:
    assert promoted_column_name("http.route") == "attr_http_route"
    assert promoted_column_name("user-id") == "attr_user_id"


def test_schema_order_and_types() -> None:
    schema = logs_schema(PROMOTED)
    resource_names = [column.name for column in RESOURCE_COLUMNS]
    assert schema.names == [
        "ts",
        "observed_ts",
        "severity_number",
        "severity_text",
        "body",
        "trace_id",
        "span_id",
        "flags",
        "event_name",
        *resource_names,
        "scope_name",
        "scope_version",
        "attr_http_route",
        "attr_user_id",
        "attr_retry_count",
        "attributes_json",
        "resource_json",
        "dropped_attributes_count",
    ]
    ts = schema.field("ts")
    assert ts.type == pa.timestamp("ns", tz="UTC")
    assert not ts.nullable
    assert all(f.nullable for f in schema if f.name != "ts")
    assert schema.field("severity_number").type == pa.int32()
    assert schema.field("flags").type == pa.uint32()
    assert schema.field("dropped_attributes_count").type == pa.uint32()


def test_promoted_collision_rejected() -> None:
    with pytest.raises(ValueError, match="collides"):
        logs_schema(["a.b", "a-b"])


def test_batch_schema_matches() -> None:
    batch = flatten_logs(request(), promoted=PROMOTED, ingest_time_ns=INGEST)
    assert batch.schema == logs_schema(PROMOTED)
    assert batch.num_rows == 3


def test_record_fields(rows: list[dict[str, object]]) -> None:
    first = rows[0]
    assert first["ts"] == NOV_5
    assert first["severity_number"] == 17
    assert first["severity_text"] == "ERROR"
    assert first["body"] == "request failed"
    assert first["trace_id"] == "000102030405060708090a0b0c0d0e0f"
    assert first["span_id"] == "abababababababab"
    assert first["flags"] == 1
    assert first["event_name"] == "http.failure"
    assert first["scope_name"] == "app.http"
    assert first["scope_version"] == "1.2.0"
    assert first["dropped_attributes_count"] == 2


def test_resource_columns(rows: list[dict[str, object]]) -> None:
    api, _, worker = rows
    assert api["service_name"] == "api"
    assert api["deployment_environment"] == "staging"
    assert api["k8s_namespace"] == "prod-ns"
    assert api["k8s_pod"] == "api-7f9"
    assert api["host_name"] == "node-1"
    assert api["cloud_region"] == "us-east4"
    assert api["k8s_cluster"] is None
    assert worker["service_name"] == "unknown_service"
    assert worker["deployment_environment"] == "prod"


def test_timestamp_fallbacks(rows: list[dict[str, object]]) -> None:
    _, observed_only, neither = rows
    assert observed_only["ts"] == NOV_6
    assert observed_only["observed_ts"] == NOV_6
    assert neither["ts"] == INGEST
    assert neither["observed_ts"] is None


def test_empty_ids_and_strings_are_null(rows: list[dict[str, object]]) -> None:
    neither = rows[2]
    for name in ("trace_id", "span_id", "severity_text", "event_name", "scope_name", "body"):
        assert neither[name] is None, name


def test_kvlist_body_is_json(rows: list[dict[str, object]]) -> None:
    body = rows[1]["body"]
    assert isinstance(body, str)
    assert json.loads(body) == {"msg": "hello", "tags": ["a", 1]}


def test_promoted_attribute_strings(rows: list[dict[str, object]]) -> None:
    first, second, third = rows
    assert first["attr_http_route"] == "/v1/items"
    assert first["attr_user_id"] == "42"
    assert first["attr_retry_count"] == "true"
    assert second["attr_http_route"] is None
    assert third["attr_http_route"] == '["x","y"]'


def test_json_columns(rows: list[dict[str, object]]) -> None:
    first = rows[0]
    assert json.loads(str(first["attributes_json"])) == {
        "http.route": "/v1/items",
        "user-id": 42,
        "retry.count": True,
        "payload": "AAE=",
        "ratio": 0.5,
    }
    assert json.loads(str(rows[1]["attributes_json"])) == {}
    resource = json.loads(str(first["resource_json"]))
    assert resource["service.name"] == "api"
    assert resource["replicas"] == 3
    assert json.loads(str(rows[2]["resource_json"])) == {
        "deployment.environment.name": "prod",
        "deployment.environment": "legacy",
    }


def test_default_ingest_time_is_now() -> None:
    req = ExportLogsServiceRequest(
        resource_logs=[ResourceLogs(scope_logs=[ScopeLogs(log_records=[LogRecord()])])]
    )
    before = time.time_ns()
    (row,) = as_rows(flatten_logs(req))
    assert before <= row["ts"] <= time.time_ns()


def test_day_routing() -> None:
    batch = flatten_logs(request(), promoted=PROMOTED, ingest_time_ns=INGEST)
    by_day = split_by_day(batch)
    assert sorted(by_day) == [date(2026, 11, 5), date(2026, 11, 6)]
    assert by_day[date(2026, 11, 5)].num_rows == 1
    assert by_day[date(2026, 11, 6)].num_rows == 2
    assert day_table_name("logs", date(2026, 11, 5)) == "o11y-logs-2026-11-05"


def test_sort_batch() -> None:
    batch = flatten_logs(request(), promoted=PROMOTED, ingest_time_ns=INGEST)
    ordered = as_rows(sort_batch(batch))
    assert [(r["service_name"], r["severity_number"]) for r in ordered] == [
        ("api", 9),
        ("api", 17),
        ("unknown_service", 5),
    ]
