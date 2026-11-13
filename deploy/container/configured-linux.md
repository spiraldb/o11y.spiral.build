# Historical configured Linux intake qualification

> Historical qualification: recorded runs used per-sink token audiences. Current fixtures
> request the application origin and explicitly route gRPC with `x-o11y-sink-id`. A fresh run
> is required to qualify the static-audience migration.


`qualify_configured.py` reproduces a historical proof with a pinned Linux arm64 backend image
that packaged the token-file helper. For current deployments, follow the
[stock Collector credential guide](../../docs/collector-credentials.md). The historical harness
creates one uniquely named Spiral Organization fixture, three stable customer Tables, a disposable
committed-migration PostgreSQL database, and an owned stock Collector/TLS proxy.
It tests actual configured intake/publication, not the default health shell.

The [durable evidence](configured-linux-evidence.json) records the exact backend image/source,
qualifier and harness source hashes at execution, SDK pin, public configuration checksums,
Table/version IDs, row counts, renewal observations and cleanup results. The backend artifact
is from `2b9b920`; the host SDK oracle/seed helper was built on `ccd17a1`. Later admission changes
are outside this checkpoint. No browser OAuth or positive delegated-human query is qualified.
The official Go worker is packaged and its optional path configured, but ingestion does not
exercise a successful authenticated interactive evaluator request.

## Run explicitly

Prepare the pinned public SDK source as described in [the container reference](README.md).
The exact cached backend image and pinned PostgreSQL, Collector and nginx images must be
available locally; the harness checks Linux arm64 before creating resources. Use the normal
public SDK login for fixture administration. An expired login must be refreshed through the
SDK's normal workflow; this harness does not implement a login or credential refresh system.

```sh
CARGO_UNSTABLE_BINDEPS=true cargo build -p o11y --example qualify_linux_runtime
uv run deploy/container/qualify_configured.py \
  --organization-id YOUR_EXPLICIT_ORG_ID \
  --qualifier "$PWD/target/debug/examples/qualify_linux_runtime"
```

The command intentionally creates real, bounded resources under a fresh owned Project and
its Project-only installation grant. It never updates an existing Application/Project grant.
It prints the owned state/fixture paths and static progress, never keys, tokens, database DSNs,
raw subprocess failures or Docker `Config.Env`. Its manifest and incremental `resources.json`
retain immutable container IDs, volume/network ownership labels and creation history.

## Composition and authority

The backend shares the **owned PostgreSQL network namespace**. Its database DSN uses
`127.0.0.1:5432`; the host seed helper uses a random loopback-only published database port.
This exercises the existing loopback-only plaintext policy without weakening remote TLS
restrictions. The public state adapter migrates the database and seeds a `NamedSink` with
three exact Table IDs, locators, immutable revision 1 and the real fixture producer allowlist.
No hand-written schemas or SQL sink records are used.

Application and producer JWKs are copied into separate owned secret volumes by an owned
preparation container, chmod 0600/chown UID 65532, with 0700 directories. The backend mounts only
the Application volume read-only. The Linux renewal helper mounts only the producer volume
read-only and owns its writable token directory. Collector runs as UID 65532 and mounts the
**whole token volume read-only**, not a frozen single file or either JWK. DSN/password env files
are private mode 0600 and passed by path, never as build arguments. No image is rebuilt/pushed.

Stock contrib Collector 0.139.0 receives official OTLP protobuf through two loopback-only HTTP
receivers. Its separate ordinary OTLP/HTTP and OTLP/gRPC exporters send all three signals via
an owned nginx 1.29.3 TLS proxy with an ephemeral trust certificate. The gRPC exporter uses the
standard service paths with TLS/file credentials. Both exporters use the stock bearer-token
extension, no compression, no batch processor, no sending queue and no retry. This controls
one-shot evidence and does not qualify a persistent Collector queue or failure recovery.

