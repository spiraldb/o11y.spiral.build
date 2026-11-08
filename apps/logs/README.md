# spiral-o11y-logs

The logs app: an OTLP writer, a Loki-compatible query service and live tail, all on Spiral.
[DESIGN.md](../../DESIGN.md) is the specification.

## Writer

`python -m o11y_logs.writer` pulls OTLP `ExportLogsServiceRequest` messages from the
`o11y-logs-writer` Pub/Sub subscription, flattens them with `otel_schema.flatten_logs`, and
appends them to one Spiral Table per UTC day (`o11y-logs-YYYY-MM-DD`) at the root of the target
project.

Each message may be gzip-compressed (`content-encoding: gzip`) and either protobuf
(`content-type: application/protobuf`, the default) or OTLP/JSON (`application/json`), as the
Collector's `googlecloudpubsub` exporter sends them. A record without a timestamp falls back to
its observed time, then to the message's Pub/Sub publish time.

### Run locally against the emulator

You need a Spiral project you can write to, and a token from `spiral login` (or `SPIRAL_TOKEN`).

```bash
# Start the Pub/Sub emulator and create the topic and subscriptions.
docker compose -f infra/docker-compose.yaml up -d pubsub-emulator pubsub-init otel-collector

# Run the writer from the repository root.
PUBSUB_EMULATOR_HOST=localhost:8085 \
O11Y_TARGET_PROJECT=<your-project-id> \
O11Y_PROMOTED_ATTRIBUTES=http.route,http.response.status_code \
O11Y_FLUSH_SECONDS=5 \
uv run python -m o11y_logs.writer

# In another terminal, send sample logs through the Collector.
scripts/send-sample-logs.sh
```

Or run the whole stack, writer included, with
`docker compose -f infra/docker-compose.yaml up --build`.

Each flush logs one line such as
`flush {"messages": 120, "rows": 1200, "bytes": 401234, "tables": ["o11y-logs-2026-11-05"],
"duration_ms": 850, "commits": ["..."]}`.

### Configuration

| variable | default | meaning |
|---|---|---|
| `O11Y_TARGET_PROJECT` | required | Spiral project that receives the day tables |
| `O11Y_BRANCH` | `main` | branch the writer publishes to |
| `O11Y_SCANDAL_URL` | `https://scandal.spiraldb.dev` | ScanDAL the Spiral client uses; empty selects embedded ScanDAL |
| `O11Y_PROMOTED_ATTRIBUTES` | empty | comma-separated record attribute keys stored as `attr_*` columns; entries are trimmed and empty ones dropped |
| `O11Y_PUBSUB_PROJECT` | required, `local` under the emulator | GCP project of the subscription |
| `O11Y_PUBSUB_SUBSCRIPTION` | `o11y-logs-writer` | subscription to pull |
| `O11Y_FLUSH_SECONDS` | `15` | flush when the oldest held message is this old |
| `O11Y_FLUSH_ROWS` | `50000` | flush when this many rows are held |
| `O11Y_FLUSH_BYTES` | `33554432` (32 MiB) | flush when the held Arrow data reaches this size |
| `O11Y_MAINTAIN_EVERY_COMMITS` | `40` | submit `Table.maintain()` every N commits to a day table without a maintenance Automation; `0` disables |
| `O11Y_MAX_OUTSTANDING_MESSAGES` | `1000` | Pub/Sub flow control: messages held before pulling pauses |
| `O11Y_MAX_OUTSTANDING_BYTES` | `268435456` (256 MiB) | Pub/Sub flow control: bytes held before pulling pauses |
| `O11Y_LOG_LEVEL` | `INFO` | Python log level |
| `PUBSUB_EMULATOR_HOST` | unset | read by `google-cloud-pubsub`; points the client at the emulator |
| `O11Y_APP_CLIENT_ID` | unset | client ID (`client_...`) of the o11y Application; with `O11Y_INSTALLATION_ID`, the process runs as that installation |
| `O11Y_INSTALLATION_ID` | unset | installation (`inst_...`) to run as; set both or neither |
| `SPIRAL_AUTH_URL` | `https://auth.spiraldb.com` | authorization server whose `/oauth/token` issues the app and installation tokens |
| `SPIRAL_TOKEN` | unset | Spiral credential when no installation is set (local development); otherwise the saved `spiral login` |

A promotion added after a day table exists does not change that table: its rows go in without
the new column until the next day's table is created.

### Spiral identity

