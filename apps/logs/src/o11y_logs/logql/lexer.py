"""Tokenizer for the LogQL subset."""

import re
from dataclasses import dataclass
from typing import Literal

from o11y_logs.logql.errors import LogQLSyntaxError

type TokenKind = Literal["ident", "string", "number", "duration", "op", "punct", "end"]

_OPERATORS = ("|=", "|~", "!=", "!~", "=~", "==", ">=", "<=", "=", ">", "<", "|")
_PUNCTUATION = "{}(),"
_IDENT = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")
_NUMBER = re.compile(r"-?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?")
_DURATION = re.compile(r"\s*([^\]]*?)\s*\]")
_SIMPLE_ESCAPES = {
    '"': '"',
    "'": "'",
    "\\": "\\",
    "a": "\a",
    "b": "\b",
    "f": "\f",
    "n": "\n",
    "r": "\r",
    "t": "\t",
    "v": "\v",
}
_HEX_ESCAPES = {"x": 2, "u": 4, "U": 8}


@dataclass(frozen=True)
class Token:
    kind: TokenKind
    text: str
    position: int


def tokenize(text: str) -> list[Token]:
    """Split ``text`` into tokens, ending with an ``end`` token."""
    tokens: list[Token] = []
    i = 0
    while i < len(text):
        char = text[i]
        if char.isspace():
            i += 1
        elif char == "[":
            match = _DURATION.match(text, i + 1)
            if match is None:
                raise LogQLSyntaxError("unclosed range '['", i)
            tokens.append(Token("duration", match.group(1), i))
            i = match.end()
        elif char in _PUNCTUATION:
            tokens.append(Token("punct", char, i))
            i += 1
        elif char == '"':
            value, end = _quoted(text, i)
            tokens.append(Token("string", value, i))
            i = end
        elif char == "`":
            end = text.find("`", i + 1)
            if end < 0:
                raise LogQLSyntaxError("unterminated raw string", i)
            tokens.append(Token("string", text[i + 1 : end], i))
            i = end + 1
        elif operator := next((op for op in _OPERATORS if text.startswith(op, i)), None):
            tokens.append(Token("op", operator, i))
            i += len(operator)
        elif match := _IDENT.match(text, i):
            tokens.append(Token("ident", match.group(), i))
            i = match.end()
        elif match := _NUMBER.match(text, i):
            tokens.append(Token("number", match.group(), i))
            i = match.end()
        else:
            raise LogQLSyntaxError(f"unexpected character {char!r}", i)
    tokens.append(Token("end", "", len(text)))
    return tokens


def _quoted(text: str, start: int) -> tuple[str, int]:
    out: list[str] = []
    i = start + 1
    while i < len(text):
        char = text[i]
        if char == '"':
            return "".join(out), i + 1
        if char == "\n":
            break
        if char != "\\":
            out.append(char)
            i += 1
            continue
        if i + 1 >= len(text):
            break
        escape = text[i + 1]
        if escape in _SIMPLE_ESCAPES:
            out.append(_SIMPLE_ESCAPES[escape])
            i += 2
        elif escape in _HEX_ESCAPES:
            width = _HEX_ESCAPES[escape]
            digits = text[i + 2 : i + 2 + width]
            if len(digits) != width or not all(c in "0123456789abcdefABCDEF" for c in digits):
                raise LogQLSyntaxError(f"invalid \\{escape} escape", i)
            out.append(chr(int(digits, 16)))
            i += 2 + width
        elif escape in "01234567":
            digits = text[i + 1 : i + 4]
            if len(digits) != 3 or not all(c in "01234567" for c in digits):
                raise LogQLSyntaxError("invalid octal escape", i)
            out.append(chr(int(digits, 8)))
            i += 4
        else:
            raise LogQLSyntaxError(
                f"invalid escape \\{escape}; write a regex backslash as \\\\ or use a `raw` string",
                i,
            )
    raise LogQLSyntaxError("unterminated string", start)
