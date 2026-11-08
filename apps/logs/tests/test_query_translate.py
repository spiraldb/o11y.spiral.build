from spiral import Client

from o11y_logs.logql import parse
from o11y_logs.query.translate import BUCKET, plan_label_values, plan_log_query, plan_metric_query
from otel_schema import logs_schema

SCHEMA = logs_schema(["http.route"])
START, END = 1_000, 2_000


def log_plan(text, limit=10, descending=True):
    return plan_log_query(parse(text), SCHEMA, START, END, limit, descending)


def test_cache_key_changes_with_filters_and_extracted_output():
    assert log_plan('{service_name="a"}').cache_key() == log_plan('{service_name="a"}').cache_key()
    assert log_plan('{service_name="a"}').cache_key() != log_plan('{service_name="b"}').cache_key()
    assert (
        log_plan('{} | json a="status"').cache_key() != log_plan('{} | json b="status"').cache_key()
    )


def test_plans_bind_against_the_day_table_schema():
    client = Client._without_control_plane()
    query = parse(
        '{service_name="a", k8s_namespace!="b", attr_http_route=~"/x.*"} |= "e" != "f" '
        '| detected_level="error" | severity_number>=9 | json status="status" | status!="200"'
    )
    log = plan_log_query(query, SCHEMA, START, END, 10, True)
    metric = plan_metric_query(
        parse('sum by (status, level) (rate({} | json status="status" |~ "x+y" [5m]))'),
        SCHEMA,
        START,
        END,
        10**9,
    )
    values = plan_label_values("detected_level", SCHEMA, START, END, None)
    outputs = {"log": log.filter, "metric": metric.filter, "values": values.filter}
    outputs |= dict(metric.projection)
    schema = client.bind(outputs, SCHEMA)
    assert str(schema.field(BUCKET).type) == "timestamp[ns, tz=UTC]"
    assert log.top_k.k == 10
    assert metric.aggregate is not None
