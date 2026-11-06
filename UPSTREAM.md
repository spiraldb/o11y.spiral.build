# Upstream requests for Spiral

Things the o11y apps need from the platform, found while building them. Each entry says
what we hit, where, and what would fix it. Nick triages these; delete entries once they
ship.

## Blocking or worked around

- **Embedded ScanDAL fails `write_table` on new Volume projects.**
  `SpiralError: Scandal:Internal (missing field 'message')` from the PyPI SDK and a develop
  build. Worked around with hosted ScanDAL (`O11Y_SCANDAL_URL`). Filed as
  [spiraldb#9742](https://github.com/spiraldb/spiraldb/issues/9742).
- **Python SDK cannot authenticate as an app or an installation.** `spiral.Client` takes
  a fixed `token` only. The Rust SDK has `trusted_issuer(client_id, source)`,
  `private_key(...)`, `applications()` and `installations().authenticate()`; Python has
  the `apps` resource client but no credential path, so the logs app does the two
  JWT-bearer exchanges by hand (`apps/logs/src/o11y_logs/identity.py`) and rebuilds the
  `Client` before the token expires. Ask: expose the Rust credential chain in Python
  (`spiral.Client(installation=...)` or a `TokenSource` argument), and let a `Client`
  renew its own credential instead of being bound to one token string.
- **Python SDK native core is built without platform identity.** `lang/python/spiral-sdk/
  Cargo.toml` enables `device-auth`, `embedded`, `private-key-auth`, `source-runtime`
  on `spiral-sdk` but not `workload-auth`/`gcp`/`aws`/`kubernetes`, so `SPIRAL_WORKLOAD_ID`
  fails on Cloud Run with "requires the workload-auth feature". Either enable the
  platform features in the wheel or document that Python workloads must use a private key.
- **Docs mark installations as "in development".** `docs-next/content/services/
  applications/install-an-app.mdx` ("Availability") and `set-up-installations.mdx`
  (`status: in-development`) say installations work only where Application management is
  on. They are in production use; the status markers are stale and cost a design detour
  here.

## Features the apps are standing in for

- **Live ingestion resource (ADR 074).** The Collector gateway, Pub/Sub topic and the
  micro-batching writer exist only to turn a stream into `Table.append` commits every 15 s.
- **Partition TTL and version garbage collection (ADR 075).** Retention is a Cloud
  Scheduler job that drops whole day tables; whether that frees files on a platform Volume
  is still unknown. Customer buckets need a lifecycle rule as a backstop.
- **Hosted scan fleet with a split-result cache (#8618).** The query service caches per
  table version in process; fragment-keyed caching needs the SDK's `read_work` path.
- **Studio charts (#9231).** Grafana's Loki datasource is the UI until Studio can draw a
  `count_over_time` by label.
- **Sorted and partitioned writes.** Day tables sorted by `(service_name,
  severity_number, ts)` are the app's doing; the platform writes unpartitioned and
  unsorted. Time-range pruning on `ts` inside a day table is unverified.

## SPQL

- **Variant type.** Vortex has `variant` and `parquet-variant` (shredded) arrays; SPQL and
  the DataFusion path do not expose them, so the attribute long tail is a JSON string.
  Path extraction over a shredded variant column is the single feature that would replace
  "promoted attributes" as a schema change with a per-table layout choice.
- **Text functions.** No regex match, no JSON extraction. LogQL `|~` and `| json` cannot
  be pushed down; the app evaluates them after the scan.
- **Per-fragment sketches.** Bloom or min/max sketches over string columns in manifest
  statistics would let a label filter skip fragments without reading them.

## Smaller

- **Backend-only apps must register a redirect URI.** `services/apps` requires 1 to 20
  `redirectUris` even when an app only authenticates through `jwtBearerIssuers` and never
  signs a user in. The bootstrap registers `http://localhost:8080/callback` as a dummy.
- **Can an installation token create Task triggers?** The docs say an Application token
  cannot create Automations. The writer creates a `spiral.table.maintenance@2` interval
  trigger per day table; if the installation cannot, maintenance needs another owner
  (ideally the platform's own default maintenance for every table).

- **Granting an existing role.** It is undocumented whether `grant_role` for a principal
  that already holds the role returns `Conflict` or succeeds; idempotent bootstrap scripts
  need to know.
- **`gcloud run worker-pools deploy` secrets.** Not an upstream issue, noted for the
  deploy scripts: `--clear-secrets` is accepted, so a redeploy can drop a stale mount.
