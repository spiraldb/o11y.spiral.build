# o11y.spiral.build

Observability apps (logs, traces, metrics) built on the Spiral platform. The thesis is that
Spiral should provide primitives good enough that a product like Datadog can be built on top
of it as a thin application. Everything here is either a thin app (schema, OTLP flattening,
query translation, UI) or infrastructure that stands in for a platform primitive that does
not exist yet, marked with the platform feature that will replace it.

Logs, traces and metrics are separate Spiral Applications with separate tables, query
translators and UIs. They share only a convention: the OpenTelemetry semantic-convention
resource columns every table carries, `trace_id` and `span_id` as the cross-signal keys,
and deep links between apps. Logs come first; traces and metrics follow. See
[DESIGN.md](DESIGN.md) for the decisions behind the structure.

## Layout

```
DESIGN.md                  design and decisions (source of truth)
pyproject.toml             uv workspace root
packages/otel_schema/      shared resource convention, schemas and OTLP flatteners
apps/logs/                 spiral-o11y-logs: writer, query service, live tail
apps/traces/               planned
apps/metrics/              planned
infra/                     collector config, GCP scripts, Grafana, local stack
scripts/                   sample log generators, smoke checks
```

## Tests

```bash
uv sync
uv run pytest
uv run ruff check .
uv run ruff format .
```

Unit tests run without Spiral credentials. Integration tests skip unless `SPIRAL_TOKEN`
and `O11Y_TARGET_PROJECT` are set.

## Local stack

See [infra/README.md](infra/README.md).

## Deploy

See [infra/README.md](infra/README.md).
