from datetime import UTC, date, datetime

import pyarrow as pa
import pyarrow.compute as pc
from opentelemetry.proto.collector.logs.v1.logs_service_pb2 import ExportLogsServiceRequest
from opentelemetry.proto.common.v1.common_pb2 import AnyValue, KeyValue
from opentelemetry.proto.logs.v1.logs_pb2 import LogRecord, ResourceLogs, ScopeLogs
from opentelemetry.proto.resource.v1.resource_pb2 import Resource

from o11y_logs.writer.batcher import Batcher
from otel_schema import flatten_logs

NOV_5_LATE = int(datetime(2026, 11, 5, 23, 59, 58, tzinfo=UTC).timestamp()) * 1_000_000_000
NOV_6_EARLY = NOV_5_LATE + 4_000_000_000


class Clock:
    def __init__(self) -> None:
        self.now = 100.0

    def __call__(self) -> float:
        return self.now


def logs(*records: tuple[str, int, int]) -> pa.RecordBatch:
    resource_logs = [
        ResourceLogs(
            resource=Resource(
                attributes=[KeyValue(key="service.name", value=AnyValue(string_value=service))]
            ),
            scope_logs=[
                ScopeLogs(log_records=[LogRecord(time_unix_nano=ts, severity_number=severity)])
            ],
        )
        for service, severity, ts in records
    ]
    return flatten_logs(ExportLogsServiceRequest(resource_logs=resource_logs), ingest_time_ns=0)


def batcher(clock: Clock, *, rows: int = 1000, nbytes: int = 1 << 30) -> Batcher[str]:
    return Batcher(flush_seconds=15, flush_rows=rows, flush_bytes=nbytes, clock=clock)


def test_flush_is_due_by_age_rows_or_bytes() -> None:
    clock = Clock()
    by_age = batcher(clock)
    assert not by_age.is_due()
    by_age.add(logs(("api", 9, NOV_5_LATE)), "m1")
    clock.now += 14.9
    assert not by_age.is_due()
    clock.now += 0.1
    assert by_age.is_due()

    by_rows = batcher(clock, rows=2)
    by_rows.add(logs(("api", 9, NOV_5_LATE)), "m1")
    assert not by_rows.is_due()
    by_rows.add(logs(("api", 9, NOV_5_LATE)), "m2")
    assert by_rows.is_due()

    by_bytes = batcher(clock, nbytes=1)
    by_bytes.add(logs(("api", 9, NOV_5_LATE)), "m1")
    assert by_bytes.is_due()


def test_drain_groups_by_day_in_order_and_sorts_each_day() -> None:
    clock = Clock()
    pending = batcher(clock)
    pending.add(logs(("web", 9, NOV_6_EARLY), ("api", 17, NOV_5_LATE + 1)), "m1")
    pending.add(logs(), "empty")
    pending.add(logs(("api", 9, NOV_5_LATE + 2), ("api", 9, NOV_5_LATE)), "m2")

    flush = pending.drain()

    assert flush is not None
    assert flush.handles == ["m1", "empty", "m2"]
    assert flush.rows == 4
    assert [(d.day, d.table_name) for d in flush.days] == [
        (date(2026, 11, 5), "o11y-logs-2026-11-05"),
        (date(2026, 11, 6), "o11y-logs-2026-11-06"),
    ]
    nov_5 = flush.days[0].batch
    assert nov_5.column("severity_number").to_pylist() == [9, 9, 17]
    ts = pc.cast(nov_5.column("ts"), pa.int64()).to_pylist()
    assert ts == [NOV_5_LATE, NOV_5_LATE + 2, NOV_5_LATE + 1]
    assert pending.drain() is None
    assert not pending.is_due()


def test_closed_batcher_refuses_input_but_drains() -> None:
    pending = batcher(Clock())
    assert pending.add(logs(("api", 9, NOV_5_LATE)), "m1")
    pending.close()
    assert not pending.add(logs(("api", 9, NOV_5_LATE)), "m2")
    flush = pending.drain()
    assert flush is not None
    assert flush.handles == ["m1"]
