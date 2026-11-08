import pytest

from o11y_logs.logql import (
    LabelFilter,
    LineFilter,
    LogQLSyntaxError,
    LogQuery,
    Matcher,
    MetricQuery,
    ParserStage,
    parse,
    parse_log_query,
)


def test_selector_matchers():
    query = parse('{a="b", c!="d", e=~"x.*", f!~`y\\d`}')
    assert query == LogQuery(
        (
            Matcher("a", "=", "b"),
            Matcher("c", "!=", "d"),
            Matcher("e", "=~", "x.*"),
            Matcher("f", "!~", "y\\d"),
        )
    )


def test_empty_selector():
    assert parse("{}") == LogQuery(())


def test_pipeline_stages():
    query = parse(
        '{a="b"} |= "s" != "t" |~ "r+" !~ "q" | json status="status", method="method" '
        '| k="v" | n>=5 | m!=2 | x=~"z"'
    )
    assert isinstance(query, LogQuery)
    assert query.stages == (
        LineFilter("|=", "s"),
        LineFilter("!=", "t"),
        LineFilter("|~", "r+"),
        LineFilter("!~", "q"),
        ParserStage("json", (("status", "status"), ("method", "method"))),
        LabelFilter("k", "=", "v"),
        LabelFilter("n", ">=", 5.0),
        LabelFilter("m", "!=", 2.0),
        LabelFilter("x", "=~", "z"),
    )


def test_json_followed_by_line_filter():
    query = parse('{a="b"} | json status="status" != "x"')
    assert isinstance(query, LogQuery)
    assert query.stages == (ParserStage("json", (("status", "status"),)), LineFilter("!=", "x"))


def test_string_escapes():
    query = parse('{a="q\\"\\\\\\n\\u00e9"}')
    assert isinstance(query, LogQuery)
    assert query.matchers[0].value == 'q"\\\né'


@pytest.mark.parametrize(
    ("text", "function", "range_ns", "grouping"),
    [
        ('count_over_time({a="b"}[5m])', "count_over_time", 300 * 10**9, None),
        ('rate({a="b"} |= "x" [1h30m])', "rate", 5400 * 10**9, None),
        ('sum(count_over_time({a="b"}[30s]))', "count_over_time", 30 * 10**9, ()),
        ('sum by (a, b) (rate({a="b"}[1m]))', "rate", 60 * 10**9, ("a", "b")),
        ('sum(rate({a="b"}[1m])) by (c)', "rate", 60 * 10**9, ("c",)),
    ],
)
def test_metric_queries(text, function, range_ns, grouping):
    query = parse(text)
    assert isinstance(query, MetricQuery)
    assert (query.function, query.range_ns, query.grouping) == (function, range_ns, grouping)
    assert query.query.matchers == (Matcher("a", "=", "b"),)


@pytest.mark.parametrize(
    ("text", "position"),
    [
        ('{a="b"', 6),
        ('{a~"b"}', 2),
        ('{a="b"} | line_format "x"', 10),
        ('{a="b"} | k>"v"', 12),
        ('{a="b"} | k=~5', 13),
        ('avg_over_time({a="b"}[5m])', 0),
        ('count_over_time({a="b"}[5x])', 23),
        ('sum without (a) (rate({a="b"}[1m]))', 4),
        ('{a="b"} extra', 8),
        ('{a="unterminated}', 3),
        ('{a="\\q"}', 4),
    ],
)
def test_syntax_errors_carry_positions(text, position):
    with pytest.raises(LogQLSyntaxError) as raised:
        parse(text)
    assert raised.value.position == position
    assert f"at position {position}" in str(raised.value)


def test_parse_log_query_rejects_metric_queries():
    with pytest.raises(LogQLSyntaxError, match="log query"):
        parse_log_query('rate({a="b"}[1m])')
