import pytest
from spiral import (
    Aggregate,
    Client,
    SortKey,
    TopK,
    agg,
    and_,
    call,
    column,
    eq,
    gte,
    is_null,
    literal,
    not_eq,
    or_,
)

from o11y_logs.logql import LogQLError, parse
from o11y_logs.query.labels import UnknownLabel
from o11y_logs.query.translate import (
    BUCKET,
    plan_label_values,
    plan_log_query,
    plan_metric_query,
    time_filter,
)
from otel_schema import logs_schema

SCHEMA = logs_schema(["http.route"])
START, END = 1_000, 2_000


def log_plan(text, limit=10, descending=True):
    return plan_log_query(parse(text), SCHEMA, START, END, limit, descending)


def contains(expression, needle):
    return call("spql.str.contains", expression, literal(needle))


def test_equality_and_line_filter_push_down_exactly():
    plan = log_plan('{service_name="api"} |= "timeout"')
    expected = and_(eq(column("service_name"), literal("api")), contains(column("body"), "timeout"))
    assert plan.filter == and_(time_filter(START, END), expected)
    assert plan.residual == ()
    assert plan.top_k == TopK(10, [SortKey("ts", True)])
    assert plan.columns == ("ts", "body", "service_name", "severity_text")


def test_inequality_keeps_rows_without_the_label():
    plan = log_plan('{k8s_namespace!="kube-system"}', descending=False)
    namespace = column("k8s_namespace")
    assert plan.filter == and_(
        time_filter(START, END), or_(is_null(namespace), not_eq(namespace, literal("kube-system")))
    )
    assert plan.top_k == TopK(10, [SortKey("ts", False)])


def test_regex_prefilters_and_overfetches():
    plan = log_plan('{attr_http_route=~"/users/.*"} |~ "took [0-9]+ms"')
    assert plan.filter == and_(
        time_filter(START, END),
        and_(contains(column("attr_http_route"), "/users/"), contains(column("body"), "took ")),
    )
    assert [c.pushdown for c in plan.residual] == ["prefilter", "prefilter"]
    assert plan.top_k.k == 40
    assert "attr_http_route" in plan.columns


def test_regex_without_literal_has_no_prefilter():
    plan = log_plan('{service_name="api"} !~ "debug|trace"')
    assert plan.filter == and_(time_filter(START, END), eq(column("service_name"), literal("api")))
    assert [c.pushdown for c in plan.residual] == ["none"]


def test_level_aliases_compare_lowercased_severity():
    plan = log_plan('{service_name="api"} | detected_level="ERROR"')
    lowered = call("spql.str.lower", column("severity_text"))
    assert plan.filter == and_(
        time_filter(START, END),
        and_(eq(column("service_name"), literal("api")), eq(lowered, literal("error"))),
    )


def test_numeric_filters_use_the_column_type_or_fall_back_to_python():
    plan = log_plan('{service_name="api"} | severity_number>=17 | attr_http_route>3')
    assert plan.filter == and_(
        time_filter(START, END),
        and_(
            eq(column("service_name"), literal("api")),
            gte(column("severity_number"), literal(17, "i32")),
        ),
    )
    assert [c.pushdown for c in plan.residual] == ["none"]


def test_unknown_label_lists_valid_labels():
    with pytest.raises(UnknownLabel, match="valid labels: severity_text, service_name") as raised:
        log_plan('{nope="x"}')
    assert "attr_http_route" in str(raised.value)
    assert "detected_level" in str(raised.value)


def test_invalid_regex_is_a_query_error():
    with pytest.raises(LogQLError, match="invalid regular expression"):
        log_plan('{service_name=~"("}')


def test_metric_query_groups_by_bucket_and_labels():
    query = parse('sum by (service_name, level) (count_over_time({k8s_namespace="prod"}[1m]))')
    plan = plan_metric_query(query, SCHEMA, START, END, 60 * 10**9)
    assert dict(plan.projection) == {
        BUCKET: call("spql.dt.floor", column("ts"), literal("60000000000ns")),
        "__group0": column("service_name"),
        "__group1": call("spql.str.lower", column("severity_text")),
    }
    assert plan.aggregate == Aggregate(
        (BUCKET, "__group0", "__group1"), {"count": agg.count()}, max_groups=100_000
    )
    assert plan.labels == ("service_name", "level")


def test_unsummed_metric_groups_by_stream_labels():
    plan = plan_metric_query(parse('rate({k8s_pod="p"}[1m])'), SCHEMA, START, END, None)
    assert plan.labels == ("k8s_pod", "service_name", "severity_text")
    assert BUCKET not in dict(plan.projection)


def test_regex_metric_counts_rows_in_python():
    query = parse('count_over_time({service_name="api"} |~ "a.c" [1m])')
    plan = plan_metric_query(query, SCHEMA, START, END, 60 * 10**9)
    assert plan.aggregate is None
    assert dict(plan.projection)["body"] == column("body")


def test_cache_key_changes_with_the_plan():
    assert log_plan('{service_name="a"}').cache_key() == log_plan('{service_name="a"}').cache_key()
    assert log_plan('{service_name="a"}').cache_key() != log_plan('{service_name="b"}').cache_key()


def test_plans_bind_against_the_day_table_schema():
    client = Client._without_control_plane()
    queries = [
        '{service_name="a", k8s_namespace!="b", attr_http_route=~"/x.*"} |= "e" != "f" '
        '| detected_level="error" | severity_number>=9',
        'sum by (level) (rate({service_name=""} |~ "x+y" [5m]))',
    ]
    log = log_plan(queries[0])
    metric = plan_metric_query(parse(queries[1]), SCHEMA, START, END, 10**9)
    values = plan_label_values("detected_level", SCHEMA, START, END, None)
    outputs = {"log": log.filter, "metric": metric.filter, "values": values.filter}
    outputs |= {name: expression for name, expression in metric.projection}
    schema = client.bind(outputs, SCHEMA)
    assert str(schema.field(BUCKET).type) == "timestamp[ns, tz=UTC]"
