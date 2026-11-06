"""Pub/Sub messages from the Collector's ``googlecloudpubsub`` exporter as OTLP logs requests."""

import base64
import gzip
import json
import zlib
from collections.abc import Mapping
from datetime import datetime

from google.protobuf import json_format
from google.protobuf.message import DecodeError as ProtobufDecodeError
from opentelemetry.proto.collector.logs.v1.logs_service_pb2 import ExportLogsServiceRequest

PROTOBUF = "application/protobuf"
JSON = "application/json"
_PROTOBUF_ALIASES = frozenset({PROTOBUF, "application/x-protobuf"})
_LOGS_EVENT_TYPE = "org.opentelemetry.otlp.logs.v1"


class DecodeError(ValueError):
    """The message is not a decodable OTLP logs export; redelivering it will not help."""


def decode_logs_request(data: bytes, attributes: Mapping[str, str]) -> ExportLogsServiceRequest:
    """Decode ``data`` per the message's ``content-encoding`` and ``content-type`` attributes.

    A missing ``content-type`` means protobuf. A ``ce-type`` attribute, when present, must name
    OTLP logs.
    """
    event_type = attributes.get("ce-type")
    if event_type is not None and event_type != _LOGS_EVENT_TYPE:
        raise DecodeError(f"unexpected ce-type {event_type!r}")
    payload = _decompress(data, attributes.get("content-encoding", ""))
    content_type = _media_type(attributes.get("content-type", PROTOBUF))
    if content_type in _PROTOBUF_ALIASES:
        return _parse_protobuf(payload)
    if content_type == JSON:
        return _parse_json(payload)
    raise DecodeError(f"unsupported content-type {content_type!r}")


def _media_type(value: str) -> str:
    return value.split(";", 1)[0].strip().lower() or PROTOBUF


def _decompress(data: bytes, encoding: str) -> bytes:
    match encoding.strip().lower():
        case "" | "identity":
            return data
        case "gzip":
            try:
                return gzip.decompress(data)
            except (OSError, EOFError, zlib.error) as error:
                raise DecodeError(f"invalid gzip payload: {error}") from error
        case other:
            raise DecodeError(f"unsupported content-encoding {other!r}")


def _parse_protobuf(payload: bytes) -> ExportLogsServiceRequest:
    request = ExportLogsServiceRequest()
    try:
        request.ParseFromString(payload)
    except ProtobufDecodeError as error:
        raise DecodeError(f"invalid protobuf payload: {error}") from error
    return request


def _parse_json(payload: bytes) -> ExportLogsServiceRequest:
    try:
        document = json.loads(payload)
        _hex_ids_to_base64(document)
        return json_format.ParseDict(
            document, ExportLogsServiceRequest(), ignore_unknown_fields=True
        )
    except DecodeError:
        raise
    except (json_format.ParseError, ValueError, TypeError, AttributeError) as error:
        raise DecodeError(f"invalid JSON payload: {error}") from error


def _hex_ids_to_base64(document: dict) -> None:
    """OTLP/JSON encodes trace and span IDs as hex; the proto JSON mapping expects base64."""
    for resource_logs in document.get("resourceLogs", ()):
        for scope_logs in resource_logs.get("scopeLogs", ()):
            for record in scope_logs.get("logRecords", ()):
                for key in ("traceId", "spanId"):
                    value = record.get(key)
                    if value:
                        record[key] = _hex_to_base64(value)


def _hex_to_base64(value: str) -> str:
    try:
        raw = bytes.fromhex(value)
    except ValueError as error:
        raise DecodeError(f"invalid hex ID {value!r}") from error
    return base64.b64encode(raw).decode("ascii")


def publish_time_ns(published: datetime) -> int:
    """Nanoseconds since the epoch, keeping the nanoseconds Pub/Sub's datetime subclass carries."""
    nanosecond = getattr(published, "nanosecond", published.microsecond * 1000)
    return int(published.replace(microsecond=0).timestamp()) * 1_000_000_000 + nanosecond
