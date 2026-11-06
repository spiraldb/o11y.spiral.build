"""Errors a LogQL query raises before it runs; the HTTP layer maps them to 400."""


class LogQLError(ValueError):
    """A query the service cannot run: bad syntax, an unknown label, or an unsupported form."""


class LogQLSyntaxError(LogQLError):
    """A syntax error at ``position``, a character offset into the query text."""

    def __init__(self, message: str, position: int) -> None:
        super().__init__(f"{message} at position {position}")
        self.position = position
