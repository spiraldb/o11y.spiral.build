# Metric alert rules

The app stores bounded metric alert definitions and evaluation state in its own PostgreSQL
configuration database. Raw telemetry remains in stable customer-owned Spiral Tables. The
portable `rules-worker` process reads those Tables through the public SDK and evaluates the
pinned official Prometheus engine. It does not use first-party Spiral Tasks.

Each rule selects one explicit raw OTLP metric name, an optional exact native `service.name`,
and a PromQL instant-vector expression. All selectors must select official aliases of the
chosen metric. The current complete-input and evaluator budgets still apply; this is not an
unbounded metrics engine or arbitrary cross-metric expression service.

## Configure and preview

The generated application API provides rule create, read, update, delete and per-sink list
operations, a separate evaluation-state read, and a saved-rule preview. Rules have global IDs;
requests addressed by an existing rule ID derive its sink rather than accepting a second
parent ID. A sink holds at most 100 non-deleted definitions.

An interactive operation authenticates the current delegated user and rechecks access to all
configured sink destinations. A mutation additionally requires current metrics Table write
authority, including exact retries and revision conflicts. Rule storage grants no source
access. A producer credential cannot use these operations, and no operation falls back to the
installation's broader authority.

A draft can be evaluated with the generated instant-query operation before saving. Saved-rule
preview evaluates the identified definition revision with the current user's credential. Both
return the actual Table/version, engine/mapping, labels, exact official value strings and
annotations. Preview does not update pending state, schedule background work or deliver a
notification. Even a literal `vector(0)` resolves and reads the authorized complete source.

Intervals range from 15 to 3600 seconds; `for` ranges from zero to seven days. Saving **any**
changed specification, including a rename or enable/disable change, creates a new immutable
definition revision, invalidates an outstanding evaluation lease, and starts fresh evaluation
and pending state. Restarting the worker alone does not reset state. Delete reserves the rule
identity as a tombstone and leaves customer telemetry in place.

## Run the worker

Configure the ordinary Application identity, local PostgreSQL connection and service origins
from [the runtime guide](runtime.md), plus `O11Y_PROMETHEUS_WORKER` pointing to the pinned
credentialless evaluator executable. Then run a separate process:

```sh
CARGO_UNSTABLE_BINDEPS=true cargo run -p o11y -- rules-worker
```

The worker requires complete runtime configuration. It verifies the active Application at
startup, uses renewable installation clients, checks the current installation and admitted
sink, and verifies the expected stable metrics Table identity and Project. It never discovers
a personal credential. Run it separately from the HTTP process to give background queries their
own bounded query host.

One worker admits at most two evaluations at a time and one per installation. A claim waits
at most two seconds. A whole job has a 25-second deadline, with three seconds reserved for
finalization; query execution has at most 20 seconds within that envelope. Shutdown stops new
claims and drains bounded jobs while the runtime remains alive for child cleanup.

PostgreSQL uses its own clock and a 60-second lease. Queries run outside transactions.
Finalization checks the same unexpired lease, definition revision, owner and logical slot, then
atomically records evaluation state and the next due slot. A late, replayed or edited-away
attempt cannot overwrite current state. A crash or ambiguous finalization can repeat work after
lease expiry; this is ordinary lease coordination, not exactly-once execution or a fence on
external Spiral publications. This worker currently publishes no derived data or notifications.

After downtime the next claim evaluates the latest due slot and counts skipped intervals,
rather than replaying an unbounded backlog. Multiple worker replicas coordinate claims through
PostgreSQL, but the two-job/one-installation admission limits are **per process**, not a
cluster-wide budget or fairness guarantee. A corrupt rule or parent configuration is throttled
by a short lease so it cannot permanently block healthy due work. Corrupt persisted evaluation
state fails visibly and is never replaced with a fabricated successful empty result; an
authorized definition edit can deliberately reset that state.

## Read condition and health separately

An output vector's presence activates one instance per complete output label set. Zero,
negative zero, NaN and infinities are still present samples; the expression itself must encode
any desired comparison. A first presence is pending until `for` has elapsed at a later logical
evaluation time, or firing immediately when `for` is zero. Successful absence resolves an
instance. Reappearance after resolution starts a new episode.

Failed, unsupported, unauthorized, incomplete or over-budget evaluation records an error and
preserves previous instances, pending start times and last-success provenance. It does not
impersonate absence. Pending elapsed time across errors or missed slots is not proof of
continuously observed telemetry. Successful ordinary Prometheus staleness can yield absence;
express missing-data alerts intentionally.

Evaluation state reports health (`never`, `ok`, `error`), logical and completion times, missed
slots, last successful source and bounded annotations separately from pending/firing/resolved
condition. An enabled rule without a running worker remains `never`, with a past-due schedule;
it is not shown as a successful evaluation. Disabled rules may be previewed but are not claimed.

At most 1000 instances and two MiB of persisted state are retained. Only resolved history may
be evicted. Too many active label sets or excessive state produces a failed evaluation, never
a truncated successful result. Sample values remain official decimal strings, including `-0`,
`NaN`, `+Inf` and `-Inf`. They have Prometheus binary64 precision, not raw OTLP int64 precision.

## Alertmanager protocol preparation

A pure protocol component prepares Alertmanager v2 alerts from validated evaluation state.
It uses firing time as `startsAt`, stable identities for each rule revision/episode, exact
sample strings and reversible renaming when original labels collide with app identity labels.
Preparation retains the complete eligible set; the encoder enforces one MiB/1000-alert HTTP
batch limits without dropping alerts that need additional batches.

Firing payloads have a three-minute horizon, and resolved payloads remain eligible for resend
for five minutes. A future sender must refresh independently of evaluation intervals, which
can be longer than that horizon. This component supplies payloads; durable intent, destination
authorization, scheduling, retries and delivery remain separate work. The UI continues to show
notification delivery as unavailable.

## Qualification boundary

This slice supplies alert definitions, previews, evaluation and visible state. Notification
delivery, a durable notification outbox, silences, recording-rule writes and production capacity
qualification remain separate work in [Task #15](https://github.com/spiraldb/o11y.spiral.build/issues/15).
A firing condition does not imply anyone was notified. Tests must use local capture destinations
before any explicitly authorized external notification integration. No GCP deployment is
qualified by local PostgreSQL or evaluator tests.

The [real worker proof](rules-runtime-qualification.md) at frozen source `cc9f30e` verifies
stock Collector gauge publication, exact source/labels, pending state across graceful restart,
firing, actual grant denial/recovery, resolution from a second zero-valued point and disabled
state. It uses seeded local configuration and installation reads; delegated-human APIs,
expiry renewal, uninstall during execution and capacity are separate qualification.
