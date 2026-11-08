# Stock Collector resilience qualification

This local profile uses the standard OpenTelemetry Collector Contrib 0.139.0,
OTLP HTTP and gRPC receivers, and an OTLP HTTP exporter. It needs no broker.
`collector.yaml` remains the separate diagnostic profile used by `integration.py`.
`collector-resilient.yaml` is a bounded collection-resilience qualification profile,
not an application intake or production deployment configuration.

Run the real isolated Docker exercise:

```sh
uv run --script scripts/collector_qualification.py run
# Save the first printed state directory; it contains report.json and collector.log.
STATE=/exact/printed/path
python3 scripts/collector_qualification.py status "$STATE"
python3 scripts/collector_qualification.py cleanup "$STATE"           # dry run
python3 scripts/collector_qualification.py cleanup "$STATE" --execute
python3 scripts/collector_qualification.py status "$STATE"            # []
```

Each run creates only its own Collector, private protocol-fixture target, network
and retained queue volume. Receivers bind ephemeral loopback host ports. The target
has no published port, sends no external telemetry, and initially returns HTTP 503.
The script submits the official protobuf fixtures in `fixtures/otel/` for all three
signals, fills each queue until HTTP 503, SIGKILLs the Collector, restarts it with the
same volume, then restores the target. Each request carries a unique string resource
attribute, `o11y.qualification.request_id`, constructed with the official Python
protobuf classes. Only full-success acknowledgements enter the required ID/payload
set; overflow requests do not. Every acknowledged ID must replay with its exact
payload; duplicate deliveries cannot replace a missing ID. After removing only the
marker, each replay must also match the original typed fixture semantics. Queue-full, retry and metadata-reload logs are
required. This qualifies HTTP protobuf collection; gRPC is boot-verified only.
The target returns valid empty OTLP protobuf success responses. It is a protocol
fixture: success there is neither application acceptance nor Spiral publication.

The run records accepted, rejected and replayed request counts, acknowledged IDs and
payload hashes, and unique replayed IDs. Replays may duplicate requests; there is no
exactly-once claim. Failed startup prints its recovery path.
Cleanup reuses `integration.py`'s project identity, Compose checksum and ownership
label checks before any destructive command. It refuses unowned resources and never
prunes Docker or stops shared/platform containers. State directories remain for
inspection after Docker cleanup.

## Queue and acknowledgement boundary

The profile configures a separate persistent queue for each signal, sized to 8192
serialized payload bytes, with one consumer and immediate rejection on overflow.
This bounds logical queued payload, not physical bbolt file size or total process
memory. Receiver request size is limited to 1 MiB. Establish disk quotas, memory
limits and measured operational capacity before deployment; these tiny test bounds
are not sizing recommendations. The local fixture runs the Collector as root to
write a fresh named volume; a deployment should provision writable storage for its
selected runtime identity.

There is no batch processor or queue batching: requests already contain batches.
An upstream asynchronous batch processor can acknowledge input held only in memory.
In this configuration success follows the exporter queue's synchronous storage
operation, rather than successful delivery to its backend. The pinned
[persistent queue implementation](https://github.com/open-telemetry/opentelemetry-collector/blob/v0.139.0/exporter/exporterhelper/internal/queue/persistent_queue.go)
checks capacity in `Offer`, stores payload and metadata together in `putInternal`,
and retains dispatched requests until completion. Its startup path recovers
unfinished dispatched requests. The
[file storage extension](https://github.com/open-telemetry/opentelemetry-collector-contrib/blob/v0.139.0/extension/storage/filestorage/README.md)
has `fsync: true` explicitly, requesting a sync per write; automatic corruption
recreation is disabled. The actual process-kill test does not simulate an OS crash,
power loss, corruption, failed fsync, or a crash during recovery.

[Exporter retry settings](https://github.com/open-telemetry/opentelemetry-collector/blob/v0.139.0/exporter/exporterhelper/README.md)
use unlimited elapsed time for retryable errors. Permanent backend errors and partial
success can still cause drops; this test qualifies retryable 503 failure only.
The local WAL is not replicated regional durability and does not survive host/disk
loss. Queued payloads do not freeze app sink revisions, destination resources or
processing versions. Changing the exporter endpoint can reroute old backlog.
Authentication extension context is not preserved by the persistent queue. This
profile configures no credentials: app authority, renewed credentials, revocation,
sink routing, durable acceptance and recoverable Spiral publication remain separate
application gates. Never substitute this queue test for those contracts.

## Checks

```sh
uv run --no-project --with opentelemetry-proto==1.38.0 \
  python -m unittest discover -s scripts -p test_collector_qualification.py
python3 -m unittest discover -s scripts -p test_integration.py
uv tool run ruff@0.17.4 check scripts/collector_qualification.py \
  scripts/test_collector_qualification.py deploy/local/otlp-fixture-target.py
uv tool run ruff@0.17.4 format --check scripts/collector_qualification.py \
  scripts/test_collector_qualification.py deploy/local/otlp-fixture-target.py
```

Images are exact version tags, not immutable digests or a production security baseline.
The additional target image is `python:3.12.12-alpine3.22`; the script pins
`opentelemetry-proto==1.38.0`. No GCP deployment is authorized before Monday,
2026-11-09 and renewed user login. No cloud or capacity/latency qualification follows.
