# Query execution host

`QueryHost` runs the pinned [official Prometheus CLI worker](../../adapters/prometheus/README.md)
over the public SDK's complete, bounded metrics input reader. It is an execution-host library,
not an HTTP API, query engine fork or control-plane service.

Construct one long-lived `QueryHost::new(absolute_executable_path)` and share its clones. Its
two-request semaphore covers planning, source reads and evaluation. The caller must perform
current Application/installation and operation admission. Interactive evaluation supplies the
current delegated user ∩ installation SDK `Project`; an explicitly authorized background role
may supply its renewable installation Project. The library never obtains or swaps credentials.
`QuerySource` carries the expected immutable sink snapshot, metrics binding and
branch/path locator. These are consistency checks, not resource authorization grants; SDK
reads enforce the supplied caller's actual Table access. There is no installation fallback.

`execute_range(project, source, RangeQuery)`:

1. Validates bounded range options and obtains an official plan from the explicit worker.
2. Verifies protocol V1, engine `prometheus-v0.316.0`, mapping `otlp-underscore-suffix-v1`,
   query SHA-256 and exact range options. Engine-derived inclusive millisecond source bounds
   are passed to the existing reader's checked half-open nanosecond conversion.
3. Opens ONE immutable `PinnedMetricsSource`, checks its actual stable Table identity and
   exhausts the native sink/raw-name/time selection and optional exact resource-service selection. Empty selections use the reader's bounded
   descriptor fallback on that same version. The reader is lowered to 20,000 points/metadata
   records and 8 MiB protobuf input; overflow never becomes a partial result.
4. Sends only the complete official OTLP protobuf to `eval` stdin, with the same query/options
   and explicit `--complete-input`. One raw metric name is supported; descriptor translation
   and selector alias checks remain the official worker's responsibility.
5. Parses a standard successful Prometheus matrix into typed domain series. Bounded warnings/infos are retained for callers to display;
   other result kinds, malformed values, off-grid/unsorted timestamps and protocol mismatches
   fail closed. The result includes exact Table/version and protocol/engine/mapping provenance.

`execute_instant(project, source, InstantQuery)` evaluates one exact millisecond through the
worker's official `NewInstantQuery`. `InstantResult` includes exact Table/version and
protocol/engine/mapping provenance, complete output labels, timestamp/value strings and bounded
warnings/infos. Only vectors are supported by this alert-oriented path; valid scalar/string/
matrix results return Unsupported, while malformed or mismatched output returns Corrupt.
Duplicate label keys or label sets, wrong timestamps, bad values and exceeded output limits
fail without partial results. Empty vectors remain successful empty results.

This path always plans and opens/reads the complete pinned source, including literal expressions
such as `vector(0)`. It shares range admission, deadlines, input limits and child cancellation/
reaping. It does not synthesize an instant from a range or implement threshold math. Samples
with zero, negative zero, NaN or infinity remain present; conventional Prometheus alerts use
vector presence, not a second nonzero test. Service selection has the same nonempty exact
native semantics as ranges. This is a Rust execution primitive: the app's HTTP API/UI still
expose ranges, and durable rule definitions/state/workers/notifications remain Task #15.

`describe(project, source, raw_metric_name, deadline)` uses a zero-point window to exhaust
complete bounded same-version metadata and invokes the official worker `describe` command.
`describe_selection(project, source, MetricQuerySelection { raw_metric_name, service_name },
deadline)` applies the same optional service scope to descriptor discovery. The original
`describe` method remains an unfiltered convenience wrapper. `RangeQuery.service_name` uses
this same native universe. `Some` must be nonempty and at most 1,024 UTF-8 bytes; matching is
literal and case-sensitive, and null does not match. This is resource `service.name`, not an
inferred PromQL `service_name` label: official translation and point-attribute collisions can
make those different. The service scope is applied to both native point and metadata scans
before limits, and never rewrites the worker's PromQL or arguments.

The host verifies protocol/engine/mapping/name and descriptor shape, returning sorted aliases plus
exact Table/version provenance. It does not implement a second name translator.

