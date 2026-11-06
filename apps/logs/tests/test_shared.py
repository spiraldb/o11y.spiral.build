import pytest
from spiral import BranchMoved, SpiralError

from o11y_logs.env import promoted_attributes, scandal_url
from o11y_logs.query.config import Settings
from o11y_logs.spiral_errors import is_missing_resource
from o11y_logs.writer.config import WriterConfig


@pytest.mark.parametrize(
    ("error", "expected"),
    [
        (SpiralError("resource not found: o11y-logs-2026-11-05"), True),
        (SpiralError("Unauthenticated"), False),
        (BranchMoved("branch moved"), False),
        (RuntimeError("resource not found: x"), False),
    ],
)
def test_is_missing_resource(error: Exception, expected: bool) -> None:
    assert is_missing_resource(error) is expected


def test_writer_and_query_read_shared_settings_identically() -> None:
    env = {
        "O11Y_TARGET_PROJECT": "p",
        "O11Y_PUBSUB_PROJECT": "g",
        "O11Y_PROMOTED_ATTRIBUTES": " http.route, ,user-id ,",
        "O11Y_SCANDAL_URL": "",
    }
    writer, query = WriterConfig.from_env(env), Settings.from_env(env)
    assert promoted_attributes(env) == ("http.route", "user-id")
    assert writer.promoted_attributes == query.promoted == ("http.route", "user-id")
    assert writer.scandal_url is query.scandal_url is None


def test_scandal_url_defaults_to_hosted() -> None:
    assert scandal_url({}) == "https://scandal.spiraldb.dev"
