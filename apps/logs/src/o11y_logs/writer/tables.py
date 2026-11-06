"""Append micro-batches to per-day Spiral Tables, creating each day table on first use."""

import logging
from collections.abc import Callable
from datetime import date

import pyarrow as pa
from spiral import (
    BranchHead,
    BranchMoved,
    Client,
    Commit,
    Project,
    PublishConflict,
    PublishOutcomeUnknown,
    SpiralError,
    Table,
)
from spiral.services.tasks.wire import (
    TasksTaskSpecId,
    TasksTriggerAction,
    TasksTriggerDefinition,
    TasksTriggerSource,
    TasksTriggerSourceInterval,
)

from o11y_logs.identity import ClientSource
from o11y_logs.spiral_errors import is_missing_resource
from otel_schema import day_table_name

_LOGGER = logging.getLogger(__name__)
MAINTENANCE_INTERVAL_SECONDS = 900


class DayTableWriter:
    """Publishes appends to ``<prefix>-<signal>-<day>`` tables on one branch of one project.

    Commits are serial: one writer per target project. Opened tables are cached per day table
    name and refreshed from each published head. A day table this writer creates gets an
    interval maintenance Automation; any other day table is maintained every
    ``maintain_every_commits`` commits instead (0 disables that).

    Each append asks ``clients`` for a client; when it returns a new one (renewed credentials),
    the pinned head and opened tables of the previous client are dropped.
    """

    def __init__(
        self,
        clients: ClientSource,
        project_id: str,
        branch: str = "main",
        *,
        maintain_every_commits: int = 40,
        create_automations: bool = True,
        signal: str = "logs",
    ) -> None:
        self._clients = clients
        self._project_id = project_id
        self._client: Client = clients()
        self._project: Project = self._client.project(project_id)
        self._branch = branch
        self._maintain_every_commits = maintain_every_commits
        self._create_automations = create_automations
        self._signal = signal
        self._head: BranchHead | None = None
        self._tables: dict[str, Table] = {}
        self._commits: dict[str, int] = {}
        self._automated: set[str] = set()

    def append(self, day: date, batch: pa.RecordBatch) -> str:
        """Append ``batch`` to the day table of ``day`` and publish; returns the commit ID."""
        name = day_table_name(self._signal, day)
        self._use_current_client()
        try:
            head, is_created = self._publish_rows(name, batch)
        except BaseException:
            self._forget_head()
            raise
        self._after_publish(name, head, is_created=is_created)
        return head.commit_id

    def _use_current_client(self) -> None:
        client = self._clients()
        if client is self._client:
            return
        self._forget_head()
        self._client = client
        self._project = client.project(self._project_id)

    def _after_publish(self, name: str, head: BranchHead, *, is_created: bool) -> None:
        """Refresh the cache from the published head; failures here must not fail the flush."""
        self._head = head
        self._tables.clear()
        try:
            self._tables[name] = head.table(name)
        except SpiralError:
            _LOGGER.exception("could not reopen %s at %s", name, head.commit_id)
            self._forget_head()
            return
        if is_created:
            self._schedule_maintenance(name)
        self._count_commit(name)

    def _publish_rows(self, name: str, batch: pa.RecordBatch) -> tuple[BranchHead, bool]:
        table = self._open(name)
        if table is not None:
            return self._publish_append(name, table, batch), False
        created = self._project.write_table(batch)
        try:
            return self._publish(f"Create {name}", lambda c: c.create_table(name, created)), True
        except PublishConflict:
            _LOGGER.info("day table %s was created concurrently; appending instead", name)
            self._forget_head()
            table = self._open(name)
            if table is None:
                raise
            return self._publish_append(name, table, batch), False

    def _publish_append(self, name: str, table: Table, batch: pa.RecordBatch) -> BranchHead:
        appended = table.append(_conform(batch, table.schema()))
        return self._publish(f"Append to {name}", lambda c: c.update_table(appended))

    def _publish(self, message: str, stage: Callable[[Commit], None]) -> BranchHead:
        """Publish once; on ``BranchMoved`` pin the branch again and re-stage the same change."""
        try:
            return self._publish_on(self._pinned_head(), message, stage)
        except BranchMoved:
            _LOGGER.warning("branch %s moved; re-staging on the new head", self._branch)
            self._forget_head()
            return self._publish_on(self._pinned_head(), message, stage)

    @staticmethod
    def _publish_on(head: BranchHead, message: str, stage: Callable[[Commit], None]) -> BranchHead:
        commit = head.commit(message)
        stage(commit)
        try:
            return commit.publish()
        except PublishOutcomeUnknown as unknown:
            recovered = unknown.commit.recover()
            return recovered if recovered is not None else unknown.commit.publish()

    def _pinned_head(self) -> BranchHead:
        if self._head is None:
            self._head = self._project.branch(self._branch)
        return self._head

    def _forget_head(self) -> None:
        self._head = None
        self._tables.clear()

    def _open(self, name: str) -> Table | None:
        cached = self._tables.get(name)
        if cached is not None:
            return cached
        try:
            table = self._pinned_head().table(name)
        except SpiralError as error:
            if is_missing_resource(error):
                return None
            raise
        self._tables[name] = table
        return table

    def _schedule_maintenance(self, name: str) -> None:
        if not self._create_automations:
            return
        head, table = self._pinned_head(), self._tables[name]
        definition = maintenance_automation(name, head.branch_id, table.resource_id)
        try:
            trigger = self._client.tasks.create_trigger(self._project_id, definition)
        except Exception:
            _LOGGER.exception("could not create a maintenance Automation for %s", name)
            return
        self._automated.add(name)
        _LOGGER.info("created maintenance Automation %s for %s", trigger.trigger_id, name)

    def _count_commit(self, name: str) -> None:
        count = self._commits.get(name, 0) + 1
        self._commits[name] = count
        if name in self._automated or self._maintain_every_commits <= 0:
            return
        if count % self._maintain_every_commits:
            return
        try:
            self._tables[name].maintain()
        except Exception:
            _LOGGER.exception("could not submit maintenance of %s", name)


def maintenance_automation(
    name: str, branch_id: str, table_resource_id: str
) -> TasksTriggerDefinition:
    """An enabled Automation that runs ``spiral.table.maintenance@2`` on the table every 15 min."""
    return TasksTriggerDefinition(
        name=f"Maintain {name}",
        enabled=True,
        source=TasksTriggerSource(
            interval=TasksTriggerSourceInterval(every_seconds=MAINTENANCE_INTERVAL_SECONDS)
        ),
        action=TasksTriggerAction(
            task_spec_id=TasksTaskSpecId(name="spiral.table.maintenance", version=2),
            input={
                "readTarget": {"type": "latestOnBranch", "branchId": branch_id},
                "tableResourceId": table_resource_id,
            },
        ),
    )


def _conform(batch: pa.RecordBatch, schema: pa.Schema) -> pa.RecordBatch:
    """Shape ``batch`` to an existing table's columns: promotions added later become absent."""
    if batch.schema.names == schema.names:
        return batch
    columns = [
        batch.column(field.name).cast(field.type)
        if field.name in batch.schema.names
        else pa.nulls(batch.num_rows, field.type)
        for field in schema
    ]
    return pa.RecordBatch.from_arrays(columns, schema=schema)
