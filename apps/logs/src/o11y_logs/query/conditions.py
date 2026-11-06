"""Selector matchers, label filters and line filters as row conditions.

Each condition evaluates on a Python row and, where SPQL can express it, also gives a filter
expression. An exact expression needs no Python check; a prefilter narrows the scan and the
row check decides.
"""

import operator
import re
from collections.abc import Callable
from dataclasses import dataclass, field
from typing import Literal

import pyarrow as pa
from spiral import (
    Expression,
    and_,
    call,
    column,
    eq,
    gt,
    gte,
    is_not_null,
    is_null,
    literal,
    lt,
    lte,
    not_,
    not_eq,
    or_,
)

from o11y_logs.logql import (
    LabelFilter,
    LineFilter,
    LogQLError,
    LogQuery,
    Matcher,
    required_literal,
)
from o11y_logs.query.labels import LabelRef, resolve_label

type Pushdown = Literal["exact", "prefilter", "none"]
type Row = dict[str, object]

_INT_LITERALS = {
    (8, True): "i8",
    (16, True): "i16",
    (32, True): "i32",
    (64, True): "i64",
    (8, False): "u8",
    (16, False): "u16",
    (32, False): "u32",
    (64, False): "u64",
}
_COMPARE = {">": gt, ">=": gte, "<": lt, "<=": lte}
_PY_COMPARE: dict[str, Callable[[float, float], bool]] = {
    ">": operator.gt,
    ">=": operator.ge,
    "<": operator.lt,
    "<=": operator.le,
}


@dataclass(frozen=True)
class Condition:
    """A row predicate with its optional SPQL filter and how exactly that filter applies."""

    key: str
    columns: tuple[str, ...]
    expression: Expression | None
    pushdown: Pushdown
    check: Callable[[Row], bool] = field(compare=False, repr=False)

    def matches(self, row: Row) -> bool:
        return self.check(row)


def query_conditions(query: LogQuery, schema: pa.Schema) -> list[Condition]:
    """The conditions of ``query``'s selector, label filters and line filters."""
    conditions = [matcher_condition(m, resolve_label(m.label, schema)) for m in query.matchers]
    for stage in query.stages:
        if isinstance(stage, LabelFilter):
            conditions.append(label_filter_condition(stage, resolve_label(stage.label, schema)))
        elif isinstance(stage, LineFilter):
            conditions.append(line_condition(stage))
    return conditions


def matcher_condition(matcher: Matcher, ref: LabelRef) -> Condition:
    return _label_condition(ref, matcher.op, matcher.value)


def label_filter_condition(stage: LabelFilter, ref: LabelRef) -> Condition:
    return _label_condition(ref, stage.op, stage.value)


def _label_condition(ref: LabelRef, op: str, value: str | float) -> Condition:
    key = f"label:{ref.label}{op}{value!r}"
    columns = (ref.column,)
    if op in ("=~", "!~"):
        return _regex_label(ref, op, str(value), key)
    if op in ("=", "!=", "==") and isinstance(value, str):
        return _string_equality(ref, op, value, key)
    number = _number(value, ref.label)
    negate = op == "!="
    compare = _COMPARE.get(op)
    py_compare = _PY_COMPARE.get(op)

    def check(row: Row) -> bool:
        actual = _as_float(ref.value(row))
        if actual is None:
            return negate
        if py_compare is None:
            return (actual == number) != negate
        return py_compare(actual, number)

    target = _int_literal(ref, number)
    if target is None:
        return Condition(key, columns, None, "none", check)
    if compare is not None:
        return Condition(key, columns, compare(ref.expression(), target), "exact", check)
    if negate:
        expression = or_(is_null(ref.expression()), not_eq(ref.expression(), target))
    else:
        expression = eq(ref.expression(), target)
    return Condition(key, columns, expression, "exact", check)


def _string_equality(ref: LabelRef, op: str, value: str, key: str) -> Condition:
    if ref.lowercase:
        value = value.lower()
    negate = op == "!="
    if pa.types.is_integer(ref.type):
        try:
            return _label_condition(ref, op, float(value))
        except ValueError:
            raise LogQLError(f"label {ref.label!r} is numeric; got {value!r}") from None

    def check(row: Row) -> bool:
        return ((ref.value(row) or "") == value) != negate

    target = literal(value)
    if value == "":
        empty = or_(is_null(ref.expression()), eq(ref.expression(), target))
        nonempty = and_(is_not_null(ref.expression()), not_eq(ref.expression(), target))
        expression = nonempty if negate else empty
    elif negate:
        expression = or_(is_null(ref.expression()), not_eq(ref.expression(), target))
    else:
        expression = eq(ref.expression(), target)
    return Condition(key, (ref.column,), expression, "exact", check)


def _regex_label(ref: LabelRef, op: str, pattern: str, key: str) -> Condition:
    compiled = _compile(pattern)
    negate = op == "!~"

    def check(row: Row) -> bool:
        value = ref.value(row)
        return (compiled.fullmatch("" if value is None else str(value)) is not None) != negate

    prefix = None if negate else required_literal(pattern)
    if prefix is None or not pa.types.is_string(ref.type):
        return Condition(key, (ref.column,), None, "none", check)
    expression = call("spql.str.contains", ref.expression(), literal(prefix))
    return Condition(key, (ref.column,), expression, "prefilter", check)


def line_condition(stage: LineFilter) -> Condition:
    key = f"line:{stage.op}{stage.value!r}"
    body = column("body")
    needle = stage.value
    if stage.op in ("|=", "!="):
        negate = stage.op == "!="

        def contains(row: Row) -> bool:
            return (needle in str(row.get("body") or "")) != negate

        found = call("spql.str.contains", body, literal(needle))
        expression = or_(is_null(body), not_(found)) if negate else found
        return Condition(key, ("body",), expression, "exact", contains)

    compiled = _compile(needle)
    negate = stage.op == "!~"

    def search(row: Row) -> bool:
        return (compiled.search(str(row.get("body") or "")) is not None) != negate

    prefix = None if negate else required_literal(needle)
    if prefix is None:
        return Condition(key, ("body",), None, "none", search)
    expression = call("spql.str.contains", body, literal(prefix))
    return Condition(key, ("body",), expression, "prefilter", search)


def combined_filter(conditions: list[Condition]) -> Expression | None:
    """The conjunction of the conditions' filter expressions."""
    expressions = [c.expression for c in conditions if c.expression is not None]
    if not expressions:
        return None
    result = expressions[0]
    for expression in expressions[1:]:
        result = and_(result, expression)
    return result


def residual(conditions: list[Condition]) -> list[Condition]:
    """The conditions the scan filter does not decide exactly."""
    return [c for c in conditions if c.pushdown != "exact"]


def _compile(pattern: str) -> re.Pattern[str]:
    try:
        return re.compile(pattern)
    except re.error as error:
        raise LogQLError(f"invalid regular expression {pattern!r}: {error}") from None


def _number(value: str | float, label: str) -> float:
    if isinstance(value, float):
        return value
    raise LogQLError(f"label filter on {label!r} needs a number")


def _as_float(value: object) -> float | None:
    if value is None:
        return None
    try:
        return float(value)  # type: ignore[arg-type]
    except (TypeError, ValueError):
        return None


def _int_literal(ref: LabelRef, number: float) -> Expression | None:
    if not pa.types.is_integer(ref.type) or not number.is_integer():
        return None
    name = _INT_LITERALS[(ref.type.bit_width, pa.types.is_signed_integer(ref.type))]
    try:
        return literal(int(number), name)
    except ValueError:
        return None