Only the Linux helper writes/replaces the watched token. Private host copies are used solely
for producer-negative/original-expiry probes and never override the helper or Collector file.
The original token is accepted with a valid empty OTLP request, then denied 401 after a
100-second observation. The latest file must differ, the helper must remain alive, and the
unchanged Collector must publish new **nonempty** data after that expiry and a graceful backend
restart. Static log counts are diagnostics, not a token-lifetime or authorization oracle.

Host SDK credentials seed Tables and independently read results using renewable **installation**
authority. That is an explicit mechanics oracle, not a replacement for delegated interactive
credentials. The producer is required to receive 401 from generated `O11yClient.get_sink`, and
a wrong-sink audience must receive 401. There is no successful personal/installation API query.

## Data and observed result

Each phase sends one log, one span with event/link context, and eight raw metric points covering
all five families through each exporter. Distinct per-phase/transport native service markers
prevent duplicates from masking missing results. The independent public SDK reader checks exact
Table identity, native service filtering before its limit, native timestamps/names/numeric bits,
revision 1, and exact multisets of known official protobuf/context bytes. A present numeric
payload on a stale point remains raw data; its flag marks it ignored, while an absent payload
is null. Raw protobuf framing/unknown future fields, histogram arithmetic and rollups are not
part of this oracle.

On 2026-11-08 the final run passed with **4 logs, 4 spans and 32 metric points (40 rows)** across
the initial and restarted phases. The original credential changed from actual admission 200 to
401, the helper remained running, the token changed, and four renewal messages were observed.
The Collector instance was unchanged while the backend restarted; PostgreSQL retained routing
and every append reached the same three stable Tables. Independent reads matched all expected
rows after publication. This is a bounded functional proof, not a crash, throughput, physical
scan-byte/RSS, production database transport or chart-rendering qualification.

Two earlier attempts were stopped and fully cleaned: the first exposed an incorrect new oracle
expectation for present stale numeric payloads; the second completed initial publication/oracles
but stopped at an overly specific renewal-log count assertion. The final criterion uses actual
credential admission, file change, process liveness and effectful post-expiry publication.
Fewer than 500 total rows were written across all attempts; no ambiguous export was resent.

## Cleanup and checks

Every local mutation/removal checks the exact recorded ownership label. Containers are created
and recorded before starting, so a failed start still has a cleanup handle. Runtime containers
and the network stop first. Public SDK cleanup previews then deletes/deactivates only the owned
fixture and verifies the exact Project/Application/installation/Workload each return 404.
Only then are secret volumes and generated private key/token/certificate/env directories removed.
If ownership or cloud verification fails, private material/IDs are retained for operator review;
unknown resources are never pruned. Nonsensitive proof and empty manifests remain. Project
removal is lifecycle deletion, not immediate physical object-storage garbage collection.

The final run completed all four public 404 checks, removed all owned containers, network and
volumes, and destroyed private material. No GCP operation, image push or external notification
was performed. The credential-free policy tests use only the Python standard library at import;
cryptography and public SDK loading are lazy and used only by the opt-in run:

```sh
python3 -m unittest discover -s deploy/container -p 'test_*.py'
CARGO_UNSTABLE_BINDEPS=true cargo test -p o11y --example qualify_linux_runtime
CARGO_UNSTABLE_BINDEPS=true cargo clippy -p o11y --example qualify_linux_runtime -- -D warnings
```

Seven policy tests passed, including partial container/volume creation, ownership refusal,
redaction and private files. The official stale fixture oracle regression and scoped Rust
clippy/build passed. Python formatting/lint passed. Broader Rust/UI suites were not repeated
for this fixture harness.

The exact live-tested harness/helper are retained in commit
`f7849f258f7f77bed3c9293b55540b28098c904a`; the evidence hashes refer to that version.
A subsequent preflight-only follow-up checks that the dynamic module loader and recorded
fixture path are present. Those guards do not change the qualified successful path; scoped
policy tests and Python type checking validate the follow-up without another cloud run.
