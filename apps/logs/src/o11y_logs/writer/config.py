"""Writer configuration from environment variables."""

import os
from collections.abc import Mapping
from dataclasses import dataclass

from o11y_logs.env import DEFAULT_SCANDAL_URL, promoted_attributes, scandal_url
from o11y_logs.identity import InstallationIdentity

_MIB = 1024 * 1024
_EMULATOR_PROJECT = "local"


class ConfigError(ValueError):
    """A required setting is missing or a value does not parse."""


@dataclass(frozen=True)
class WriterConfig:
    """Settings of one writer process; it serves exactly one target project."""

    target_project: str
    branch: str = "main"
    scandal_url: str | None = DEFAULT_SCANDAL_URL
    spiral_identity: InstallationIdentity | None = None
    promoted_attributes: tuple[str, ...] = ()
    pubsub_project: str = _EMULATOR_PROJECT
    subscription: str = "o11y-logs-writer"
    flush_seconds: float = 15.0
    flush_rows: int = 50_000
    flush_bytes: int = 32 * _MIB
    maintain_every_commits: int = 40
    max_outstanding_messages: int = 1000
    max_outstanding_bytes: int = 256 * _MIB

    @property
    def subscription_path(self) -> str:
        return f"projects/{self.pubsub_project}/subscriptions/{self.subscription}"

    @classmethod
    def from_env(cls, env: Mapping[str, str] | None = None) -> "WriterConfig":
        """Read the ``O11Y_*`` variables; ``O11Y_PUBSUB_PROJECT`` is optional under the emulator."""
        env = os.environ if env is None else env
        uses_emulator = bool(env.get("PUBSUB_EMULATOR_HOST"))
        pubsub_project = env.get("O11Y_PUBSUB_PROJECT") or (
            _EMULATOR_PROJECT if uses_emulator else None
        )
        if pubsub_project is None:
            raise ConfigError("O11Y_PUBSUB_PROJECT is required unless PUBSUB_EMULATOR_HOST is set")
        try:
            spiral_identity = InstallationIdentity.from_env(env)
        except ValueError as error:
            raise ConfigError(str(error)) from error
        return cls(
            target_project=_required(env, "O11Y_TARGET_PROJECT"),
            branch=env.get("O11Y_BRANCH") or "main",
            scandal_url=scandal_url(env),
            spiral_identity=spiral_identity,
            promoted_attributes=promoted_attributes(env),
            pubsub_project=pubsub_project,
            subscription=env.get("O11Y_PUBSUB_SUBSCRIPTION") or "o11y-logs-writer",
            flush_seconds=_number(env, "O11Y_FLUSH_SECONDS", 15.0, float),
            flush_rows=_number(env, "O11Y_FLUSH_ROWS", 50_000, int),
            flush_bytes=_number(env, "O11Y_FLUSH_BYTES", 32 * _MIB, int),
            maintain_every_commits=_number(env, "O11Y_MAINTAIN_EVERY_COMMITS", 40, int),
            max_outstanding_messages=_number(env, "O11Y_MAX_OUTSTANDING_MESSAGES", 1000, int),
            max_outstanding_bytes=_number(env, "O11Y_MAX_OUTSTANDING_BYTES", 256 * _MIB, int),
        )


def _required(env: Mapping[str, str], name: str) -> str:
    value = env.get(name)
    if not value:
        raise ConfigError(f"{name} is required")
    return value


def _number[N: (int, float)](env: Mapping[str, str], name: str, default: N, kind: type[N]) -> N:
    value = env.get(name)
    if not value:
        return default
    try:
        parsed = kind(value)
    except ValueError as error:
        raise ConfigError(f"{name}={value!r} is not a valid {kind.__name__}") from error
    if parsed < 0:
        raise ConfigError(f"{name} must not be negative")
    return parsed
