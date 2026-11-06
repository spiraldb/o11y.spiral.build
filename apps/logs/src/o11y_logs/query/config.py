"""Query service and live tail settings, read from the environment."""

import os
from collections.abc import Mapping
from dataclasses import dataclass
from typing import Literal

from o11y_logs.env import DEFAULT_SCANDAL_URL, promoted_attributes, scandal_url
from o11y_logs.identity import InstallationIdentity

type TailSubscriptionMode = Literal["per-process", "fixed"]
_TAIL_SUBSCRIPTION_MODES: tuple[TailSubscriptionMode, ...] = ("per-process", "fixed")


@dataclass(frozen=True)
class Settings:
    """``O11Y_*`` settings of the query service and live tail.

    The tail runs when ``pubsub_project`` is set. In ``per-process`` mode ``tail_subscription``
    is the prefix of the subscription each process creates on ``pubsub_topic``; in ``fixed``
    mode it names an existing subscription, for single-instance deployments.
    """

    target_project: str | None = None
    branch: str = "main"
    scandal_url: str | None = DEFAULT_SCANDAL_URL
    spiral_identity: InstallationIdentity | None = None
    promoted: tuple[str, ...] = ()
    query_token: str | None = None
    pubsub_project: str | None = None
    pubsub_topic: str = "o11y-logs"
    tail_subscription: str = "o11y-logs-tail"
    tail_subscription_mode: TailSubscriptionMode = "per-process"
    cache_entries: int = 1024
    scan_threads: int = 8
    tail_max_lines_per_second: int = 500

    @classmethod
    def from_env(cls, env: Mapping[str, str] = os.environ) -> "Settings":
        mode = env.get("O11Y_TAIL_SUBSCRIPTION_MODE") or "per-process"
        if mode not in _TAIL_SUBSCRIPTION_MODES:
            raise ValueError(
                f"O11Y_TAIL_SUBSCRIPTION_MODE must be one of {', '.join(_TAIL_SUBSCRIPTION_MODES)}"
            )
        return cls(
            target_project=env.get("O11Y_TARGET_PROJECT") or None,
            branch=env.get("O11Y_BRANCH") or "main",
            scandal_url=scandal_url(env),
            spiral_identity=InstallationIdentity.from_env(env),
            promoted=promoted_attributes(env),
            query_token=env.get("O11Y_QUERY_TOKEN") or None,
            pubsub_project=env.get("O11Y_PUBSUB_PROJECT") or None,
            pubsub_topic=env.get("O11Y_PUBSUB_TOPIC") or "o11y-logs",
            tail_subscription=env.get("O11Y_PUBSUB_TAIL_SUBSCRIPTION") or "o11y-logs-tail",
            tail_subscription_mode=mode,  # type: ignore[arg-type]
            cache_entries=int(env.get("O11Y_CACHE_ENTRIES") or 1024),
            scan_threads=int(env.get("O11Y_SCAN_THREADS") or 8),
            tail_max_lines_per_second=int(env.get("O11Y_TAIL_MAX_LINES_PER_SECOND") or 500),
        )