With `O11Y_APP_CLIENT_ID` and `O11Y_INSTALLATION_ID` set (the GCP deployment), the process runs
as the o11y Application's installation. `o11y_logs.identity` fetches a Google ID token for the
service account from the metadata server, exchanges it at `$SPIRAL_AUTH_URL/oauth/token` for an
app token and that for an installation token (two RFC 7523 JWT-bearer grants), and rebuilds the
`spiral.Client` five minutes before the token expires. The writer asks for a client per flush,
the query service whenever it opens day tables. Without them, `spiral.Client()` uses
`SPIRAL_TOKEN` or the saved `spiral login`. The process logs which identity it uses at startup.

### Maintenance

When the writer creates a day table it also creates an interval Automation that runs
`spiral.table.maintenance@2` on it every 15 minutes, to coalesce the micro-batch fragments. The
caller needs a user token; an Application token cannot create Automations, and whether an
installation token can is unverified. If the Automation cannot be created, or the table was created by another process or before a
restart, the writer submits `Table.maintain()` every `O11Y_MAINTAIN_EVERY_COMMITS` commits
instead.

### Failure semantics

- **Ack after publish.** A flush appends each day's rows in day order, one commit per day table,
  and acks the flush's messages only after every publish returned.
- **Redelivery.** Any failure nacks every message of the flush, and Pub/Sub redelivers them. If
  one day table published before another failed, its rows are written again: duplicates are
  acceptable for OTLP logs.
- **Publish retries.** `BranchMoved` pins the branch again and publishes the same appended
  version once more, then gives up. `PublishConflict` while creating a day table means another
  process created it first: the writer opens it and appends. `PublishOutcomeUnknown` recovers the
  frozen commit, publishing it again only when it did not land.
