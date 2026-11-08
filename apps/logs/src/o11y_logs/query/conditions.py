"""Compile the supported LogQL pipeline to exact SPQL expressions."""

import math
from dataclasses import dataclass
from functools import cache

import pyarrow as pa
from spiral import (
    Client,
    Expression,
    SpiralError,
    and_,
    call,
    case_when,
    cast,
    column,
    eq,
    gte,
    is_not_null,
    is_null,
    literal,
    lte,
    not_,
    not_eq,
    or_,
)

from o11y_logs.logql import LabelFilter, LineFilter, LogQLError, LogQuery, ParserStage
from o11y_logs.query.labels import LabelRef, resolve_label


@cache
def expression_client() -> Client:
    """The local, credential-free SPQL binder/evaluator shared by queries and live tail."""
    return Client._without_control_plane()


@dataclass(frozen=True)
class QueryPipeline:
    """An exact scan filter and the labels introduced by ordered extraction stages."""

    filter: Expression | None
    extracted: tuple[LabelRef, ...]

    def resolve(self, label: str, schema: pa.Schema) -> LabelRef:
        for ref in self.extracted:
            if ref.label == label:
                return ref
        return resolve_label(label, schema)


def query_pipeline(query: LogQuery, schema: pa.Schema) -> QueryPipeline:
    """Resolve each filter against the labels available at its position in the pipeline."""
    conditions = [
        label_condition(resolve_label(m.label, schema), m.op, m.value) for m in query.matchers
    ]
    extracted: dict[str, LabelRef] = {}
    for stage in query.stages:
        if isinstance(stage, LabelFilter):
            ref = extracted.get(stage.label)
            if ref is None:
                ref = resolve_label(stage.label, schema)
            conditions.append(label_condition(ref, stage.op, stage.value))
        elif isinstance(stage, LineFilter):
            conditions.append(line_condition(stage))
        elif isinstance(stage, ParserStage):
            for name, key in stage.fields:
                while name in schema.names or name in ("level", "detected_level"):
                    name += "_extracted"
                if name not in extracted:
                    source = call("spql.json.get", column("body"), literal(key), literal("coerce"))
                    extracted[name] = LabelRef(name, name, pa.string(), source=source)
    predicate = None
    for condition in conditions:
        predicate = condition if predicate is None else and_(predicate, condition)
    pipeline = QueryPipeline(predicate, tuple(extracted.values()))
    expressions = [predicate if predicate is not None else literal(True)]
    expressions.extend(ref.expression() for ref in pipeline.extracted)
    try:
        expression_client().bind({f"expr{i}": expr for i, expr in enumerate(expressions)}, schema)
    except SpiralError as error:
        raise LogQLError(f"invalid query expression: {error}") from error
    return pipeline


def string_value(value: Expression) -> Expression:
    """Missing labels and absent bodies match as empty strings."""
    return cast(case_when([(is_null(value), literal(""))], value), "utf8")


def label_condition(ref: LabelRef, op: str, value: str | int | float) -> Expression:
    if op in ("=~", "!~"):
        if not pa.types.is_string(ref.type):
            raise LogQLError(f"regex filters require a string label; {ref.label!r} is numeric")
        found = call("spql.str.matches", string_value(ref.expression()), literal(str(value)))
        return not_(found) if op == "!~" else found
    if isinstance(value, str) and pa.types.is_string(ref.type):
        if ref.lowercase:
            value = value.lower()
        actual = string_value(ref.expression())
        return not_eq(actual, literal(value)) if op == "!=" else eq(actual, literal(value))
    if not pa.types.is_integer(ref.type):
        raise LogQLError(f"numeric filters require an integer column; {ref.label!r} is text")
    if isinstance(value, str):
        try:
            value = int(value)
        except ValueError:
            try:
                value = float(value)
            except ValueError:
                raise LogQLError(f"label {ref.label!r} is numeric; got {value!r}") from None
    if isinstance(value, float) and not math.isfinite(value):
        raise LogQLError("numeric filter must be finite")
    return integer_condition(ref, op, value)


def integer_condition(ref: LabelRef, op: str, value: int | float) -> Expression:
    """Compare without rounding the column to float or constructing out-of-range literals."""
    signed = pa.types.is_signed_integer(ref.type)
    bits = ref.type.bit_width
    minimum = -(1 << (bits - 1)) if signed else 0
    maximum = (1 << (bits - int(signed))) - 1
    dtype = f"{'i' if signed else 'u'}{bits}"
    actual = ref.expression()
    if op in ("=", "==", "!="):
        if not minimum <= value <= maximum or value != math.floor(value):
            return literal(op == "!=")
        target = literal(int(value), dtype)
        if op == "!=":
            return or_(is_null(actual), not_eq(actual, target))
        return eq(actual, target)
    if op in (">", ">="):
        lower = math.floor(value) + 1 if op == ">" else math.ceil(value)
        if lower <= minimum:
            return is_not_null(actual)
        if lower > maximum:
            return literal(False)
        return gte(actual, literal(lower, dtype))
    upper = math.ceil(value) - 1 if op == "<" else math.floor(value)
    if upper >= maximum:
        return is_not_null(actual)
    if upper < minimum:
        return literal(False)
    return lte(actual, literal(upper, dtype))


def line_condition(stage: LineFilter) -> Expression:
    body = string_value(column("body"))
    if stage.op in ("|=", "!="):
        found = call("spql.str.contains", body, literal(stage.value))
    else:
        # LogQL line regexes search across newlines; label regexes keep their own flags.
        pattern = f"(?s:{stage.value})"
        found = call("spql.str.contains", body, literal(pattern), literal(True))
    return not_(found) if stage.op in ("!=", "!~") else found
