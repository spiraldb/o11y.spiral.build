import gzip
import json

import pytest
from google.protobuf import json_format
from opentelemetry.proto.collector.logs.v1.logs_service_pb2 import ExportLogsServiceRequest
from opentelemetry.proto.common.v1.common_pb2 import AnyValue, KeyValue
from opentelemetry.proto.logs.v1.logs_pb2 import LogRecord, ResourceLogs, ScopeLogs
from opentelemetry.proto.resource.v1.resource_pb2 import Resource

from o11y_logs.otlp_messages import DecodeError, decode_logs_request

TRACE_ID = bytes(range(16))
SPAN_ID = bytes([0xAB] * 8)


def request() -> ExportLogsServiceRequest:
    record = LogRecord(
        time_unix_nano=1_793_840_523_000_000_000,
        severity_number=9,
        severity_text="INFO",
        body=AnyValue(string_value="hello"),
        trace_id=TRACE_ID,
        span_id=SPAN_ID,
    )
    resource = Resource(
        attributes=[KeyValue(key="service.name", value=AnyValue(string_value="api"))]
    )
    scope_logs = [ScopeLogs(log_records=[record])]
    return ExportLogsServiceRequest(
        resource_logs=[ResourceLogs(resource=resource, scope_logs=scope_logs)]
    )


def otlp_json(message: ExportLogsServiceRequest) -> bytes:
    document = json_format.MessageToDict(message)
    for resource_logs in document["resourceLogs"]:
        for scope_logs in resource_logs["scopeLogs"]:
            for record in scope_logs["logRecords"]:
                record["traceId"] = TRACE_ID.hex()
                record["spanId"] = SPAN_ID.hex()
    return json.dumps(document).encode()


def test_protobuf_is_the_default() -> None:
    assert decode_logs_request(request().SerializeToString(), {}) == request()


def test_gzip_protobuf() -> None:
    data = gzip.compress(request().SerializeToString())
    attributes = {"content-encoding": "gzip", "content-type": "application/protobuf"}
    assert decode_logs_request(data, attributes) == request()


def test_gzip_json_with_hex_ids() -> None:
    data = gzip.compress(otlp_json(request()))
    attributes = {"content-encoding": "gzip", "content-type": "application/json; charset=utf-8"}
    assert decode_logs_request(data, attributes) == request()


@pytest.mark.parametrize(
    ("data", "attributes"),
    [
        (b"x", {"content-type": "text/plain"}),
        (b"x", {"content-encoding": "br"}),
        (b"not gzip", {"content-encoding": "gzip"}),
        (b"\xff\xff\xff", {}),
        (b"{", {"content-type": "application/json"}),
        (b"", {"ce-type": "org.opentelemetry.otlp.traces.v1"}),
    ],
)
def test_rejects_undecodable_messages(data: bytes, attributes: dict[str, str]) -> None:
    with pytest.raises(DecodeError):
        decode_logs_request(data, attributes)
