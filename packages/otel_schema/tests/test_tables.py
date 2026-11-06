from datetime import UTC, date, datetime

from otel_schema import day_table_name, day_tables_in_range, parse_day_table_name


def ns(*args: int) -> int:
    return int(datetime(*args, tzinfo=UTC).timestamp()) * 1_000_000_000


def test_name_round_trip() -> None:
    name = day_table_name("logs", date(2026, 11, 5))
    assert name == "o11y-logs-2026-11-05"
    assert parse_day_table_name(name) == ("logs", date(2026, 11, 5))


def test_parse_rejects_other_names() -> None:
    assert parse_day_table_name("logs-2026-11-05") is None
    assert parse_day_table_name("o11y-logs-2026-13-01") is None
    assert parse_day_table_name("o11y-logs-2026-11-05-x") is None


def test_range_across_month_boundary() -> None:
    assert day_tables_in_range("logs", ns(2026, 10, 30, 12), ns(2026, 11, 2, 0, 0, 1)) == [
        "o11y-logs-2026-10-30",
        "o11y-logs-2026-10-31",
        "o11y-logs-2026-11-01",
        "o11y-logs-2026-11-02",
    ]


def test_range_within_one_day_and_inclusive_end() -> None:
    assert day_tables_in_range("logs", ns(2026, 11, 5, 1), ns(2026, 11, 5, 2)) == [
        "o11y-logs-2026-11-05"
    ]
    end_of_day = ns(2026, 11, 6) - 1
    assert day_tables_in_range("traces", ns(2026, 11, 5), end_of_day) == ["o11y-traces-2026-11-05"]


def test_empty_range() -> None:
    assert day_tables_in_range("logs", ns(2026, 11, 6), ns(2026, 11, 5)) == []
