"""Literal prefilters for regular expressions, since SPQL has no regex match."""

_META_ESCAPES = frozenset("dDwWsSbBAzZpPQEkg")
_SPECIAL = frozenset(".^$")


def required_literal(pattern: str) -> str | None:
    """The longest substring every match of ``pattern`` must contain, or ``None``.

    The scan is conservative: alternation and case-insensitive flags give ``None``, groups and
    character classes end a literal run, and an optional quantifier drops the character it
    applies to.
    """
    if pattern.startswith("(?") and "i" in pattern[2 : pattern.find(")")]:
        return None
    runs: list[str] = []
    current: list[str] = []
    depth = 0

    def flush() -> None:
        if current:
            runs.append("".join(current))
            current.clear()

    i = 0
    while i < len(pattern):
        char = pattern[i]
        if char == "\\":
            escaped = pattern[i + 1 : i + 2]
            if not escaped or escaped.isalnum() or escaped in _META_ESCAPES:
                flush()
            elif depth == 0:
                current.append(escaped)
            i += 2
        elif char == "|":
            return None
        elif char == "[":
            flush()
            i = _class_end(pattern, i)
        elif char == "(":
            flush()
            depth += 1
            i += 1
        elif char == ")":
            flush()
            depth = max(depth - 1, 0)
            i += 1
        elif char in "?*":
            if current:
                current.pop()
            flush()
            i += 1
        elif char == "{":
            if current:
                current.pop()
            flush()
            close = pattern.find("}", i)
            i = len(pattern) if close < 0 else close + 1
        elif char == "+" or char in _SPECIAL:
            flush()
            i += 1
        else:
            if depth == 0:
                current.append(char)
            else:
                flush()
            i += 1
    flush()
    return max(runs, key=len) if runs else None


def _class_end(pattern: str, start: int) -> int:
    i = start + 1
    if pattern[i : i + 1] == "^":
        i += 1
    if pattern[i : i + 1] == "]":
        i += 1
    while i < len(pattern):
        if pattern[i] == "\\":
            i += 2
            continue
        if pattern[i] == "]":
            return i + 1
        i += 1
    return len(pattern)
