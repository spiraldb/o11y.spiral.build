# Spiral platform integration

The application implementation is owned by
[Epic #1](https://github.com/spiraldb/o11y.spiral.build/issues/1).
The old [prototype epic](https://github.com/spiraldb/spiraldb/issues/9790) is superseded.
This page identifies reusable platform ownership; current status and acceptance belong to the
linked native issues, not a duplicate roadmap in this repository.

## Existing capability and qualification

Schema evolution and cheap column appends were delivered through
[#8673](https://github.com/spiraldb/spiraldb/issues/8673). Integrate the public SDK's schema
changes and column-write/attachment paths; do not reinvent them. Installed-SDK qualification
is owned by [#9528](https://github.com/spiraldb/spiraldb/issues/9528).

Installation grants, delegated authorization, app-audience Workload tokens and SDK verification
provide the identity foundation. Source merges, released packages and deployed services are
different facts; the app's integration tests must verify its selected SDK/server pair.

Manual resource maintenance exists. The target is Table-owned policies; at planning time,
[PR #9788](https://github.com/spiraldb/spiraldb/pull/9788) is draft/open under
[#8621](https://github.com/spiraldb/spiraldb/issues/8621) and
[#9524](https://github.com/spiraldb/spiraldb/issues/9524). Do not substitute an app maintenance
scheduler or claim the draft contract is deployed.

## Platform owners

| Capability | Existing issue ownership |
| --- | --- |
| Installation-associated configuration | [#9825](https://github.com/spiraldb/spiraldb/issues/9825) |
| Guided privileged Project/Workload setup | [#9826](https://github.com/spiraldb/spiraldb/issues/9826) |
| Public Table layout and write ordering | [#9780](https://github.com/spiraldb/spiraldb/issues/9780) |
| Durable ingestion/publication | [#8637](https://github.com/spiraldb/spiraldb/issues/8637), [#8638](https://github.com/spiraldb/spiraldb/issues/8638), [#9718](https://github.com/spiraldb/spiraldb/issues/9718), [#9719](https://github.com/spiraldb/spiraldb/issues/9719) |
| Safe physical reclamation | [#9547](https://github.com/spiraldb/spiraldb/issues/9547), [#9720](https://github.com/spiraldb/spiraldb/issues/9720), [#9721](https://github.com/spiraldb/spiraldb/issues/9721) |
| Additional-Table enrichment contract/lifecycle/maintenance | [#8739](https://github.com/spiraldb/spiraldb/issues/8739), [#9531](https://github.com/spiraldb/spiraldb/issues/9531), [#8740](https://github.com/spiraldb/spiraldb/issues/8740), [#8741](https://github.com/spiraldb/spiraldb/issues/8741) |
| Durable authenticated usage | [#9525](https://github.com/spiraldb/spiraldb/issues/9525), [#9534](https://github.com/spiraldb/spiraldb/issues/9534), [#9535](https://github.com/spiraldb/spiraldb/issues/9535) |
| External contract compiler/server transport packaging | [#9828](https://github.com/spiraldb/spiraldb/issues/9828) |
| Native evaluation nullability correctness | [#9827](https://github.com/spiraldb/spiraldb/issues/9827) |

The user's latest direction makes enrichments additional-Table-backed aligned column appends.
Older private-Enrichment APIs are not automatically the final public representation.
The app integration task [#14](https://github.com/spiraldb/o11y.spiral.build/issues/14) qualifies
coverage, row identity, old snapshots and maintenance without rewriting raw telemetry.

## Temporary adapters and release boundary

PostgreSQL is the initial app configuration store; browser sessions use the public SDK. Publication-state machinery is optional
for later asynchronous ingestion, not a prerequisite for synchronous publish-before-ack. The standard
collection path remains OTel SDKs and the stock Collector, including its persistent export queue.
The NATS JetStream harness qualifies an optional backend-buffer candidate; no broker-specific
app adapter is selected. Prefer managed Spiral ingestion for durable backend acceptance when
available. Until then, acknowledgments require qualified Spiral publication or qualified backend
append. Collection retry queues and regional durable acceptance have different failure models.

Local Cargo/uv paths are authorized during development. Pin the selected source and record
actual tested versions. Generic contract tooling and Axum transport must become independently
consumable before claiming a standalone released app. Linux images require explicit Linux
source/artifact inputs, not a host symlink or macOS wheel.

No GCP deployment before Monday, 2026-11-09, and renewed login. Local Orb tests and bounded
Spiral Organization fixtures are authorized. Do not infer production durability, pricing or
physical-retention convergence from local query success.
