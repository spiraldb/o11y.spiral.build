import pytest

from o11y_logs.logql import required_literal


@pytest.mark.parametrize(
    ("pattern", "literal"),
    [
        ("timeout", "timeout"),
        ("api-.*", "api-"),
        ("^GET /users/[0-9]+ took", "GET /users/"),
        ("abc?def", "def"),
        ("ab+c", "ab"),
        ("x{2,3}yz", "yz"),
        ("err\\.log", "err.log"),
        ("\\d+ errors", " errors"),
        ("pre(fix)?post", "post"),
        ("a|b", None),
        ("(?i)error", None),
        (".*", None),
        ("[a-z]+", None),
    ],
)
def test_required_literal(pattern, literal):
    assert required_literal(pattern) == literal
