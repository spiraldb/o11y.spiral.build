"""Recursive-descent parser for the LogQL subset in DESIGN.md."""

import re
from typing import cast

from o11y_logs.logql.ast import (
    LabelFilter,
    LabelOp,
    LineFilter,
    LineOp,
    LogQuery,
    Matcher,
    MatchOp,
    MetricQuery,
    ParserStage,
    Query,
    RangeFunction,
    Stage,
)
from o11y_logs.logql.duration import parse_duration_ns
from o11y_logs.logql.errors import LogQLSyntaxError
from o11y_logs.logql.lexer import Token, tokenize

_MATCH_OPS = ("=", "!=", "=~", "!~")
_LINE_OPS = ("|=", "!=", "|~", "!~")
_LABEL_OPS = ("=", "!=", "=~", "!~", "==", ">", ">=", "<", "<=")
_NUMERIC_ONLY_OPS = (">", ">=", "<", "<=", "==")
_STRING_ONLY_OPS = ("=~", "!~")
_RANGE_FUNCTIONS = ("count_over_time", "rate")
_JSON_KEY = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")


def parse(text: str) -> Query:
    """Parse a LogQL log or metric query, raising ``LogQLSyntaxError`` on anything else."""
    parser = _Parser(tokenize(text))
    query = parser.query()
    parser.expect_end()
    return query


def parse_log_query(text: str) -> LogQuery:
    """Parse a LogQL log query (a selector and pipeline), rejecting metric queries."""
    query = parse(text)
    if not isinstance(query, LogQuery):
        raise LogQLSyntaxError("expected a log query, got a metric query", 0)
    return query


class _Parser:
    def __init__(self, tokens: list[Token]) -> None:
        self._tokens = tokens
        self._index = 0

    @property
    def _token(self) -> Token:
        return self._tokens[self._index]

    def _advance(self) -> Token:
        token = self._token
        self._index += 1
        return token

    def _is(self, kind: str, text: str | None = None) -> bool:
        token = self._token
        return token.kind == kind and (text is None or token.text == text)

    def _expect(self, kind: str, text: str | None = None) -> Token:
        if not self._is(kind, text):
            raise self._error(f"expected {text or kind}")
        return self._advance()

    def _error(self, message: str) -> LogQLSyntaxError:
        token = self._token
        found = "end of query" if token.kind == "end" else repr(token.text)
        return LogQLSyntaxError(f"{message}, found {found}", token.position)

    def expect_end(self) -> None:
        if not self._is("end"):
            raise self._error("unexpected input after query")

    def query(self) -> Query:
        if self._is("punct", "{"):
            return self.log_query()
        if self._is("ident", "sum"):
            return self._sum()
        if self._is("ident") and self._token.text in _RANGE_FUNCTIONS:
            return self._range_aggregation(None)
        raise self._error(
            "expected a stream selector '{', sum, count_over_time or rate; "
            "other LogQL forms are not supported"
        )

    def _sum(self) -> MetricQuery:
        self._advance()
        grouping = self._grouping() if self._is("ident") else None
        self._expect("punct", "(")
        inner = self._range_aggregation(())
        self._expect("punct", ")")
        if self._is("ident"):
            if grouping is not None:
                raise self._error("grouping given twice")
            grouping = self._grouping()
        return MetricQuery(inner.function, inner.query, inner.range_ns, grouping or ())

    def _grouping(self) -> tuple[str, ...]:
        if not self._is("ident", "by"):
            raise self._error("expected 'by'; 'without' is not supported")
        self._advance()
        self._expect("punct", "(")
        labels: list[str] = []
        while not self._is("punct", ")"):
            labels.append(self._expect("ident").text)
            if not self._is("punct", ","):
                break
            self._advance()
        self._expect("punct", ")")
        return tuple(labels)

    def _range_aggregation(self, grouping: tuple[str, ...] | None) -> MetricQuery:
        if not (self._is("ident") and self._token.text in _RANGE_FUNCTIONS):
            raise self._error("expected count_over_time or rate")
        function = cast(RangeFunction, self._advance().text)
        self._expect("punct", "(")
        query = self.log_query()
        token = self._expect("duration")
        range_ns = parse_duration_ns(token.text)
        if not range_ns:
            raise LogQLSyntaxError(f"invalid range duration {token.text!r}", token.position)
        self._expect("punct", ")")
        return MetricQuery(function, query, range_ns, grouping)

    def log_query(self) -> LogQuery:
        matchers = self._selector()
        stages: list[Stage] = []
        while True:
            stage = self._stage()
            if stage is None:
                return LogQuery(matchers, tuple(stages))
            stages.append(stage)

    def _selector(self) -> tuple[Matcher, ...]:
        self._expect("punct", "{")
        matchers: list[Matcher] = []
        while not self._is("punct", "}"):
            label = self._expect("ident").text
            op = self._operator(_MATCH_OPS)
            value = self._expect("string").text
            matchers.append(Matcher(label, cast(MatchOp, op), value))
            if not self._is("punct", ","):
                break
            self._advance()
        self._expect("punct", "}")
        return tuple(matchers)

    def _operator(self, allowed: tuple[str, ...]) -> str:
        if not (self._is("op") and self._token.text in allowed):
            raise self._error(f"expected one of {', '.join(allowed)}")
        return self._advance().text

    def _stage(self) -> Stage | None:
        if self._is("op") and self._token.text in _LINE_OPS:
            op = self._advance().text
            return LineFilter(cast(LineOp, op), self._expect("string").text)
        if not self._is("op", "|"):
            return None
        self._advance()
        name = self._expect("ident")
        if name.text == "json":
            return self._json_stage()
        if name.text == "logfmt":
            raise LogQLSyntaxError("logfmt parsing is not supported", name.position)
        if not self._is("op"):
            raise LogQLSyntaxError(
                f"unsupported pipeline stage {name.text!r}; supported: named json extraction "
                "and label filters",
                name.position,
            )
        return self._label_filter(name.text)

    def _json_stage(self) -> ParserStage:
        if not self._is("ident"):
            raise self._error('json requires named extraction, for example json status="status"')
        fields: list[tuple[str, str]] = []
        while True:
            name = self._expect("ident").text
            self._expect("op", "=")
            key = self._expect("string")
            if _JSON_KEY.fullmatch(key.text) is None:
                raise LogQLSyntaxError(
                    "json extraction supports top-level identifier keys only", key.position
                )
            fields.append((name, key.text))
            if not self._is("punct", ","):
                return ParserStage("json", tuple(fields))
            self._advance()

    def _label_filter(self, label: str) -> LabelFilter:
        op_token = self._token
        op = self._operator(_LABEL_OPS)
        value_token = self._token
        if self._is("string"):
            if op in _NUMERIC_ONLY_OPS:
                raise LogQLSyntaxError(f"operator {op} needs a number", value_token.position)
            value: str | int | float = self._advance().text
        elif self._is("number"):
            if op in _STRING_ONLY_OPS:
                raise LogQLSyntaxError(f"operator {op} needs a string", value_token.position)
            text = self._advance().text
            try:
                value = float(text) if any(c in text for c in ".eE") else int(text)
            except ValueError:
                raise LogQLSyntaxError(
                    "numeric literal is out of range", value_token.position
                ) from None
        else:
            raise self._error("expected a string or number")
        if op == "==" and isinstance(value, str):
            raise LogQLSyntaxError("operator == needs a number", op_token.position)
        return LabelFilter(label, cast(LabelOp, op), value)
