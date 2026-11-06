"""The Loki-compatible HTTP API over the query engine."""

import hmac
import logging
import threading
import time
from collections.abc import AsyncIterator, Callable
from contextlib import asynccontextmanager
from typing import Annotated, Any

from fastapi import Depends, FastAPI, Query, Request
from fastapi.responses import JSONResponse, PlainTextResponse

from o11y_logs.logql import LogQLError, LogQuery, MetricQuery, parse, parse_log_query
from o11y_logs.query.config import Settings
from o11y_logs.query.engine import QueryEngine
from o11y_logs.query.params import (
    DEFAULT_LOOKBACK_NS,
    BadParameter,
    parse_direction,
    parse_limit,
    parse_step_ns,
    parse_time_ns,
    time_range,
)
from o11y_logs.query.responses import (
    error,
    matrix_result,
    streams_result,
    success,
    vector_result,
)
from otel_schema import logs_schema

log = logging.getLogger(__name__)

type EngineFactory = Callable[[Settings], QueryEngine]


class Unauthorized(Exception):
    pass


def spiral_engine(settings: Settings) -> QueryEngine:
    """An engine over the target project's day tables, as the service's Spiral identity allows."""
    from o11y_logs.identity import spiral_client_source
    from o11y_logs.query.source import SpiralTableSource

    if not settings.target_project:
        raise RuntimeError("O11Y_TARGET_PROJECT is not set")
    target_project = settings.target_project
    clients = spiral_client_source(settings.spiral_identity, scandal_url=settings.scandal_url)
    return QueryEngine(
        SpiralTableSource(lambda: clients().project(target_project), settings.branch),
        default_schema=logs_schema(settings.promoted),
        threads=settings.scan_threads,
        cache_entries=settings.cache_entries,
    )


class _LazyEngine:
    def __init__(self, settings: Settings, factory: EngineFactory) -> None:
        self._settings = settings
        self._factory = factory
        self._engine: QueryEngine | None = None
        self._lock = threading.Lock()

    def close(self) -> None:
        with self._lock:
            engine, self._engine = self._engine, None
        if engine is not None:
            engine.close()

    def get(self) -> QueryEngine:
        with self._lock:
            if self._engine is None:
                self._engine = self._factory(self._settings)
            return self._engine


def token_matches(expected: str | None, authorization: str | None) -> bool:
    """Whether ``authorization`` carries ``Bearer <expected>``; any request passes without a
    configured token."""
    if not expected:
        return True
    scheme, _, token = (authorization or "").partition(" ")
    return scheme.lower() == "bearer" and hmac.compare_digest(token.strip(), expected)


def create_app(
    settings: Settings | None = None,
    *,
    engine_factory: EngineFactory = spiral_engine,
    tail: bool = True,
) -> FastAPI:
    """The query service. The engine is built on first use, so importing needs no credentials."""
    settings = settings or Settings.from_env()
    engine = _LazyEngine(settings, engine_factory)
    on_shutdown: list[Callable[[], None]] = [engine.close]

    @asynccontextmanager
    async def lifespan(_: FastAPI) -> AsyncIterator[None]:
        yield
        for close in on_shutdown:
            close()

    app = FastAPI(title="o11y logs query", docs_url=None, redoc_url=None, lifespan=lifespan)
    app.state.settings = settings

    def authorize(request: Request) -> None:
        if not token_matches(settings.query_token, request.headers.get("authorization")):
            raise Unauthorized

    auth = [Depends(authorize)]

    @app.exception_handler(Unauthorized)
    def unauthorized(_: Request, __: Unauthorized) -> JSONResponse:
        return JSONResponse(error("unauthorized"), status_code=401)

    @app.exception_handler(LogQLError)
    @app.exception_handler(BadParameter)
    def bad_request(_: Request, exc: Exception) -> JSONResponse:
        return JSONResponse(error(str(exc)), status_code=400)

    @app.exception_handler(Exception)
    def internal(request: Request, exc: Exception) -> JSONResponse:
        log.exception("query failed: %s %s", request.method, request.url.path)
        return JSONResponse(error(f"internal error: {exc}"), status_code=500)

    @app.get("/ready", response_class=PlainTextResponse)
    def ready() -> str:
        return "ready"

    @app.get("/loki/api/v1/query_range", dependencies=auth)
    def query_range(
        query: str,
        start: str | None = None,
        end: str | None = None,
        limit: str | None = None,
        direction: str | None = None,
        step: str | None = None,
        interval: str | None = None,
    ) -> dict[str, Any]:
        parsed = parse(query)
        start_ns, end_ns = time_range(start, end)
        if isinstance(parsed, MetricQuery):
            step_ns = parse_step_ns(step, start_ns, end_ns)
            return matrix_result(engine.get().metric_range(parsed, start_ns, end_ns, step_ns))
        return _log_result(engine.get(), parsed, start_ns, end_ns, limit, direction)

    @app.get("/loki/api/v1/query", dependencies=auth)
    def instant_query(
        query: str,
        time: str | None = None,
        limit: str | None = None,
        direction: str | None = None,
    ) -> dict[str, Any]:
        parsed = parse(query)
        time_ns = parse_time_ns(time, _now_ns())
        if isinstance(parsed, MetricQuery):
            return vector_result(engine.get().metric_instant(parsed, time_ns))
        start_ns = time_ns - DEFAULT_LOOKBACK_NS
        return _log_result(engine.get(), parsed, start_ns, time_ns, limit, direction)

    @app.get("/loki/api/v1/labels", dependencies=auth)
    def labels(start: str | None = None, end: str | None = None) -> dict[str, Any]:
        return success(engine.get().label_names(*time_range(start, end)))

    @app.get("/loki/api/v1/label/{name}/values", dependencies=auth)
    def label_values(
        name: str, start: str | None = None, end: str | None = None, query: str | None = None
    ) -> dict[str, Any]:
        selector = parse_log_query(query) if query else None
        start_ns, end_ns = time_range(start, end)
        return success(engine.get().label_values(name, start_ns, end_ns, selector))

    @app.get("/loki/api/v1/series", dependencies=auth)
    def series(
        match: Annotated[list[str], Query(alias="match[]")] = [],  # noqa: B006
        start: str | None = None,
        end: str | None = None,
    ) -> dict[str, Any]:
        selectors = [parse_log_query(m) for m in match]
        return success(engine.get().series(selectors, *time_range(start, end)))

    @app.get("/loki/api/v1/index/stats", dependencies=auth)
    def index_stats(
        query: str | None = None, start: str | None = None, end: str | None = None
    ) -> dict[str, int]:
        return {"streams": 0, "chunks": 0, "bytes": 0, "entries": 0}

    if tail:
        from o11y_logs.tail.routes import register_tail

        close_tail = register_tail(app, settings)
        if close_tail is not None:
            on_shutdown.insert(0, close_tail)

    return app


def _log_result(
    engine: QueryEngine,
    query: LogQuery,
    start_ns: int,
    end_ns: int,
    limit: str | None,
    direction: str | None,
) -> dict[str, Any]:
    streams = engine.logs(
        query,
        start_ns,
        end_ns,
        parse_limit(limit),
        parse_direction(direction),  # type: ignore[arg-type]
    )
    return streams_result(streams)


def _now_ns() -> int:
    return time.time_ns()
