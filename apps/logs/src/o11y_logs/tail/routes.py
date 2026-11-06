"""``GET /loki/api/v1/tail``: the Loki tail websocket."""

import asyncio
import contextlib
import logging
from collections.abc import Callable

import pyarrow as pa
from fastapi import FastAPI, WebSocket, WebSocketDisconnect

from o11y_logs.logql import LogQLError, parse_log_query
from o11y_logs.query.config import Settings
from o11y_logs.query.engine import group_streams
from o11y_logs.query.execute import LogEntry
from o11y_logs.query.loki import token_matches
from o11y_logs.query.params import BadParameter, parse_limit
from o11y_logs.query.responses import tail_frame
from o11y_logs.tail.filter import RateLimiter, TailFilter
from o11y_logs.tail.hub import (
    FixedSubscription,
    ProcessSubscription,
    PubSubPull,
    TailHub,
    TailSubscription,
)
from otel_schema import logs_schema

log = logging.getLogger(__name__)

MAX_DELAY_S = 5.0
MIN_FLUSH_S = 0.5
QUEUE_BATCHES = 256
MAX_DROPPED_REPORTED = 100
POLICY_VIOLATION = 1008
TRY_AGAIN_LATER = 1013


def tail_subscription(settings: Settings) -> TailSubscription | None:
    """The subscription ``settings`` select, or ``None`` when the tail is not configured."""
    if not settings.pubsub_project:
        return None
    if settings.tail_subscription_mode == "fixed":
        return FixedSubscription(settings.pubsub_project, settings.tail_subscription)
    return ProcessSubscription(
        settings.pubsub_project, settings.pubsub_topic, settings.tail_subscription
    )


def register_tail(
    app: FastAPI, settings: Settings, hub: TailHub | None = None
) -> Callable[[], None] | None:
    """Add the tail route; returns what to call on shutdown when this built the Pub/Sub hub."""
    close: Callable[[], None] | None = None
    if hub is None:
        subscription = tail_subscription(settings)
        if subscription is not None:
            pull = PubSubPull(subscription)
            hub = TailHub(pull, settings.promoted)
            close = _closer(hub, pull)
    schema = logs_schema(settings.promoted)

    @app.websocket("/loki/api/v1/tail")
    async def tail(websocket: WebSocket) -> None:
        if not token_matches(settings.query_token, websocket.headers.get("authorization")):
            await websocket.close(code=POLICY_VIOLATION, reason="unauthorized")
            return
        params = websocket.query_params
        try:
            query = parse_log_query(params.get("query", ""))
            tail_filter = TailFilter(query, schema)
            limit = parse_limit(params.get("limit"))
            delay_s = min(max(float(params.get("delay_for") or 0), 0.0), MAX_DELAY_S)
        except (LogQLError, BadParameter, ValueError) as error:
            await websocket.close(code=POLICY_VIOLATION, reason=str(error)[:120])
            return
        if hub is None:
            await websocket.close(code=TRY_AGAIN_LATER, reason="live tail is not configured")
            return
        await websocket.accept()
        session = _TailSession(
            websocket, tail_filter, RateLimiter(settings.tail_max_lines_per_second), limit
        )
        await session.run(hub, max(delay_s, MIN_FLUSH_S))

    return close


def _closer(hub: TailHub, pull: PubSubPull) -> Callable[[], None]:
    def close() -> None:
        hub.close()
        pull.close()

    return close


class _TailSession:
    def __init__(
        self, websocket: WebSocket, tail_filter: TailFilter, limiter: RateLimiter, limit: int
    ) -> None:
        self._websocket = websocket
        self._filter = tail_filter
        self._limiter = limiter
        self._limit = limit
        self._queue: asyncio.Queue[pa.RecordBatch] = asyncio.Queue(maxsize=QUEUE_BATCHES)
        self._overflowed = 0

    async def run(self, hub: TailHub, flush_s: float) -> None:
        loop = asyncio.get_running_loop()

        def listener(batch: pa.RecordBatch) -> None:
            loop.call_soon_threadsafe(self._offer, batch)

        disconnected = asyncio.create_task(self._wait_disconnect())
        hub.add(listener)
        try:
            while not disconnected.done():
                await asyncio.wait({disconnected}, timeout=flush_s)
                await self._flush()
        except WebSocketDisconnect:
            pass
        finally:
            hub.remove(listener)
            disconnected.cancel()
            with contextlib.suppress(asyncio.CancelledError, WebSocketDisconnect):
                await disconnected

    def _offer(self, batch: pa.RecordBatch) -> None:
        try:
            self._queue.put_nowait(batch)
        except asyncio.QueueFull:
            self._overflowed += batch.num_rows

    async def _wait_disconnect(self) -> None:
        while True:
            message = await self._websocket.receive()
            if message["type"] == "websocket.disconnect":
                return

    async def _flush(self) -> None:
        matched: list[LogEntry] = []
        while not self._queue.empty():
            matched.extend(self._filter.select(self._queue.get_nowait()))
        if self._overflowed:
            log.warning("tail queue full; skipped %d rows", self._overflowed)
            self._overflowed = 0
        if not matched:
            return
        matched.sort(key=lambda e: e.ts_ns)
        kept, dropped = self._limiter.admit(matched)
        if len(kept) > self._limit:
            kept, dropped = kept[-self._limit :], dropped + kept[: -self._limit]
        reported = [(dict(e.labels), e.ts_ns) for e in dropped[:MAX_DROPPED_REPORTED]]
        if kept or reported:
            await self._websocket.send_json(tail_frame(group_streams(kept), reported))
