# Local dependency qualification

This page describes optional backend dependency experiments. The primary telemetry collection
path is standard OTel SDKs and the stock Collector; see the
[broker-free persistent-queue qualification](../deploy/local/collector-qualification.md).
The JetStream harness does not select a production broker or require broker-specific clients.

This is a partial delivery of [Task #4](https://github.com/spiraldb/o11y.spiral.build/issues/4).
It runs real PostgreSQL, NATS JetStream and an optional stock OpenTelemetry Collector on
Orb Docker. The configured app runtime is documented in [runtime.md](runtime.md). This dependency command does not
provision sinks or Projects, ingest OTLP into the application, publish to Spiral, or prove
independent SDK reads. Use the separate [configured runtime proof](runtime.md#opt-in-configured-runtime-qualification)
for those paths; this dependency command does not qualify them.
No GCP authentication or deployment commands run.

## Run and inspect

Install Docker Compose v2 and uv. The script's inline metadata pins `nats-py==2.11.0`.
Images are exact version tags: `postgres:17.6-alpine`, `nats:2.11.10-alpine`, and
`otel/opentelemetry-collector-contrib:0.139.0`. These are source development dependencies,
not a qualified production image/security baseline; image tags are not immutable digests.

```sh
uv run --script scripts/integration.py up
# The first output line is a private state directory. Save that exact path:
STATE=/path/printed/by/up
uv run --script scripts/integration.py status "$STATE"
uv run --script scripts/integration.py smoke "$STATE"
# Repeating smoke checks the same retained messages and repeats rejection/restart.
uv run --script scripts/integration.py smoke "$STATE"
uv run --script scripts/integration.py cleanup "$STATE"          # dry run
uv run --script scripts/integration.py cleanup "$STATE" --execute
uv run --script scripts/integration.py status "$STATE"           # [] after cleanup
```

`up --replicas 3` selects three file-backed NATS nodes and three stream replicas.
Each node has a separate named volume. This is a one-host failover exercise, not
multi-zone or host-failure durability. The default one-node profile is faster.
Every run has a random project name, ownership token and distinct named volumes;
PostgreSQL has no host port and NATS binds an ephemeral loopback-only port.
The state directory contains the resolved Compose file and manifest. Keep it until
cleanup; failed startup prints the directory before invoking Docker so it is recoverable.
Do not edit its files. The manifest checksum detects accidental Compose changes.

Cleanup lists all containers, volumes and networks with the exact project label,
then requires the exact ownership run token on every resource before stopping anything.
Malformed project identities, modified Compose and missing/mismatched labels fail closed.
New runs refuse an existing project namespace. Cleanup never invokes prune or platform
teardown. The state directory remains as an audit/recovery record after Docker cleanup;
remove that directory yourself when no longer needed. Ownership labels and manifests
are operational safeguards, not protection against an attacker with Docker access.

The committed `deploy/local/migrations/0001_bootstrap.sql` runs through the official
PostgreSQL image's init hook on a fresh volume. It installs only a migration ledger,
not sink, session or publication tables. Later application migrations need their own
migration runner: PostgreSQL's init hook does not migrate an existing volume.

## Application, Collector and Spiral

Start the current application separately as documented in [development.md](development.md),
then add `up --app-origin http://127.0.0.1:8080` to check its real `/api/health` route
in `smoke`. This is a health connection only, not a database or queue application adapter.
There is no Linux app image or host native binary copied into a container.

The Collector is enabled only by an explicit OTLP HTTP base endpoint reachable from
inside Docker, for example:

```sh
uv run --script scripts/integration.py up \
  --intake-endpoint http://host.docker.internal:4319
```

Supply a real authorized intake implementation before sending telemetry. The current
application does not supply one. The Collector's logs, metrics and traces pipelines
export to that base endpoint using the standard OTLP HTTP suffixes. Receiver ports
4317/4318 and health port 13133 map to ephemeral loopback ports; inspect `compose.json`
and use `docker compose -p <manifest-project> -f <state>/compose.json port collector 4318`
to find the receiver. This diagnostic profile has a memory limiter and batch processor, no persistent retry
queue and no configured credentials. It deliberately disables export retries and must not
be copied as a production collection profile. `smoke` checks Collector health, not export delivery.
Do not use a debug exporter as evidence of application ingestion.

Real Spiral is separately opt-in:

```sh
uv run --script scripts/integration.py platform --spiral-source /path/to/spiraldb
```

This verifies the clean source revision against `toolchains/spiral-source.json`, then
runs that source's `spiraldb/local_up.sh --local` in the foreground. Its prerequisite
tools include protoc 36.2 and flatc 25.12.19 where required by that pinned platform.
It may build substantial platform code; it does not start by default with dependencies.
Interrupt its own process to use the platform script's teardown. This integration
script does not stop platform containers or delete any Spiral resources. Project/sink
provisioning, correlated signal fixtures and independent SDK qualification remain gated.

## What the smoke establishes

The real test creates a fixed regional `O11Y_LOCAL` stream with `o11y.local.p0` and
`o11y.local.p1` partition subjects. File storage has `max_bytes=2048`, `discard=new`,
`max_age=0`, no count expiry, and the selected replication factor. It publishes and
reads a record, fills the byte bound until the server specifically reports error 10077,
verifies the first acknowledged record remains, kills the primary NATS process with
SIGKILL, restarts it on the same volume and verifies message count, sequence range and
first payload remain. It also reads version 1 from the real PostgreSQL migration ledger.
No application envelopes, checkpoints or publication semantics are exercised.

NATS defaults to deferred fsync: file backing plus PubAck alone is insufficient evidence
of OS-crash-safe acceptance. This stack explicitly sets `sync_interval: "always"`.
The [v2.11.10 configuration parser](https://github.com/nats-io/nats-server/blob/v2.11.10/server/opts.go#L2300-L2307)
recognizes that value and enables `SyncAlways`; the
[versioned JetStream source](https://github.com/nats-io/nats-server/blob/v2.11.10/server/jetstream.go#L38-L46)
distinguishes per-write sync from the background sync interval. See also the
[official durability discussion](https://docs.nats.io/nats-concepts/jetstream).
The real pinned server accepts this configuration. A process kill on Orb does not
simulate an OS crash, power loss, lost disk, faulty filesystem fsync, or correlated
replica failures. The application durable acceptance boundary remains unqualified.
Never add MaxAge expiry or discard-old eviction for unpublished acknowledged backlog.

The negative cleanup unit tests are distinct from the real Docker smoke:

```sh
python3 -m unittest discover -s scripts -p test_integration.py
uv tool run ruff@0.17.4 format --check scripts/integration.py scripts/test_integration.py
uv tool run ruff@0.17.4 check scripts/integration.py scripts/test_integration.py
```

No cloud qualification or capacity/latency claim follows from these checks. No GCP
deployment is authorized before Monday, 2026-11-09 and renewed user login.
