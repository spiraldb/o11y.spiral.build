"""The logs table schema and the OTLP logs flattener."""

import time
from collections.abc import Sequence

import pyarrow as pa
from opentelemetry.proto.collector.logs.v1.logs_service_pb2 import ExportLogsServiceRequest
from opentelemetry.proto.logs.v1.logs_pb2 import LogRecord

from otel_schema.anyvalue import attributes_to_dict, dumps, to_string
from otel_schema.resource import RESOURCE_COLUMNS, RESOURCE_FIELDS, resource_values

TIMESTAMP = pa.timestamp("ns", tz="UTC")

_HEAD_FIELDS: tuple[pa.Field, ...] = (
    pa.field("ts", TIMESTAMP, nullable=False),
    pa.field("observed_ts", TIMESTAMP),
    pa.field("severity_number", pa.int32()),
    pa.field("severity_text", pa.string()),
    pa.field("body", pa.string()),
    pa.field("trace_id", pa.string()),
    pa.field("span_id", pa.string()),
    pa.field("flags", pa.uint32()),
    pa.field("event_name", pa.string()),
)
_SCOPE_FIELDS: tuple[pa.Field, ...] = (
    pa.field("scope_name", pa.string()),
    pa.field("scope_version", pa.string()),
)
_TAIL_FIELDS: tuple[pa.Field, ...] = (
    pa.field("attributes_json", pa.string()),
    pa.field("resource_json", pa.string()),
    pa.field("dropped_attributes_count", pa.uint32()),
)


def promoted_column_name(key: str) -> str:
    """Column name for a promoted record attribute: ``http.route`` -> ``attr_http_route``."""
    return "attr_" + key.replace(".", "_").replace("-", "_")


def _promoted_columns(promoted: Sequence[str]) -> dict[str, str]:
    columns: dict[str, str] = {}
    for key in promoted:
        name = promoted_column_name(key)
        if name in columns.values():
            raise ValueError(f"promoted attribute {key!r} collides on column {name!r}")
        columns[key] = name
    return columns


def logs_schema(promoted: Sequence[str] = ()) -> pa.Schema:
    """Arrow schema of a logs day table with the given promoted attribute keys."""
    promoted_fields = [pa.field(name, pa.string()) for name in _promoted_columns(promoted).values()]
    return pa.schema(
        [*_HEAD_FIELDS, *RESOURCE_FIELDS, *_SCOPE_FIELDS, *promoted_fields, *_TAIL_FIELDS]
    )


def _hex_or_none(value: bytes) -> str | None:
    return value.hex() if value else None


def _str_or_none(value: str) -> str | None:
    return value or None


def _record_ts(record: LogRecord, ingest_time_ns: int) -> int:
    return record.time_unix_nano or record.observed_time_unix_nano or ingest_time_ns


def flatten_logs(
    request: ExportLogsServiceRequest,
    *,
    promoted: Sequence[str] = (),
    ingest_time_ns: int | None = None,
) -> pa.RecordBatch:
    """Flatten an OTLP logs export request into one row per log record.

    ``ts`` falls back to the observed time, then to ``ingest_time_ns`` (default: now).
    """
    if ingest_time_ns is None:
        ingest_time_ns = time.time_ns()
    schema = logs_schema(promoted)
    promoted_columns = _promoted_columns(promoted)
    columns: dict[str, list[object]] = {name: [] for name in schema.names}

    for resource_logs in request.resource_logs:
        resource_row = resource_values(resource_logs.resource)
        resource_json = dumps(attributes_to_dict(resource_logs.resource.attributes))
        for scope_logs in resource_logs.scope_logs:
            scope = scope_logs.scope
            for record in scope_logs.log_records:
                attributes = {kv.key: kv.value for kv in record.attributes}
                columns["ts"].append(_record_ts(record, ingest_time_ns))
                columns["observed_ts"].append(record.observed_time_unix_nano or None)
                columns["severity_number"].append(record.severity_number)
                columns["severity_text"].append(_str_or_none(record.severity_text))
                columns["body"].append(to_string(record.body))
                columns["trace_id"].append(_hex_or_none(record.trace_id))
                columns["span_id"].append(_hex_or_none(record.span_id))
                columns["flags"].append(record.flags)
                columns["event_name"].append(_str_or_none(record.event_name))
                for column in RESOURCE_COLUMNS:
                    columns[column.name].append(resource_row[column.name])
                columns["scope_name"].append(_str_or_none(scope.name))
                columns["scope_version"].append(_str_or_none(scope.version))
                for key, name in promoted_columns.items():
                    value = attributes.get(key)
                    columns[name].append(None if value is None else to_string(value))
                columns["attributes_json"].append(dumps(attributes_to_dict(record.attributes)))
                columns["resource_json"].append(resource_json)
                columns["dropped_attributes_count"].append(record.dropped_attributes_count)

    arrays = [pa.array(columns[field.name], type=field.type) for field in schema]
    return pa.RecordBatch.from_arrays(arrays, schema=schema)
