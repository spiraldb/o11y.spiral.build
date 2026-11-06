import pytest
from fastapi.testclient import TestClient

from o11y_logs.logql import LogQuery, MetricQuery
from o11y_logs.query.config import Settings
from o11y_logs.query.engine import Stream
from o11y_logs.query.loki import create_app
from o11y_logs.query.params import BadParameter, parse_step_ns, parse_time_ns
from o11y_logs.query.series import Series

NS = 1_000_000_000
TOKEN = "secret"
AUTH = {"Authorization": f"Bearer {TOKEN}", "X-Scope-OrgID": "tenant"}


class FakeEngine:
    def __init__(self):
        self.calls = []

    def logs(self, query, start_ns, end_ns, limit, direction):
        self.calls.append(("logs", query, start_ns, end_ns, limit, direction))
        return [Stream({"service_name": "api"}, [(1_700_000_000_123_456_789, "hello")])]

    def metric_range(self, query, start_ns, end_ns, step_ns):
        self.calls.append(("range", query, start_ns, end_ns, step_ns))
        return [
            Series({"service_name": "api"}, [(1_700_000_000 * NS, 3.0), (1_700_000_060 * NS, 0.5)])
        ]

    def metric_instant(self, query, time_ns):
        self.calls.append(("instant", query, time_ns))
        return [Series({}, [(time_ns, 2.0)])]

    def label_names(self, start_ns, end_ns):
        return ["detected_level", "service_name"]

    def label_values(self, label, start_ns, end_ns, query=None):
        self.calls.append(("values", label, query))
        return ["api", "web"]

    def series(self, queries, start_ns, end_ns):
        self.calls.append(("series", queries))
        return [{"service_name": "api", "severity_text": "INFO"}]


@pytest.fixture
def engine():
    return FakeEngine()


@pytest.fixture
def client(engine):
    app = create_app(Settings(query_token=TOKEN), engine_factory=lambda _: engine, tail=False)
    return TestClient(app, raise_server_exceptions=False)


def test_log_query_returns_streams_with_string_timestamps(client, engine):
    response = client.get(
        "/loki/api/v1/query_range",
        params={
            "query": '{service_name="api"}',
            "start": "1700000000",
            "end": "1700000600",
            "limit": "50",
            "direction": "forward",
        },
        headers=AUTH,
    )
    assert response.status_code == 200
    assert response.json() == {
        "status": "success",
        "data": {
            "resultType": "streams",
            "result": [
                {"stream": {"service_name": "api"}, "values": [["1700000000123456789", "hello"]]}
            ],
            "stats": {},
        },
    }
    _, query, start, end, limit, direction = engine.calls[0]
    assert isinstance(query, LogQuery)
    assert (start, end, limit, direction) == (1_700_000_000 * NS, 1_700_000_600 * NS, 50, "forward")


def test_metric_query_returns_a_matrix(client, engine):
    response = client.get(
        "/loki/api/v1/query_range",
        params={
            "query": 'sum(rate({service_name="api"}[1m]))',
            "start": "1700000000.5",
            "end": "2023-11-14T22:23:20Z",
            "step": "60s",
        },
        headers=AUTH,
    )
    assert response.json()["data"] == {
        "resultType": "matrix",
        "result": [
            {"metric": {"service_name": "api"}, "values": [[1700000000, "3"], [1700000060, "0.5"]]}
        ],
        "stats": {},
    }
    _, query, start, end, step = engine.calls[0]
    assert isinstance(query, MetricQuery)
    assert (start, end, step) == (1_700_000_000_500_000_000, 1_700_000_600 * NS, 60 * NS)


def test_instant_metric_query_returns_a_vector(client):
    response = client.get(
        "/loki/api/v1/query",
        params={"query": 'count_over_time({service_name="api"}[5m])', "time": "1700000000"},
        headers=AUTH,
    )
    assert response.json()["data"]["result"] == [{"metric": {}, "value": [1700000000, "2"]}]


def test_labels_values_series_and_stats(client, engine):
    assert client.get("/loki/api/v1/labels", headers=AUTH).json() == {
        "status": "success",
        "data": ["detected_level", "service_name"],
    }
    values = client.get(
        "/loki/api/v1/label/service_name/values", params={"query": '{k8s_pod="p"}'}, headers=AUTH
    )
    assert values.json()["data"] == ["api", "web"]
    assert isinstance(engine.calls[-1][2], LogQuery)
    series = client.get(
        "/loki/api/v1/series", params={"match[]": '{service_name="api"}'}, headers=AUTH
    )
    assert series.json()["data"] == [{"service_name": "api", "severity_text": "INFO"}]
    stats = client.get("/loki/api/v1/index/stats", params={"query": "{}"}, headers=AUTH)
    assert stats.json() == {"streams": 0, "chunks": 0, "bytes": 0, "entries": 0}


def test_logql_errors_are_400(client):
    response = client.get("/loki/api/v1/query_range", params={"query": '{a="b"'}, headers=AUTH)
    assert response.status_code == 400
    assert response.json()["status"] == "error"
    assert "position" in response.json()["error"]


def test_engine_failures_are_500(client, engine):
    engine.logs = lambda *args: 1 / 0
    response = client.get("/loki/api/v1/query_range", params={"query": "{}"}, headers=AUTH)
    assert response.status_code == 500
    assert response.json()["status"] == "error"


def test_auth_is_required_except_for_ready(client):
    assert client.get("/ready").status_code == 200
    assert client.get("/loki/api/v1/labels").status_code == 401
    wrong = {"Authorization": "Bearer nope"}
    assert client.get("/loki/api/v1/labels", headers=wrong).status_code == 401
    assert client.get("/loki/api/v1/labels", headers=AUTH).status_code == 200


def test_no_token_configured_allows_requests(engine):
    app = create_app(Settings(), engine_factory=lambda _: engine, tail=False)
    assert TestClient(app).get("/loki/api/v1/labels").status_code == 200


@pytest.mark.parametrize(
    ("value", "expected"),
    [
        ("1700000000", 1_700_000_000 * NS),
        ("1700000000123456789", 1_700_000_000_123_456_789),
        ("1700000000.25", 1_700_000_000_250_000_000),
        ("2023-11-14T22:13:20.000000001Z", 1_700_000_000 * NS + 1),
        ("2023-11-14T23:13:20+01:00", 1_700_000_000 * NS),
    ],
)
def test_parse_time_formats(value, expected):
    assert parse_time_ns(value, 0) == expected


def test_parse_step():
    assert parse_step_ns("15s", 0, 0) == 15 * NS
    assert parse_step_ns("0.5", 0, 0) == NS // 2
    assert parse_step_ns(None, 0, 3600 * NS) == 14 * NS
    with pytest.raises(BadParameter):
        parse_step_ns("soon", 0, 0)
