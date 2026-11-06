from collections.abc import Callable
from dataclasses import dataclass, field
from datetime import date

import pyarrow as pa
import pytest
from spiral import BranchMoved, PublishConflict, SpiralError

from o11y_logs.writer.tables import DayTableWriter

DAY = date(2026, 11, 5)
NAME = "o11y-logs-2026-11-05"
ROWS = pa.record_batch({"ts": pa.array([1, 2], pa.int64()), "body": ["a", "b"]})


@dataclass
class FakeTable:
    resource_id: str
    rows: int
    maintained: int = 0

    def schema(self) -> pa.Schema:
        return ROWS.schema

    def append(self, batch: pa.RecordBatch) -> "FakeTable":
        return FakeTable(self.resource_id, self.rows + batch.num_rows)

    def maintain(self) -> None:
        self.maintained += 1


@dataclass
class FakeCatalog:
    tables: dict[str, FakeTable] = field(default_factory=dict)
    commit_number: int = 0
    publish_failures: list[Exception | Callable[[], Exception]] = field(default_factory=list)
    publishes: list[dict[str, FakeTable]] = field(default_factory=list)
    triggers: list[tuple[str, dict]] = field(default_factory=list)


@dataclass
class FakeCommit:
    catalog: FakeCatalog
    staged: dict[str, FakeTable] = field(default_factory=dict)

    def update_table(self, table: FakeTable) -> None:
        name = next(n for n, t in self.catalog.tables.items() if t.resource_id == table.resource_id)
        self.staged[name] = table

    def create_table(self, name: str, table: FakeTable) -> None:
        self.staged[name] = table

    def publish(self) -> "FakeHead":
        self.catalog.publishes.append(dict(self.staged))
        if self.catalog.publish_failures:
            failure = self.catalog.publish_failures.pop(0)
            raise failure if isinstance(failure, Exception) else failure()
        self.catalog.tables.update(self.staged)
        self.catalog.commit_number += 1
        return FakeHead(self.catalog)


@dataclass
class FakeHead:
    catalog: FakeCatalog
    branch_id: str = "br_main"

    def __post_init__(self) -> None:
        self.commit_id = f"c{self.catalog.commit_number}"

    def table(self, name: str) -> FakeTable:
        if name not in self.catalog.tables:
            raise SpiralError(f"resource not found: {name}")
        return self.catalog.tables[name]

    def commit(self, message: str | None = None) -> FakeCommit:
        return FakeCommit(self.catalog)


@dataclass
class FakeProject:
    catalog: FakeCatalog
    pins: int = 0

    def branch(self, name: str) -> FakeHead:
        self.pins += 1
        return FakeHead(self.catalog)

    def write_table(self, batch: pa.RecordBatch) -> FakeTable:
        return FakeTable(f"tbl_{len(self.catalog.publishes)}", batch.num_rows)


@dataclass
class FakeTrigger:
    trigger_id: str


class FakeTasks:
    def __init__(self, catalog: FakeCatalog, *, is_available: bool = True) -> None:
        self.catalog = catalog
        self.is_available = is_available

    def create_trigger(self, project_id: str, definition) -> FakeTrigger:
        if not self.is_available:
            raise RuntimeError("Tasks API unavailable")
        self.catalog.triggers.append((project_id, definition.to_json()))
        return FakeTrigger("trg_1")


class FakeClient:
    def __init__(self, catalog: FakeCatalog, *, has_tasks: bool = True) -> None:
        self.project_ = FakeProject(catalog)
        self.tasks = FakeTasks(catalog, is_available=has_tasks)

    def project(self, project_id: str) -> FakeProject:
        return self.project_


def writer(catalog: FakeCatalog, *, has_tasks: bool = True) -> tuple[DayTableWriter, FakeClient]:
    client = FakeClient(catalog, has_tasks=has_tasks)
    return DayTableWriter(lambda: client, "proj", maintain_every_commits=2), client  # type: ignore[arg-type,return-value]


def test_creates_then_appends_with_one_automation() -> None:
    catalog = FakeCatalog()
    day_writer, _ = writer(catalog)

    assert day_writer.append(DAY, ROWS) == "c1"
    assert day_writer.append(DAY, ROWS) == "c2"
    assert day_writer.append(DAY, ROWS) == "c3"

    assert catalog.tables[NAME].rows == 6
    [(project_id, definition)] = catalog.triggers
    assert project_id == "proj"
    assert definition["action"]["taskSpecId"] == {"name": "spiral.table.maintenance", "version": 2}
    assert definition["action"]["input"] == {
        "readTarget": {"type": "latestOnBranch", "branchId": "br_main"},
        "tableResourceId": catalog.tables[NAME].resource_id,
    }
    assert catalog.tables[NAME].maintained == 0


def test_without_automation_maintains_every_n_commits() -> None:
    catalog = FakeCatalog()
    day_writer, _ = writer(catalog, has_tasks=False)
    for _ in range(4):
        day_writer.append(DAY, ROWS)
    assert catalog.tables[NAME].maintained == 1


def test_branch_moved_restages_the_same_version_once() -> None:
    catalog = FakeCatalog(tables={NAME: FakeTable("tbl_x", 2)})
    day_writer, client = writer(catalog)
    catalog.publish_failures = [BranchMoved("moved")]

    day_writer.append(DAY, ROWS)

    first, second = catalog.publishes
    assert first[NAME] is second[NAME]
    assert catalog.tables[NAME].rows == 4
    assert client.project_.pins == 2


def test_branch_moved_twice_raises_and_repins_next_time() -> None:
    catalog = FakeCatalog(tables={NAME: FakeTable("tbl_x", 2)})
    day_writer, client = writer(catalog)
    catalog.publish_failures = [BranchMoved("moved"), BranchMoved("moved again")]

    with pytest.raises(BranchMoved):
        day_writer.append(DAY, ROWS)
    assert catalog.tables[NAME].rows == 2

    day_writer.append(DAY, ROWS)
    assert catalog.tables[NAME].rows == 4
    assert client.project_.pins == 3


def test_publish_conflict_on_create_appends_to_the_winner() -> None:
    catalog = FakeCatalog()
    day_writer, _ = writer(catalog)
    winner = FakeTable("tbl_winner", 5)

    def conflict() -> PublishConflict:
        catalog.tables[NAME] = winner
        return PublishConflict("name exists")

    catalog.publish_failures = [conflict]

    day_writer.append(DAY, ROWS)

    assert catalog.tables[NAME].resource_id == "tbl_winner"
    assert catalog.tables[NAME].rows == 7
    assert catalog.triggers == []
