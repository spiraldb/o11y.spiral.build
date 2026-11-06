import pytest
from spiral import SpiralError

from o11y_logs.query.source import SpiralTableSource


class FakeHead:
    def __init__(self, tables, opened):
        self.tables = tables
        self.opened = opened

    def table(self, name):
        self.opened.append(name)
        if name not in self.tables:
            raise SpiralError(f"resource not found: {name}")
        return self.tables[name]


class FakeProject:
    def __init__(self, tables):
        self.tables = tables
        self.pins = 0
        self.opened = []

    def branch(self, name):
        self.pins += 1
        return FakeHead(self.tables, self.opened)


def test_opens_existing_tables_and_remembers_them_for_the_ttl():
    now = [0.0]
    project = FakeProject({"a": "table-a"})
    source = SpiralTableSource(lambda: project, ttl_s=10, clock=lambda: now[0])
    assert source.open_tables(["a", "b"]) == {"a": "table-a"}
    assert source.open_tables(["b", "a"]) == {"a": "table-a"}
    assert (project.pins, project.opened) == (1, ["a", "b"])
    now[0] = 11
    project.tables["b"] = "table-b"
    assert source.open_tables(["a", "b"]) == {"a": "table-a", "b": "table-b"}
    assert project.pins == 2


def test_other_errors_propagate():
    class Broken(FakeProject):
        def branch(self, name):
            head = super().branch(name)
            head.table = lambda name: (_ for _ in ()).throw(SpiralError("Unauthenticated"))
            return head

    with pytest.raises(SpiralError):
        SpiralTableSource(lambda: Broken({})).open_tables(["a"])
