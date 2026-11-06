"""The writer loop: stream-pull Pub/Sub, batch, publish day-table appends, then ack."""

import json
import logging
import threading
import time
from datetime import date
from typing import Protocol

import pyarrow as pa
from google.cloud.pubsub_v1 import SubscriberClient
from google.cloud.pubsub_v1.subscriber.message import Message
from google.cloud.pubsub_v1.types import FlowControl

from o11y_logs.otlp_messages import DecodeError, decode_logs_request, publish_time_ns
from o11y_logs.writer.batcher import Batcher, Flush
from o11y_logs.writer.config import WriterConfig
from otel_schema import flatten_logs, logs_schema

_LOGGER = logging.getLogger(__name__)
_TICK_SECONDS = 1.0
_SHUTDOWN_TIMEOUT_SECONDS = 30.0


class DayAppender(Protocol):
    def append(self, day: date, batch: pa.RecordBatch) -> str: ...


class WriterService:
    """Runs until ``stop``; every flush publishes all its day appends before acking any message.

    Any failure nacks every message of the flush, so Pub/Sub redelivers them. Rows of a day
    table that already published are then written again: OTLP tolerates duplicates.
    """

    def __init__(
        self, config: WriterConfig, writer: DayAppender, subscriber: SubscriberClient
    ) -> None:
        logs_schema(config.promoted_attributes)
        self._config = config
        self._writer = writer
        self._subscriber = subscriber
        self._batcher: Batcher[Message] = Batcher(
            flush_seconds=config.flush_seconds,
            flush_rows=config.flush_rows,
            flush_bytes=config.flush_bytes,
        )
        self._stopping = threading.Event()

    def stop(self) -> None:
        """Ask ``run`` to flush what it holds and return; safe from a signal handler."""
        self._stopping.set()

    def run(self) -> None:
        flow_control = FlowControl(
            max_messages=self._config.max_outstanding_messages,
            max_bytes=self._config.max_outstanding_bytes,
        )
        stream = self._subscriber.subscribe(
            self._config.subscription_path,
            callback=self._on_message,
            flow_control=flow_control,
            await_callbacks_on_shutdown=True,
        )
        _LOGGER.info("pulling %s", self._config.subscription_path)
        try:
            while not self._stopping.wait(_TICK_SECONDS):
                if stream.done():
                    stream.result()
                if self._batcher.is_due():
                    self._flush()
            self._batcher.close()
            self._flush()
        finally:
            stream.cancel()
            try:
                stream.result(timeout=_SHUTDOWN_TIMEOUT_SECONDS)
            except Exception:
                _LOGGER.exception("streaming pull ended with an error")
        _LOGGER.info("stopped pulling %s", self._config.subscription_path)

    def _on_message(self, message: Message) -> None:
        try:
            request = decode_logs_request(message.data, message.attributes)
        except DecodeError as error:
            _LOGGER.error("dropping undecodable message %s: %s", message.message_id, error)
            message.ack()
            return
        batch = flatten_logs(
            request,
            promoted=self._config.promoted_attributes,
            ingest_time_ns=publish_time_ns(message.publish_time),
        )
        if not self._batcher.add(batch, message):
            message.nack()

    def _flush(self) -> None:
        flush = self._batcher.drain()
        if flush is None:
            return
        started = time.monotonic()
        try:
            commits = [self._writer.append(day.day, day.batch) for day in flush.days]
        except Exception:
            _LOGGER.exception("flush failed; nacking %d messages", len(flush.handles))
            for message in flush.handles:
                message.nack()
            return
        for message in flush.handles:
            message.ack()
        _LOGGER.info("flush %s", flush_summary(flush, commits, time.monotonic() - started))


def flush_summary(flush: Flush[Message], commits: list[str], seconds: float) -> str:
    return json.dumps(
        {
            "messages": len(flush.handles),
            "rows": flush.rows,
            "bytes": flush.bytes,
            "tables": [day.table_name for day in flush.days],
            "duration_ms": round(seconds * 1000),
            "commits": commits,
        }
    )
