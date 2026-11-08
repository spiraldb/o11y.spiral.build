# Process-local concurrency admission

`AdmissionGate` immediately admits or rejects work under a global, installation and optional
sink concurrency policy. All applicable counters are checked and incremented under one short
`parking_lot` mutex critical section. Contention can wait for that critical section; there is
no queue waiting for capacity, timer, lease, scheduler or fairness guarantee. Independent
processes and independently constructed gates have independent limits.

Construct `AdmissionGate::new(AdmissionLimits { global, per_installation, per_sink })`, then
share its clones. Limits must be positive and satisfy `per_sink <= per_installation <= global`.
Consumers choose their own policy: typical intake limits are 16/8/4, evaluation 2/1/1 and
control API 32/8/4. This crate does not impose workload defaults or translate protocol errors.

After current authentication/authorization, derive an `AdmissionKey::new(installation_id,
Some(sink_id))` from the trusted snapshot or delegated context and call `gate.try_acquire(key)`.
Installation IDs are public SDK `ClientId`s: nonempty, at most 256 UTF-8 bytes, without control
characters. Sink IDs are typed, non-nil UUIDs. Construction verifies only these bounds, never
identity, lifecycle, grants or the supplied sink's parent. The caller must establish those
facts. There is no Organization key because the globally unique installation ID already
identifies the scope. The sink counter uses the global sink UUID, independently of its parent;
relabeling a sink with another installation does not bypass that cap.

Use `None` for installation-only operations. They consume global and installation capacity,
without a sink cap. For resource APIs, acquire installation-only capacity after current
installation authentication, finish resource visibility checks, then call
`permit.admit_sink(sink_id)` before sharing the permit. This atomically attaches the sink
without acquiring global/installation capacity twice. The same attached sink is idempotent;
a different/nil sink is invalid and saturation leaves the initial permit unchanged. Drop
releases whichever counters were attached. This supports concealment: no hidden sink ID
needs to enter admission before its visibility is established. A supplied sink is accepted
even if the policy disables the sink cap.
`InvalidLimits`, `InvalidKey` and `Saturated` have static messages without IDs, counts or the
particular exhausted scope. No public active-registry diagnostics are exposed.

Keep the returned `AdmissionPermit` alive through all admitted work. It is `Send + Sync` and
can be wrapped in `Arc` when a supervisor must retain capacity until a child is killed and
reaped. Only the final shared permit owner releases capacity. Normal return, error return,
future cancellation and panic unwinding release via `Drop`; process abort does not run Drop.
Cloning the gate does not clone a permit or reserve extra capacity. Idle keys are removed on
last release. Each map contains at most the configured global number of active keys; map
allocation may retain capacity up to its previous bounded high-water mark. Credentials,
request bodies and results are never stored.

This is neither authorization nor a durable quota, billing control or distributed lease. A
permit establishes no delivery guarantee, retry policy or cancellation of downstream work.
Consumers remain responsible for deadlines, payload/result bounds, request cancellation and
supervised cleanup. Acquire separate pre-authentication body/transport capacity where needed;
unverified caller-supplied IDs must not determine this gate's tenant scope.

## Validation

```sh
cargo test -p o11y-admission
cargo clippy -p o11y-admission --all-targets -- -D warnings
RUSTDOCFLAGS='-D warnings' cargo doc -p o11y-admission --no-deps
```

Tests use competing OS threads for each cap, independent installations and global sink keys,
clone/Arc ownership, pending-future cancellation, error/unwind cleanup, 10,000 sequential keys
concurrent stress and staged-upgrade races with private counter-invariant checks. No Tokio dependency, network,
PostgreSQL, cloud service or benchmark is needed by the gate. Public domain ID types reuse
`o11y-model`; its existing transitive graph is unchanged. These tests qualify gate mechanics,
not HTTP/gRPC integration or production capacity.
