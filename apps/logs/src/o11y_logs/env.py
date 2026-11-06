"""Environment settings shared by the writer, the query service and the live tail."""

from collections.abc import Mapping


def promoted_attributes(env: Mapping[str, str]) -> tuple[str, ...]:
    """``O11Y_PROMOTED_ATTRIBUTES``: comma-separated keys, trimmed, empty entries dropped."""
    value = env.get("O11Y_PROMOTED_ATTRIBUTES", "")
    return tuple(key.strip() for key in value.split(",") if key.strip())


DEFAULT_SCANDAL_URL = "https://scandal.spiraldb.dev"


def scandal_url(env: Mapping[str, str]) -> str | None:
    """``O11Y_SCANDAL_URL``: hosted ScanDAL by default; an empty value selects embedded ScanDAL,
    which ``spiral.Client`` uses when ``scandal_url`` is ``None``."""
    return env.get("O11Y_SCANDAL_URL", DEFAULT_SCANDAL_URL) or None
