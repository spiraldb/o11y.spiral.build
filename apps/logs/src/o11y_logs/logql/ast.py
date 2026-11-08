"""Typed syntax tree of the supported LogQL subset."""

from dataclasses import dataclass
from typing import Literal

type MatchOp = Literal["=", "!=", "=~", "!~"]
type LineOp = Literal["|=", "!=", "|~", "!~"]
type LabelOp = Literal["=", "!=", "=~", "!~", "==", ">", ">=", "<", "<="]
type RangeFunction = Literal["count_over_time", "rate"]
type ParserName = Literal["json"]


@dataclass(frozen=True)
class Matcher:
    """A stream selector matcher, ``label op "value"``."""

    label: str
    op: MatchOp
    value: str


@dataclass(frozen=True)
class LineFilter:
    """A line filter on the log line, ``|= "s"``, ``!= "s"``, ``|~ "re"`` or ``!~ "re"``."""

    op: LineOp
    value: str


@dataclass(frozen=True)
class LabelFilter:
    """A label filter stage, ``| label op value``; numeric values compare numerically."""

    label: str
    op: LabelOp
    value: str | int | float


@dataclass(frozen=True)
class ParserStage:
    """Named top-level JSON members, ``| json label="key", other="key"``."""

    name: ParserName
    fields: tuple[tuple[str, str], ...]


type Stage = LineFilter | LabelFilter | ParserStage


@dataclass(frozen=True)
class LogQuery:
    """A stream selector and its pipeline."""

    matchers: tuple[Matcher, ...]
    stages: tuple[Stage, ...] = ()


@dataclass(frozen=True)
class MetricQuery:
    """``function(query[range])``, optionally summed.

    ``grouping`` is ``None`` without an outer ``sum``: one series per stream. ``sum(...)`` is
    ``()``, and ``sum by (a, b) (...)`` is ``("a", "b")``.
    """

    function: RangeFunction
    query: LogQuery
    range_ns: int
    grouping: tuple[str, ...] | None = None


type Query = LogQuery | MetricQuery
