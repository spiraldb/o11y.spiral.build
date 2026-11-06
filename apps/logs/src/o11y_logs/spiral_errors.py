"""Classify errors the Spiral SDK raises."""

from spiral import SpiralError

_NOT_FOUND = "resource not found:"


def is_missing_resource(error: BaseException) -> bool:
    """Whether ``error`` is the SDK's ``SpiralError('resource not found: <name>')``."""
    return isinstance(error, SpiralError) and _NOT_FOUND in str(error)
