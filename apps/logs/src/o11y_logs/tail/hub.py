"""One shared Pub/Sub streaming pull fanned out to every open tail."""

import logging
import secrets
import threading
import time
from collections.abc import Callable, Mapping
from datetime import datetime
from typing import Protocol

import pyarrow as pa
from google.cloud.pubsub_v1 import SubscriberClient
from google.cloud.pubsub_v1.subscriber.futures import StreamingPullFuture
from google.cloud.pubsub_v1.types import FlowControl

from o11y_logs.otlp_messages import DecodeError, decode_logs_request, publish_time_ns
from otel_schema import flatten_logs

log = logging.getLogger(__name__)

MAX_MESSAGE_AGE_S = 60.0
MESSAGE_RETENTION_S = 600
EXPIRATION_TTL_S = 86_400

type Listener = Callable[[pa.RecordBatch], None]


class Message(Protocol):
    @property
    def data(self) -> bytes: ...

    @property
    def attributes(self) -> Mapping[str, str]: ...

    @property
    def publish_time(self) -> datetime: ...

    def ack(self) -> None: ...


class Pull(Protocol):
    def cancel(self) -> None: ...


type Subscribe = Callable[[Callable[[Message], None]], Pull]


class TailHub:
    """Starts the pull with the first listener and stops it with the last.

    Messages are acked on receipt: a tail shows what arrives, it does not own delivery.
    Messages published more than ``MAX_MESSAGE_AGE_S`` ago are the backlog that built up while
    no tail was open, and are skipped.
    """

    def __init__(
        self,
        subscribe: Subscribe,
        promoted: tuple[str, ...] = (),
        *,
        clock: Callable[[], float] = time.time,
    ) -> None:
        self._subscribe = subscribe
        self._promoted = promoted
        self._clock = clock
        self._listeners: list[Listener] = []
        self._pull: Pull | None = None
        self._lock = threading.Lock()

    def add(self, listener: Listener) -> None:
        with self._lock:
            self._listeners.append(listener)
            if self._pull is None:
                self._pull = self._subscribe(self.handle)

    def remove(self, listener: Listener) -> None:
        with self._lock:
            if listener in self._listeners:
                self._listeners.remove(listener)
            pull = self._pull if not self._listeners else None
            if pull is not None:
                self._pull = None
        if pull is not None:
            pull.cancel()

    def close(self) -> None:
        """Stop the pull and drop every listener."""
        with self._lock:
            self._listeners.clear()
            pull, self._pull = self._pull, None
        if pull is not None:
            pull.cancel()

    @property
    def listening(self) -> bool:
        return self._pull is not None

    def handle(self, message: Message) -> None:
        message.ack()
        if self._clock() - message.publish_time.timestamp() > MAX_MESSAGE_AGE_S:
            return
        try:
            request = decode_logs_request(message.data, message.attributes)
        except DecodeError as error:
            log.warning("dropping undecodable tail message: %s", error)
            return
        batch = flatten_logs(
            request,
            promoted=self._promoted,
            ingest_time_ns=publish_time_ns(message.publish_time),
        )
        if batch.num_rows == 0:
            return
        with self._lock:
            listeners = list(self._listeners)
        for listener in listeners:
            listener(batch)


class TailSubscription(Protocol):
    """The subscription the tail pulls, and whether this process owns its lifetime."""

    def ensure(self, client: SubscriberClient) -> str:
        """The subscription path, creating the subscription first when this process owns it."""
        ...

    def delete(self, client: SubscriberClient) -> None: ...


class FixedSubscription:
    """An existing subscription for single-instance deployments; never created or deleted."""

    def __init__(self, project: str, name: str) -> None:
        self.path = f"projects/{project}/subscriptions/{name}"

    def ensure(self, client: SubscriberClient) -> str:
        return self.path

    def delete(self, client: SubscriberClient) -> None:
        return None


class ProcessSubscription:
    """``<prefix>-<random id>`` on ``topic``, created on first use and deleted on close.

    Pub/Sub delivers each message of a subscription to one subscriber, so every query-service
    instance needs its own subscription to see the whole stream. The expiration policy removes
    a subscription whose process died before deleting it.
    """

    def __init__(self, project: str, topic: str, prefix: str, *, suffix: str | None = None) -> None:
        self.path = f"projects/{project}/subscriptions/{prefix}-{suffix or secrets.token_hex(4)}"
        self._topic = f"projects/{project}/topics/{topic}"
        self._is_created = False

    def ensure(self, client: SubscriberClient) -> str:
        if not self._is_created:
            client.create_subscription(
                request={
                    "name": self.path,
                    "topic": self._topic,
                    "ack_deadline_seconds": 60,
                    "message_retention_duration": {"seconds": MESSAGE_RETENTION_S},
                    "expiration_policy": {"ttl": {"seconds": EXPIRATION_TTL_S}},
                }
            )
            self._is_created = True
            log.info("created tail subscription %s", self.path)
        return self.path

    def delete(self, client: SubscriberClient) -> None:
        if not self._is_created:
            return
        client.delete_subscription(request={"subscription": self.path})
        self._is_created = False
        log.info("deleted tail subscription %s", self.path)


class PubSubPull:
    """Starts streaming pulls on a ``TailSubscription`` with one client for the process.

    The client honours ``PUBSUB_EMULATOR_HOST``. ``close`` deletes a subscription this process
    created.
    """

    def __init__(
        self,
        subscription: TailSubscription,
        client_factory: Callable[[], SubscriberClient] = SubscriberClient,
    ) -> None:
        self._subscription = subscription
        self._client_factory = client_factory
        self._client: SubscriberClient | None = None
        self._lock = threading.Lock()

    def __call__(self, callback: Callable[[Message], None]) -> Pull:
        with self._lock:
            if self._client is None:
                self._client = self._client_factory()
            path = self._subscription.ensure(self._client)
            future = self._client.subscribe(
                path, callback=callback, flow_control=FlowControl(max_messages=1000)
            )
        return _StreamingPull(future)

    def close(self) -> None:
        with self._lock:
            client, self._client = self._client, None
        if client is None:
            return
        try:
            self._subscription.delete(client)
        except Exception:
            log.exception("could not delete the tail subscription")
        finally:
            client.close()


class _StreamingPull:
    def __init__(self, future: StreamingPullFuture) -> None:
        self._future = future

    def cancel(self) -> None:
        self._future.cancel()
        try:
            self._future.result(timeout=5)
        except Exception:
            log.debug("tail pull stopped", exc_info=True)
