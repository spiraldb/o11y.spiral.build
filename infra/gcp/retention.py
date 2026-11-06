"""Drops `o11y-<signal>-YYYY-MM-DD` day tables older than the retention window.

Environment:
  O11Y_TARGET_PROJECT        Spiral Project holding the day tables (required)
  O11Y_RETENTION_DAYS        days to keep, counting today (default 7)
  O11Y_RETENTION_SCAN_DAYS   how far past the cutoff to look for tables (default 90)
  O11Y_RETENTION_SIGNALS     comma-separated signals (default logs)
  O11Y_RETENTION_DRY_RUN     1 to list without dropping
  O11Y_SCANDAL_URL           ScanDAL to use (default hosted; empty for embedded)
  O11Y_APP_CLIENT_ID, O11Y_INSTALLATION_ID, SPIRAL_AUTH_URL
                             run as the app's installation (see o11y_logs.identity); without
                             them, SPIRAL_TOKEN or a saved `spiral login`
"""

import datetime as dt
import logging
import os
import sys

from spiral import SpiralError

from o11y_logs.env import scandal_url
from o11y_logs.identity import InstallationIdentity, spiral_client_source
from o11y_logs.spiral_errors import is_missing_resource

_LOGGER = logging.getLogger("o11y.retention")


def candidate_names(today: dt.date, keep: int, scan: int, signals: list[str]) -> list[str]:
    cutoff = today - dt.timedelta(days=keep)
    days = [cutoff - dt.timedelta(days=i) for i in range(scan)]
    return [f"o11y-{signal}-{day.isoformat()}" for signal in signals for day in days]


def main() -> int:
    logging.basicConfig(
        level=os.environ.get("O11Y_LOG_LEVEL", "INFO").upper(),
        format="%(asctime)s %(levelname)s %(name)s %(message)s",
    )
    project_id = os.environ["O11Y_TARGET_PROJECT"]
    keep = int(os.environ.get("O11Y_RETENTION_DAYS", "7"))
    scan = int(os.environ.get("O11Y_RETENTION_SCAN_DAYS", "90"))
    signals = os.environ.get("O11Y_RETENTION_SIGNALS", "logs").split(",")
    dry_run = os.environ.get("O11Y_RETENTION_DRY_RUN") == "1"

    clients = spiral_client_source(
        InstallationIdentity.from_env(os.environ), scandal_url=scandal_url(os.environ)
    )
    head = clients().project(project_id).branch("main")
    commit = head.commit("o11y retention")
    expired = []
    # TODO(nick): list the root namespace (catalog list_namespace) instead of probing names.
    for name in candidate_names(dt.datetime.now(dt.UTC).date(), keep, scan, signals):
        try:
            table = head.table(name)
        except SpiralError as error:
            if is_missing_resource(error):
                continue
            raise
        expired.append(name)
        if not dry_run:
            commit.drop_table(table)

    for name in expired:
        _LOGGER.info("%s %s", "would drop" if dry_run else "drop", name)
    if expired and not dry_run:
        commit.publish()
    return 0


if __name__ == "__main__":
    sys.exit(main())
