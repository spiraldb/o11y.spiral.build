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

## Local Spiral SDK

Development temporarily uses an editable SDK from a local Spiral checkout. Point the
ignored `.upstream/spiraldb` symlink at the checkout or worktree containing the platform
changes you need:

```bash
mkdir -p .upstream
ln -s /absolute/path/to/spiraldb .upstream/spiraldb
uv sync --locked
```

The Python extension builds through Maturin, and its Cargo workspace already uses local
paths for the Rust SDK and runtime crates. Use the source checkout's pinned Rust nightly,
protoc 36.2, flatc 25.12.19 and FFmpeg development libraries. Set `PROTOC`/`FLATC` when the
matching tools are outside `PATH`. Cargo uses that checkout's normal target directory.
Python edits are editable; after changing native code, run
`uv sync --locked --reinstall-package spiral-sdk` to rebuild the extension.

This checkout path is local configuration, not a published dependency. Before release,
remove the `spiral-sdk` override from `[tool.uv.sources]`, require the selected released
SDK version in `apps/logs/pyproject.toml`, and regenerate `uv.lock`. Container builds also
need a Linux SDK artifact or an in-container source build; the host symlink is not
available in the current Docker/Cloud Build context.

## Tests

```bash
uv sync
uv run pytest
uv run ruff check .
uv run ruff format .
```

Tests run without Spiral credentials using fakes and local native Tables. There are no
credential-gated deployed integration tests in this checkout; the smoke scripts are
separate manual checks. See [UPSTREAM.md](UPSTREAM.md) for platform adoption status and
[DESIGN.md](DESIGN.md#implementation-review--2026-11-07) for current implementation limits.

## Local stack

See [infra/README.md](infra/README.md).

## Deploy

See [infra/README.md](infra/README.md).