Evaluation uses signed Unix milliseconds, parsed from decimal JSON without a binary floating
point intermediate. Current worker V1 rejects negative requested evaluation times; negative
engine lookback bounds are supported by the reader's unsigned OTLP-domain conversion. Numeric
values remain official Prometheus float64 strings (`NaN`, `+Inf`, `-Inf`, finite values), not
raw OTLP int64 or NaN-payload fidelity. Worker-supported families, name aliases, duplicate
handling and unsupported cases are documented in its README; this library adds no evaluator.

## Process boundary and limits

The executable is trusted operator configuration. No shell, credential discovery, process
pool or cross-request cache is used. `env_clear` forwards no parent app/DB/user environment;
stdin contains metrics only. Query text is an argument, so deployments must restrict process
inspection. This is credential hygiene, not an OS sandbox. Filesystem/network isolation,
process memory limits, executable integrity and runtime packaging are host responsibilities.

One deadline covers permit waiting, plan, SDK reads and eval, capped at 20 seconds. Output is
bounded to 4 MiB and stderr to 4 KiB while stdin and both output streams are driven concurrently.
A detached Tokio supervisor owns each child: request cancellation closes its cancellation
channel, then it kills and reaps the process. A child retains the shared permit until reaped,
including cancellation during stdin write or output drains. Keep the Tokio runtime alive for
this cleanup during host shutdown. There are no shell grandchildren to manage in the official
worker. Deadline/output failures cannot return partial success or include raw stderr in errors.

`QueryError` provides static invalid/unsupported/not-found/budget/unavailable/deadline/corrupt
categories mapped by the [generated app API](../../docs/metrics-evaluation.md). Reader authorization denials retain concealment.
Limits bound accounted input/results, not physical bytes scanned or hard RSS. SDK Arrow batch
allocation and protobuf/JSON temporary allocations retain the complete reader's documented
limits. No live query, human OAuth, deployed runtime or performance claim is made here.

## Validation

```sh
# Run from repository root after adding this crate to the workspace.
CARGO_UNSTABLE_BINDEPS=true cargo test -p o11y-query
(cd adapters/prometheus && go build -o /private/tmp/o11y-prometheus .)
O11Y_TEST_PROMETHEUS_WORKER=/private/tmp/o11y-prometheus \
  CARGO_UNSTABLE_BINDEPS=true cargo test -p o11y-query real_worker -- --ignored
```

Four explicit opt-in tests execute the real Go CLI. Three instant cases check vector
comparisons (including present zero), exact float strings, filtered empty vectors, reset-aware
rate/staleness, unsupported result kinds, and source-binding/admission/deadline validation.
The existing range control also remains covered. Ordinary instant tests check strict protocol
values/labels/timestamps/annotations. The constant-vector source test uses invalid bindings;
a valid-binding remote authorization/positive instant run was not newly performed.

The original opt-in test executes the real Go CLI plan/eval over official typed OTLP input,
checks range source bounds, plan mismatch rejection, exact millisecond output/negative zero,
unrelated selector denial, and real metadata describe/nonempty-input refusal. Ordinary tests isolate process behavior with private temporary
Python children: environment clearing, EOF, closed stdin, stdout/stderr overflow, deadlines,
cancellation, reaping and error redaction. They use no SDK network credentials/resources.
The complete pinned SDK reader has its own independent qualification; the tests here do not
substitute a mock for a claimed live delegated end-to-end query.

On 2026-11-08 the six focused tests passed, including the explicit real CLI test built
from worker commit `fee9cd1`. Scoped all-target clippy with warnings denied, strict rustdoc,
crate dependency cleanup, licenses/bans and audit passed. Audit retained only the existing
allowed `paste` unmaintained warning. A temporary workspace member and generated lock entry
were used for these checks and excluded from this crate's commit; no live resource was used.

The integrated [public-SDK range proof](../../docs/metrics-range-qualification.md) records
actual immutable-source execution separately from the isolated lifecycle tests above.