- **Undecodable messages** (bad gzip, unknown content type, invalid protobuf or JSON, another
  signal's `ce-type`) are logged and acked, since redelivery cannot fix them.
- **Single writer.** Run exactly one writer per target project (`max-instances=1` on Cloud Run).
  Commits are serial; concurrent writers to one day table would conflict.
- **Shutdown.** On SIGTERM or SIGINT the writer nacks newly arriving messages, flushes and acks
  what it holds while the stream is still open, then stops pulling. Give the process enough
  grace time for one flush.

## Query service

`uvicorn o11y_logs.query.app:app` serves the subset of the Loki HTTP API that Grafana's Loki
datasource uses: `query_range`, `query`, `labels`, `label/{name}/values`, `series` (services
and severities), `index/stats` (zeros), `tail`, and `/ready`. Every route but `/ready` requires
`Authorization: Bearer $O11Y_QUERY_TOKEN` when the token is set; `X-Scope-OrgID` is accepted
and ignored.

Labels are day-table columns: the resource columns, `severity_text` and the promoted `attr_*`
columns. `detected_level` and `level` compare the lowercased `severity_text`, and every stream
carries `detected_level` so Grafana colours lines by level. Unknown column labels return a
400 that lists the valid labels. Named JSON stages can introduce additional query labels.

LogQL subset: stream selectors with `=`, `!=`, `=~`, `!~`; line filters `|=`, `!=`, `|~`, `!~`;
string label filters and numeric comparisons on integer columns (`| severity_number>=17`);
`count_over_time(...[5m])` and `rate(...[5m])`, optionally inside `sum(...)` or
`sum by (labels) (...)`.

Named JSON extraction reads top-level body members:

```text
{service_name="api"} | json status="status", method="method" | status="500"
sum by (status) (count_over_time({service_name="api"} | json status="status" [5m]))
```

An extracted field becomes available to subsequent filters, returned stream labels and
metric grouping. Keys must be top-level identifiers; nested paths, automatic bare
`| json`, `| logfmt` and other unimplemented parser forms return 400. If an alias collides
with a column or level alias, its extracted name has `_extracted` appended; the original
column remains available. Repeated extractions keep the first value for an extracted name.

The JSON getter returns members as text: strings are unescaped, and other non-null values
retain their JSON text. Missing keys, JSON null, non-object documents and malformed JSON
become absent values (`errors='coerce'`). Missing string labels compare as empty strings.
This subset does not implement automatic JSON label discovery or Loki's `__error__`
pipeline. Numeric coercion of text labels is unsupported and returns 400.

As in [Loki's filter rules](https://grafana.com/docs/loki/latest/query/log_queries/),
label regexes match the whole value, while line regexes search across newlines. The
SDK's Rust regex syntax applies: inline flags are supported, and invalid patterns,
look-around and backreferences return 400. Live tail uses the same prepared SPQL
expressions as historical queries.

How a query runs:

- Only the day tables `o11y-logs-YYYY-MM-DD` that overlap `[start, end)` are opened; missing
  days are skipped. Opened tables are remembered for 10 seconds.
- All supported predicates run inside the scan before top-k and aggregation: whole-string
  regex uses `spql.str.matches`, line regex uses `spql.str.contains(..., regex=true)`, and
  named JSON fields use `spql.json.get`. No Python residual filtering or over-fetch cap
  remains.
- Log queries run one `TopK(limit, ts)` scan per day table in a thread pool and merge them.
- Metric queries aggregate counts per `spql.dt.floor(ts, '<bucket>ns')` bucket and grouping
  label (at most 100,000 groups), where the bucket is `gcd(step, range)`, then sum each
  `[t - range, t)` window. `rate` divides by the range in seconds. Regex queries use the same
  native aggregation. Exceeding an aggregation group limit returns 400 rather than partial
  counts (100,000 metric groups; 1,000 for label values/series).
- Per-table results are cached in an LRU keyed by the table's `version_id` and the scan plan.
  A writer commit makes a new version, so today's entries turn over on their own.

| variable | default | meaning |
|---|---|---|
| `O11Y_TARGET_PROJECT` | required | Spiral project that holds the day tables |
| `O11Y_BRANCH` | `main` | branch to read |
| `O11Y_SCANDAL_URL` | `https://scandal.spiraldb.dev` | ScanDAL the Spiral client uses; empty selects embedded ScanDAL |
| `O11Y_PROMOTED_ATTRIBUTES` | empty | promoted keys, parsed as the writer parses them; sets the labels known before any table exists |
| `O11Y_QUERY_TOKEN` | unset | bearer token Grafana sends; unset disables auth |
| `O11Y_CACHE_ENTRIES` | `1024` | per-table result cache entries |
| `O11Y_SCAN_THREADS` | `8` | concurrent day-table scans |
| `O11Y_PUBSUB_PROJECT` | unset | GCP project of the tail topic; unset disables live tail |
| `O11Y_PUBSUB_TOPIC` | `o11y-logs` | topic each instance's tail subscription is created on |
| `O11Y_PUBSUB_TAIL_SUBSCRIPTION` | `o11y-logs-tail` | prefix of the per-process tail subscription, or the fixed subscription's name |
| `O11Y_TAIL_SUBSCRIPTION_MODE` | `per-process` | `per-process` creates one subscription per instance; `fixed` pulls the existing `O11Y_PUBSUB_TAIL_SUBSCRIPTION` (single instance only) |
| `O11Y_TAIL_MAX_LINES_PER_SECOND` | `500` | tail lines per second per websocket before sampling |
| `O11Y_APP_CLIENT_ID` | unset | client ID (`client_...`) of the o11y Application; with `O11Y_INSTALLATION_ID`, the process runs as that installation |
| `O11Y_INSTALLATION_ID` | unset | installation (`inst_...`) to run as; set both or neither |
| `SPIRAL_AUTH_URL` | `https://auth.spiraldb.com` | authorization server whose `/oauth/token` issues the app and installation tokens |
| `SPIRAL_TOKEN` | unset | Spiral credential when no installation is set (local development); otherwise the saved `spiral login` |

```bash
O11Y_TARGET_PROJECT=<your-project-id> O11Y_QUERY_TOKEN=local-dev-token \
uv run uvicorn o11y_logs.query.app:app --port 8080
scripts/smoke-query.sh
```

## Live tail

`GET /loki/api/v1/tail` (websocket; `query`, `limit`, `delay_for`) streams new lines as Loki
tail frames, `{"streams": [...], "dropped_entries": [...]}`. The first open tail starts one
streaming pull per process and the last one to close stops it. Messages are acked on receipt,
decoded by the writer's decoder (`o11y_logs.otlp_messages`), flattened with `flatten_logs`, and
filtered by the same prepared SPQL predicates and JSON projections used by table queries. Frames go out every
`delay_for` seconds (0.5 s minimum, 5 s maximum) with at most `limit` lines. When more than
`O11Y_TAIL_MAX_LINES_PER_SECOND` lines match in a second, a uniform sample is sent and up to 100
of the rest are listed in `dropped_entries`.

Pub/Sub delivers each message of a subscription to one subscriber, so by default
(`O11Y_TAIL_SUBSCRIPTION_MODE=per-process`) each query-service process creates its own
subscription `<O11Y_PUBSUB_TAIL_SUBSCRIPTION>-<random id>` on `O11Y_PUBSUB_TOPIC` in
`O11Y_PUBSUB_PROJECT` on first use, with 10 minutes of message retention and a 1-day expiration
policy, and deletes it on clean shutdown; one a crashed process leaves behind expires after a day
without pulls. The service account needs to create, pull and delete subscriptions and attach them
to the topic (`infra/gcp/setup.sh` grants a custom role for this). `fixed` mode pulls the existing
`O11Y_PUBSUB_TAIL_SUBSCRIPTION` instead, which only shows every line with a single instance.
