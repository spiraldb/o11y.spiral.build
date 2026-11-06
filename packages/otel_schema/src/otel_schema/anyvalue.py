"""Conversions from OTLP ``AnyValue`` to JSON-native Python values and to strings."""

import base64
import json
from collections.abc import Iterable
from typing import Any

from opentelemetry.proto.common.v1.common_pb2 import AnyValue, KeyValue

type JsonValue = bool | int | float | str | list[JsonValue] | dict[str, JsonValue] | None


def to_json_value(value: AnyValue) -> JsonValue:
    """Convert an ``AnyValue`` to a JSON-native value; bytes become base64 strings."""
    match value.WhichOneof("value"):
        case "string_value":
            return value.string_value
        case "bool_value":
            return value.bool_value
        case "int_value":
            return value.int_value
        case "double_value":
            return value.double_value
        case "bytes_value":
            return base64.b64encode(value.bytes_value).decode("ascii")
        case "array_value":
            return [to_json_value(v) for v in value.array_value.values]
        case "kvlist_value":
            return attributes_to_dict(value.kvlist_value.values)
        case _:
            return None


def to_string(value: AnyValue) -> str | None:
    """Convert an ``AnyValue`` to a string column value.

    Strings are returned as-is, bytes as base64, and every other kind as its JSON encoding.
    An empty ``AnyValue`` is null.
    """
    kind = value.WhichOneof("value")
    if kind is None:
        return None
    native = to_json_value(value)
    if kind in ("string_value", "bytes_value"):
        return native  # type: ignore[return-value]
    return dumps(native)


def attributes_to_dict(attributes: Iterable[KeyValue]) -> dict[str, JsonValue]:
    """Convert repeated ``KeyValue`` attributes to a JSON-native dict; later keys win."""
    return {kv.key: to_json_value(kv.value) for kv in attributes}


def dumps(value: Any) -> str:
    """Encode a JSON-native value compactly, keeping non-ASCII characters."""
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))
