"""ASGI entry point: ``uvicorn o11y_logs.query.app:app``."""

import logging

from o11y_logs.query.loki import create_app

logging.basicConfig(level=logging.INFO, format="%(asctime)s %(levelname)s %(name)s %(message)s")

app = create_app()
