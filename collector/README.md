# Hosted o11y collector

A Go module that writes OTLP into o11y sink Tables through Spiral's public Go SDK. The sink
model, endpoint, credentials and delivery guarantees are in
[collector credentials](../docs/collector-credentials.md#sinks-on-the-hosted-collector).

| Package | Owns |
|---|---|
| `projection` | OTLP to Arrow rows for the `logs`, `traces` and `metrics` Tables, byte for byte as the app's Rust intake writes them; mapped resource columns are named `resource.<attribute key>` |
| `internal/sink` | Per-request writes: credential-scoped caches of Tables, schemas and ingest writers; failure classification |
| `internal/spiralsdk` | The Go SDK behind `internal/sink`: JWT-bearer exchange or a Spiral token, Table resolution, schema, ingest |
| `internal/endpoint` | OTLP/HTTP (protobuf, JSON, gzip) and OTLP/gRPC on one port, with per-request and total bounds |
| `cmd/o11y-collector` | The hosted endpoint |
| `spiralexporter` | The same write path as an OpenTelemetry Collector exporter |

## Projection goldens

`testdata/projection` pins the projection to the Rust intake. `cases.json` lists OTLP requests
(`*.pb`, written by a Go test) and the destination schema of each; the Rust intake's projection
of each is stored beside it as `<case>.arrow`, or a `.empty`, `.invalid` or `.unavailable`
marker. `go test ./projection` compares the Go projection with them, column by column, with
doubles compared by bit pattern. The `official_*` cases use the repository's
`fixtures/otel/*.pb`.

After changing a case, regenerate the inputs, then the Rust expectations:

```sh
go test ./projection -run TestWriteGoldenInputs -update-inputs
O11Y_UPDATE_COLLECTOR_GOLDENS=1 cargo test -p o11y-storage --lib collector_goldens
```

Without the variable, the Rust test checks the stored expectations, so CI fails when either
projection changes alone.

Known differences from the intake, none of which a stock Collector produces: pdata cannot
represent a Resource's `entity_refs`, or tell an absent `Resource`, scope or log body from an
empty one, and always sends them. The collector writes the sink's Project ID as `sink_id` and
null `sink_revision`, as it has no sink record. The intake names mapped columns `attr_...`, so
the Rust test projects each `resource.<key>` mapping into a stand-in `attr_` column and renames
it; the processor revision is the intake's hash over the collector's (column, attribute) pairs.
