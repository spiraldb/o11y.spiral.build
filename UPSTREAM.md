# Upstream requests for Spiral

Platform gaps found while building the observability apps. The owning epic is
[spiraldb#9790](https://github.com/spiraldb/spiraldb/issues/9790); existing platform
work keeps its original epic ownership. Native tasks under #9790 track the requests
specific to this app. Keep app adoption separate from an unimplemented platform feature.

Reviewed 2026-11-07 against local app commit `e3dc0d9`, Spiral source at `effb33017e`,
and current GitHub issue/PR state. The review began on `spiral-sdk==0.16.59`.
Development now uses the local editable SDK (`0.0.0+dev`) from Spiral commit `effb33017e`,
selected through the ignored `.upstream/spiraldb` link and the relative uv source override.
The user explicitly approved local uv/Cargo path dependencies during development; replace
the override with a selected released SDK before release. The Rust workspace already
uses local paths for its SDK/runtime crates; no Cargo manifest change was needed.

The SDK upgrade passed the original 129 app tests and four SDK credential/token tests
against local fake servers. The query-correctness implementation now uses native exact
predicates and named JSON extraction, with obsolete prefilter tests retired and native
regression coverage added. `Client.installation` and `AppTokenVerifier` are available;
the app still uses its custom OAuth code. Volume-backed service calls, production rollout and Grafana remain unverified.
A merged PR below is evidence of source availability, not a published SDK version or
production deployment. The GitHub o11y repository was empty at review time; the app
source and these documents are local and have not been published by this review.

## Open platform requests

| Request | Tracking | Current boundary and app fallback |
|---|---|---|
| Automatic Table maintenance owned by Arbor | [#9788](https://github.com/spiraldb/spiraldb/pull/9788), under [#9524](https://github.com/spiraldb/spiraldb/issues/9524) | Draft, not merged. It requires the Automation migration/removal first. Resource-owned maintain-now routes already merged in [#9786](https://github.com/spiraldb/spiraldb/pull/9786); do not confuse manual submission with automatic policy. The app still tries an Automation and falls back to periodic `Table.maintain()`. |
| Table sort order and Python write-order declaration | [#9780](https://github.com/spiraldb/spiraldb/issues/9780) | Open. Arbor has layout/order machinery; the missing piece is its public contract/SDK access. Target: one Table per sink with `ts`-sorted batches. Current code still sorts daily batches by `(service_name, severity_number, ts)`. |
| Safe reclamation of old versions/files | [#9547](https://github.com/spiraldb/spiraldb/issues/9547), ADR 075 | Open. Logical row expiry, delete materialization and physical reclamation are separate. The target app runs scheduled filtered deletes; the current job drops day-table names. Neither a drop nor a delete proves bytes have been reclaimed. Age-only bucket lifecycle rules cannot determine reachability and are not a safe substitute. |
| Installation-scoped app configuration | [#9825](https://github.com/spiraldb/spiraldb/issues/9825) | Newly filed design task. Decide platform configuration storage versus an app-owned store, including isolation, limits and uninstall behavior. Sink storage is not implemented; environment variables describe one installation/Project today. |
| App-initiated Project/Workload setup | [#9826](https://github.com/spiraldb/spiraldb/issues/9826) | Newly filed design task. Studio should collect authorized Project/Workload choices and return bound results to the app. Manual setup/deep links remain sufficient for the first sink; the app's setup pages do not exist yet. |

Native expression evaluation can refine a declared nullable boolean to a non-null array,
causing an SDK stream-schema panic: [#9827](https://github.com/spiraldb/spiraldb/issues/9827)
tracks the isolated reproduction. The app explicitly normalizes nullable string operands
to a non-null dtype and passes the scan/tail regression cases; this is not a blocker for
its supported expressions.

## Merged platform work the app still needs to adopt

These are no longer requests for the platform to add the original capability. Keep the
workaround until the chosen wheel and deployed services have been verified together.

| Original problem | Landed evidence | Remaining app work |
|---|---|---|
| Embedded ScanDAL table writes fail with `missing field 'message'` | [#9765](https://github.com/spiraldb/spiraldb/pull/9765) closed [#9742](https://github.com/spiraldb/spiraldb/issues/9742); read-binding cleanup [#9777](https://github.com/spiraldb/spiraldb/pull/9777) | Local SDK rebuilt and local native-table scans verified. Verify embedded reads/writes on a Volume Project before switching `O11Y_SCANDAL_URL`; the app still defaults to hosted ScanDAL. |
| Python app/installation authentication and renewal; missing host-identity features; opaque service errors | [#9766](https://github.com/spiraldb/spiraldb/pull/9766) closed [#9764](https://github.com/spiraldb/spiraldb/issues/9764) | Use `app = spiral.Client()` and `app.installation(id)` through the shared credential chain. Delete the custom metadata/OAuth exchange and client rebuilding in `identity.py` after SDK adoption. Installation IDs remain runtime configuration. |
| Apps cannot be token audiences or verify Spiral callers | [#9784](https://github.com/spiraldb/spiraldb/pull/9784) closed [#9782](https://github.com/spiraldb/spiraldb/issues/9782), ADR 077 | Register app prefixes and Workload sink audiences; integrate `AppTokenVerifier`, then check the exact sink audience, Workload `sub` and installation `inst` before enqueue. Existing installations must be re-registered; Workloads need their Organization registration. No sink verification/routing exists in this app yet. |
| Stock Collectors cannot mint tokens with a registered Workload key | [#9787](https://github.com/spiraldb/spiraldb/pull/9787) closed [#9785](https://github.com/spiraldb/spiraldb/issues/9785) | Qualify `oauth2client` JWT-bearer minting and renewal against the deployed auth service with the sink URL as resource. A token-file sidecar is no longer the required platform design. |
| SPQL has no regex predicate or JSON member getter | [#9768](https://github.com/spiraldb/spiraldb/pull/9768); remaining acceptance [#9762](https://github.com/spiraldb/spiraldb/issues/9762) | Locally implemented: whole-string regex via `spql.str.matches`, line regex via `spql.str.contains(..., regex => true)`, and named top-level JSON fields via `spql.json.get`. Supported predicates run before top-k/aggregation; tail uses the same prepared expressions. Hosted service qualification remains. SQL filtering follow-up [#9767](https://github.com/spiraldb/spiraldb/issues/9767) does not block this app's direct `Table.scan(filter=...)`. |
| Backend-only apps require dummy redirect URIs | [#9761](https://github.com/spiraldb/spiraldb/pull/9761) | Remove the bootstrap's dummy callback after deployed API verification. A later browser sign-in UI will need real redirect URIs. |

### Query correctness — implemented locally

All supported predicates now execute before scan top-k and aggregation. The fixed
`4 * limit` over-fetch and 1,000,000-row Python metric fallback are removed. Native
regressions cover sparse negative regex matches in both directions, anchored label regex,
newline-search behavior, null labels, named JSON filtering/grouping, and tail parity.
Aggregation overflow is a 400 query error rather than a successful partial count.

JSON support is explicit top-level extraction, for example
`{} | json status="status" | status="500"`. Extracted values are text and are available
only after their stage; missing/null/non-object/malformed JSON yields absent values.
Bare automatic `| json`, `| logfmt`, nested paths and numeric coercion of text labels
return 400. This is a supported subset, not Loki's automatic field discovery or
`__error__` pipeline. See [the query reference](apps/logs/README.md#query-service).

Validation: 119 app tests pass, including native regressions and HTTP 400 checks. The
retired prefilter/plan-shape tests were replaced with behavioral coverage. Lint and
format checks pass. Scoped `ty==0.0.95` checking still reports seven pre-existing errors
and one deprecation warning; comparison with the source at HEAD found no new diagnostics.
The change remains local and uncommitted. #9762 still tracks hosted/Volume qualification
and SQL filtering (#9767); local correctness is not a deployment claim.

## Other platform dependencies

- **Durable HTTP/OTLP ingestion:** [#8637](https://github.com/spiraldb/spiraldb/issues/8637)
  (ADR 074) owns durable acceptance, recovery and producer retries. It may replace the
  Pub/Sub/batch-publication stand-in. It explicitly excludes live-buffer tail reads, so
  the app's tail transport still needs its own solution. The current app acknowledges
  after publication but can duplicate rows on redelivery; it has no exactly-once claim.
- **Payload placement:** the destination Table belongs to the customer Project, but the
  current Collector also sends OTLP payloads to the app's GCP Pub/Sub topic and its debug
  exporter. This is not a guarantee that telemetry stays exclusively in customer storage;
  #8637's placement qualification is relevant before offering such a profile.
- **Studio views/charts:** [#9231](https://github.com/spiraldb/spiraldb/issues/9231).
  Grafana remains the implemented UI integration. Generic user-code Automations are not
  a promised replacement for alert evaluation under ADR 076; app/Grafana evaluation stays
  until a supported resource-owned capability is defined.
- **Python client naming:** [#9771](https://github.com/spiraldb/spiraldb/issues/9771) and
  [#9772](https://github.com/spiraldb/spiraldb/issues/9772) remain open naming follow-ups,
  not missing credential capabilities.

## Deferred proposals and open design

These are not established blockers for a correct single-sink logs path.

- **Variant/shredded attributes:** JSON strings remain the implemented long-tail format.
  No dedicated owning issue or implementation was verified for end-to-end SPQL and
  DataFusion variant/path support. The earlier statement that this was in progress
  separately was unverified. Establish ownership and compatibility before replacing it.
- **Shared split-result cache:** the app currently caches by table version and scan plan.
  `splits()`/`read_work` are an integration seam, not evidence of a hosted shared cache.
  [#8618](https://github.com/spiraldb/spiraldb/issues/8618) is managed storage ownership,
  not a scan-cache issue. No dedicated shared-cache task was verified. Qualify immutable
  cache identity, caller isolation and actual cache benefit before committing this scope.
- **Additional string sketches:** manifest/file statistics already support scan pruning
  (`arbor/arbor-table/src/scan_pruning.rs`). Do not request min/max as though it were absent.
  Bloom/sketch indexing needs a measured incremental case; no dedicated task was verified.
- **Additional app token grants:** first-party CLI/SDK user-to-app calls, app-to-app calls
  and app-defined scopes remain follow-ups outside #9784. Closing #9782 did not implement
  them. Offline SDK verification resolves the current verification need; introspection
  and early revocation are separate design choices (app tokens can live up to 15 minutes).
  A Workload `project_id` claim is not needed for an exact sink/Workload binding.

## Resolved requests and recorded decisions

- Installation availability markers and the minimum Table-write grant were fixed by
  [#9759](https://github.com/spiraldb/spiraldb/pull/9759). Table writes keep needing
  `projects:read`, `catalog:read`, `catalog:write`, `tables:read`, `tables:write`
  (Nick, 2026-11-06); do not reopen scope implication as a blocker.
- Regranting an existing Project role succeeds and restores a revoked grant in
  `spiraldb/services/authz/src/grants.rs` (`grant_role_in`); it updates grant metadata.
  That resolves the bootstrap behavior question, without claiming concurrent calls
  are an atomic upsert or that documentation was added in this review.
- `gcloud run worker-pools deploy --clear-secrets` is a deployment-script observation,
  not a Spiral feature request.
