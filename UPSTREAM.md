# Upstream requests for Spiral

Things the o11y apps need from the platform, found while building them. Each entry says
what we hit, where, and what would fix it. Nick triages these; delete entries once they
ship.

Status (2026-11-06): the platform side is tracked by epic
[spiraldb#9790](https://github.com/spiraldb/spiraldb/issues/9790). The Python SDK credential paths, platform identity features and
error detail are in [spiraldb#9766](https://github.com/spiraldb/spiraldb/pull/9766); the
installation docs in [#9759](https://github.com/spiraldb/spiraldb/pull/9759); optional
redirect URIs in [#9761](https://github.com/spiraldb/spiraldb/pull/9761); embedded
ScanDAL writes in [#9765](https://github.com/spiraldb/spiraldb/pull/9765) and
[#9777](https://github.com/spiraldb/spiraldb/pull/9777); regex and JSON functions in
[#9768](https://github.com/spiraldb/spiraldb/pull/9768). Maintenance and app-caller
authentication were redesigned rather than patched: ADR 076 (resource services own
automation policies; Tasks is first-party only; a `table:maintain` permission) and
ADR 077 (apps are resource servers; a Workload is admitted by the Organization's
installation plus its own audience list) in
[spiraldb#9775](https://github.com/spiraldb/spiraldb/pull/9775), with implementation
sessions running. Variant support is in progress separately. Decided against: table
writes keep needing `catalog:read` and `catalog:write` beside the table scopes (Nick,
2026-11-06); the five-scope grant in #9759 is the documented minimum.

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

- **Table maintenance must need only table scopes.** An installation with
  `tables:write` cannot set up maintenance for the tables it creates: the writer's
  `spiral.table.maintenance@2` interval trigger is refused with
  `Tasks HTTP 403 Default:PermissionDenied`, and no scope fixes it. `authz-policy`
  maps `TaskSubmit`/`TaskCancel` to `compute:run` and the trigger-management permission
  to no scope at all, so even `compute:read` + `compute:run` fail (verified 2026-11-05
  on `inst_WZ4iO8DFn7bY`). Maintenance is a property of the table, so creating and
  removing its maintenance Automation should be covered by `tables:write`, or the
  platform should maintain every table by default. Nick: redesign planned.
- **Writing a table needs catalog scopes, not just table scopes.** With only
  `tables:read`/`tables:write` (the exact grant in the install-an-app docs example) the
  SDK's write path fails at `project.branch()` with `service call rejected`, because
  branch heads, commits and publishing are `catalog:*` permissions. Either `tables:write`
  should imply the catalog operations a table write needs, or the docs should show the
  real minimum: `projects:read`, `catalog:read`, `catalog:write`, `tables:read`,
  `tables:write`.
- **`SpiralError: service call rejected` hides the cause.** `spiral-contract`'s
  `CallError::Service` is rendered without the service's error code or message in the
  Python SDK, so a scope denial reads the same as any other failure. Include the inner
  error in `str(e)`.

## Apps authenticating their own callers

- **Apps as token audiences.** Today the authorization server only issues tokens whose
  `aud` is a Spiral resource (the API, ScanDAL, a stack): `resource` values are taken
  from the configured clients' and registrar rules' audiences. An app therefore has no
  way to accept a Spiral identity from a machine: a logging agent's Workload token is
  minted for Spiral's API, and presenting it to the o11y collector would be token
  replay. Ask: let a registered Application be an audience, so users (through PKCE),
  Workloads (through their trust policies) and installations (through narrowing) can
  obtain a token *for the app*, and publish the JWKS and OIDC discovery an app needs
  to verify it offline. That is "sign in with Spiral" for machines and the piece that
  lets an agent authenticate to a Spiral app with the Workload it already has.
- **Token introspection or verification for third parties.** The only verification
  API is `workloads.verify_workload_credentials`, which takes a `client_id` and
  `client_secret`, not a token. An RFC 7662 introspection endpoint, or an API that
  verifies a bearer token and returns its principal and project, would do until apps
  can be audiences.
- **Let a Workload's registered key sign its own JWT-bearer grant.** The stock
  OpenTelemetry Collector can mint and refresh OAuth tokens by itself through the
  `oauth2client` extension, but only with the `client_credentials` grant plus a client
  secret (deprecated here) or the RFC 7523 §2.1 `jwt-bearer` grant with an assertion it
  signs using `client_certificate_key`. Spiral's §2.1 grant trusts only issuers with OIDC
  discovery (platform tokens), and a Workload's registered JWK serves only as
  `private_key_jwt` client authentication on `client_credentials` (§2.2), which the
  extension cannot do. Ory Hydra's trusted JWT-bearer issuers carry a `jwk`, so a client
  signs its own assertion: accepting a Workload's registered key the same way, with the
  Workload as `iss` and `sub`, would let a stock Collector (and any OAuth client library)
  obtain `https://o11y.spiral.build` tokens with eight lines of config and no sidecar.
  Until then the agent needs a token file refreshed beside it (`bearertokenauth` with
  `filename` re-reads it on change).
- **Installation-scoped app storage.** Each installation of the logs app configures any
  number of sinks (destination Project and table, retention, promoted attributes), and
  the app needs that configuration from every installation at once to route an agent's
  batch by sink id. The owner project holds only the Application definition, never
  customer configuration, and a customer Project is the wrong place for an index the app
  reads across customers, so sink definitions live in the app's own store in GCP. A
  small key-value store on the installation record, or a per-installation Table the app
  may read with its own identity, would let a Spiral app keep this state without a
  database of its own.
- **App-driven setup flows.** Creating a sink ends with the customer making a Workload
  by hand: an OIDC trust policy for their agents' platform identity and the sink's URL
  (`https://o11y.spiral.build/sinks/<sink-id>`) on its audience list, then copying the
  Workload id back into the sink. An app should be able to start a setup flow on Spiral: redirect the user to Studio
  with a request that names what the app needs (choose a Project from the installation's
  set, create a Workload with these trust and audience settings), let Spiral collect the
  choices and create the records under the user's authority, and redirect back to the
  app with the resulting ids. Until then the sink page shows instructions and a Studio
  deep link.

## Features the apps are standing in for

- **Live ingestion resource (ADR 074).** The ingest gateway, Pub/Sub topic and the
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

- **Granting an existing role.** It is undocumented whether `grant_role` for a principal
  that already holds the role returns `Conflict` or succeeds; idempotent bootstrap scripts
  need to know.
- **`gcloud run worker-pools deploy` secrets.** Not an upstream issue, noted for the
  deploy scripts: `--clear-secrets` is accepted, so a redeploy can drop a stale mount.
