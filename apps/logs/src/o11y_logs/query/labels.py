"""Loki labels as day-table columns."""

from dataclasses import dataclass

import pyarrow as pa
from spiral import Expression, call, column

from o11y_logs.logql import LogQLError
from otel_schema import RESOURCE_COLUMNS

DETECTED_LEVEL = "detected_level"
STREAM_COLUMNS: tuple[str, ...] = ("service_name", "severity_text")
_LEVEL_ALIASES = frozenset({DETECTED_LEVEL, "level"})
_LABEL_COLUMNS = frozenset(column.name for column in RESOURCE_COLUMNS) | {"severity_text"}
_NOT_LABELS = frozenset({"body", "ts", "observed_ts"})


@dataclass(frozen=True)
class LabelRef:
    """A label resolved to its column; level aliases compare the lowercased severity text."""

    label: str
    column: str
    type: pa.DataType
    lowercase: bool = False

    def expression(self) -> Expression:
        value = column(self.column)
        return call("spql.str.lower", value) if self.lowercase else value

    def value(self, row: dict[str, object]) -> object:
        value = row.get(self.column)
        if self.lowercase and isinstance(value, str):
            return value.lower()
        return value


def label_names(schema: pa.Schema) -> list[str]:
    """The labels a day table offers: resource columns, severity, promoted attributes."""
    names = [name for name in schema.names if name in _LABEL_COLUMNS or name.startswith("attr_")]
    return [*names, DETECTED_LEVEL]


def resolve_label(label: str, schema: pa.Schema) -> LabelRef:
    """Resolve ``label`` against ``schema``, raising ``LogQLError`` for unknown labels."""
    if label in _LEVEL_ALIASES:
        return LabelRef(label, "severity_text", pa.string(), lowercase=True)
    if label in schema.names and label not in _NOT_LABELS:
        field = schema.field(label)
        if pa.types.is_string(field.type) or pa.types.is_integer(field.type):
            return LabelRef(label, label, field.type)
    raise UnknownLabel(label, schema)


class UnknownLabel(LogQLError):
    def __init__(self, label: str, schema: pa.Schema) -> None:
        super().__init__(f"unknown label {label!r}; valid labels: {', '.join(label_names(schema))}")
        self.label = label
