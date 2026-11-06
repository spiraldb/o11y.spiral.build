"""Run the logs writer: ``python -m o11y_logs.writer``."""

import logging
import os
import signal

import spiral
from google.cloud.pubsub_v1 import SubscriberClient

from o11y_logs.writer.config import WriterConfig
from o11y_logs.writer.service import WriterService
from o11y_logs.writer.tables import DayTableWriter


def main() -> None:
    logging.basicConfig(
        level=os.environ.get("O11Y_LOG_LEVEL", "INFO").upper(),
        format="%(asctime)s %(levelname)s %(name)s %(message)s",
    )
    config = WriterConfig.from_env()
    writer = DayTableWriter(
        spiral.Client(scandal_url=config.scandal_url),
        config.target_project,
        config.branch,
        maintain_every_commits=config.maintain_every_commits,
    )
    service = WriterService(config, writer, SubscriberClient())
    for signum in (signal.SIGTERM, signal.SIGINT):
        signal.signal(signum, lambda *_: service.stop())
    service.run()


if __name__ == "__main__":
    main()
