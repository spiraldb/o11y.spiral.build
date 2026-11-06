import time
from datetime import UTC, datetime

import pytest
from fastapi.testclient import TestClient
from opentelemetry.proto.collector.logs.v1.logs_service_pb2 import ExportLogsServiceRequest
from opentelemetry.proto.common.v1.common_pb2 import AnyValue, KeyValue
from opentelemetry.proto.logs.v1.logs_pb2 import LogRecord, ResourceLogs, ScopeLogs
from opentelemetry.proto.resource.v1.resource_pb2 import Resource
from starlette.websockets import WebSocketDisconnect

from o11y_logs.query.config import Settings
from o11y_logs.query.loki import create_app
from o11y_logs.tail.hub import FixedSubscription, ProcessSubscription, PubSubPull, TailHub
from o11y_logs.tail.routes import register_tail

AUTH = {"Authorization": "Bearer secret"}


class FakeMessage:
    def __init__(self, data: bytes, attributes=None, publish_time=None):
        self.data = data
        self.attributes = attributes or {}
        self.publish_time = publish_time or datetime.now(UTC)
        self.acked = False

    def ack(self):
        self.acked = True


class FakePull:
    def __init__(self):
        self.cancelled = False

    def cancel(self):
        self.cancelled = True


class FakeSubscriber:
    def __init__(self):
        self.pulls: list[FakePull] = []

    def __call__(self, callback):
        self.pulls.append(FakePull())
        return self.pulls[-1]


def message(service: str, bodies: list[str], publish_time=None) -> FakeMessage:
    resource = Resource(
        attributes=[KeyValue(key="service.name", value=AnyValue(string_value=service))]
    )
    records = [
        LogRecord(time_unix_nano=1_000 + i, body=AnyValue(string_value=b))
        for i, b in enumerate(bodies)
    ]
    request = ExportLogsServiceRequest(
        resource_logs=[ResourceLogs(resource=resource, scope_logs=[ScopeLogs(log_records=records)])]
    )
    return FakeMessage(request.SerializeToString(), publish_time=publish_time)


@pytest.fixture
def subscriber():
    return FakeSubscriber()


@pytest.fixture
def hub(subscriber):
    return TailHub(subscriber)


@pytest.fixture
def client(hub):
    settings = Settings(query_token="secret", tail_max_lines_per_second=2)
    app = create_app(settings, engine_factory=lambda _: None, tail=False)
    register_tail(app, settings, hub)
    return TestClient(app)


def wait_until(predicate):
    deadline = time.monotonic() + 5
    while not predicate():
        assert time.monotonic() < deadline
        time.sleep(0.01)


def test_tail_streams_matching_lines_and_samples(client, hub, subscriber):
    url = '/loki/api/v1/tail?query={service_name="api"} |= "hit"&limit=10'
    with client.websocket_connect(url, headers=AUTH) as websocket:
        wait_until(lambda: hub.listening)
        other = message("web", ["hit 0"])
        hub.handle(other)
        hub.handle(message("api", ["hit 1", "miss", "hit 2", "hit 3"]))
        frame = websocket.receive_json()
        assert other.acked
    lines = [line for s in frame["streams"] for _, line in s["values"]]
    assert len(lines) == 2
    assert set(lines) <= {"hit 1", "hit 2", "hit 3"}
    assert frame["streams"][0]["stream"] == {"service_name": "api"}
    assert all(isinstance(ts, str) for s in frame["streams"] for ts, _ in s["values"])
    assert len(frame["dropped_entries"]) == 1
    wait_until(lambda: not hub.listening)
    assert subscriber.pulls[0].cancelled


def test_tail_rejects_bad_queries_and_missing_auth(client):
    with (
        pytest.raises(WebSocketDisconnect),
        client.websocket_connect("/loki/api/v1/tail?query={}") as websocket,
    ):
        websocket.receive_json()
    with (
        pytest.raises(WebSocketDisconnect),
        client.websocket_connect("/loki/api/v1/tail?query=rate({}[1m])", headers=AUTH) as websocket,
    ):
        websocket.receive_json()


def test_hub_shares_one_pull_between_listeners(hub, subscriber):
    received = []
    first, second = received.append, lambda batch: received.append(batch)
    hub.add(first)
    hub.add(second)
    hub.handle(message("api", ["x"]))
    assert len(subscriber.pulls) == 1
    assert len(received) == 2
    hub.remove(first)
    assert not subscriber.pulls[0].cancelled
    hub.remove(second)
    assert subscriber.pulls[0].cancelled


def test_hub_acks_and_skips_backlog(hub):
    received = []
    hub.add(received.append)
    stale = message("api", ["old"], publish_time=datetime(2020, 1, 1, tzinfo=UTC))
    hub.handle(stale)
    assert stale.acked
    assert received == []


class FakeSubscriberClient:
    def __init__(self):
        self.calls = []

    def create_subscription(self, request):
        self.calls.append(("create", request))

    def delete_subscription(self, request):
        self.calls.append(("delete", request["subscription"]))

    def subscribe(self, path, callback, flow_control):
        self.calls.append(("subscribe", path))
        return FakeFuture()

    def close(self):
        self.calls.append(("close",))


class FakeFuture:
    def cancel(self):
        pass

    def result(self, timeout=None):
        return None


def test_process_subscription_is_created_once_and_deleted_on_close():
    client = FakeSubscriberClient()
    subscription = ProcessSubscription("gcp", "o11y-logs", "o11y-logs-tail", suffix="ab12")
    pull = PubSubPull(subscription, client_factory=lambda: client)
    hub = TailHub(pull)
    for _ in range(2):
        listener = lambda batch: None  # noqa: E731
        hub.add(listener)
        hub.remove(listener)
    hub.close()
    pull.close()
    path = "projects/gcp/subscriptions/o11y-logs-tail-ab12"
    (kind, request), *rest = client.calls
    assert (kind, request["name"], request["topic"]) == (
        "create",
        path,
        "projects/gcp/topics/o11y-logs",
    )
    assert request["expiration_policy"] == {"ttl": {"seconds": 86_400}}
    assert rest == [("subscribe", path), ("subscribe", path), ("delete", path), ("close",)]


def test_fixed_subscription_is_never_created_or_deleted():
    client = FakeSubscriberClient()
    pull = PubSubPull(FixedSubscription("gcp", "o11y-logs-tail"), client_factory=lambda: client)
    pull(lambda message: None)
    pull.close()
    assert client.calls == [("subscribe", "projects/gcp/subscriptions/o11y-logs-tail"), ("close",)]
