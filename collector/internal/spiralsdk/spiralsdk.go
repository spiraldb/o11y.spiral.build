// Package spiralsdk connects sink.Writers to Spiral through the public Go SDK.
package spiralsdk

import (
	"context"
	"errors"
	"net/http"

	"github.com/apache/arrow-go/v18/arrow"
	"github.com/apache/arrow-go/v18/arrow/array"
	spiral "github.com/spiraldb/spiraldb/lang/go/spiral-sdk"
	"github.com/spiraldb/spiraldb/lang/go/spiral-sdk/contract"

	"github.com/spiraldb/o11y.spiral.build/collector/internal/sink"
)

// Config selects the Spiral stack the collector writes to.
type Config struct {
	APIURL, AuthURL, ScandalURL string
	// Resources are the RFC 8707 resources an exchanged token is for. Empty means the
	// Workload's own audiences, which include its stack's API.
	Resources []string
	HTTP      *http.Client
}

// Connector returns a sink.Connector that makes one SDK client per credential. A platform
// token becomes the JWT-bearer assertion for the named Workload; the SDK caches the exchanged
// token until near expiry and never decodes the assertion. A Spiral token is used unchanged.
func Connector(cfg Config) sink.Connector {
	return func(cred sink.Credential) (sink.Client, error) {
		var source spiral.TokenSource
		switch cred.Mode {
		case sink.PlatformToken:
			assertion := cred.Token
			source = spiral.JWTBearer(spiral.JWTBearerConfig{
				AuthURL:    cfg.AuthURL,
				WorkloadID: cred.WorkloadID,
				Resources:  cfg.Resources,
				Assertion:  func(context.Context) (string, error) { return assertion, nil },
				HTTP:       cfg.HTTP,
			})
		case sink.SpiralToken:
			source = spiral.StaticToken(cred.Token)
		}
		sdk, err := spiral.NewClient(spiral.Config{
			APIURL: cfg.APIURL, AuthURL: cfg.AuthURL, ScandalURL: cfg.ScandalURL,
			TokenSource: source, HTTP: cfg.HTTP,
		})
		if err != nil {
			return nil, &sink.Failure{Kind: sink.Retryable, Err: err}
		}
		return &client{sdk: sdk}, nil
	}
}

type client struct{ sdk *spiral.Client }

func (c *client) ResolveTable(ctx context.Context, project, name string) (sink.TableVersion, error) {
	resolved, err := c.sdk.ResolveTable(ctx, project, "main", "", name)
	if err != nil {
		return sink.TableVersion{}, classify(err, sink.Denied)
	}
	return sink.TableVersion{ResourceID: resolved.Identity.ResourceID, VersionID: resolved.Identity.VersionID}, nil
}

func (c *client) TableSchema(ctx context.Context, table sink.TableVersion) (*arrow.Schema, error) {
	schema, err := c.sdk.TableSchema(ctx, version(table))
	if err != nil {
		return nil, classify(err, sink.Retryable)
	}
	return inputSchema(schema), nil
}

// fieldIDKey is the metadata key of Spiral's host field identity, which the described schema
// carries on every field and write input never does.
const fieldIDKey = "spiral:field_id"

// inputSchema is the schema write input takes: the described schema with host field identities
// removed at every depth, as the Rust SDK's TableSchemaDefinition::input_schema does. Sink
// Tables have no derived columns, so every column is kept.
func inputSchema(described *arrow.Schema) *arrow.Schema {
	fields := make([]arrow.Field, described.NumFields())
	for i, field := range described.Fields() {
		fields[i] = writableField(field)
	}
	metadata := described.Metadata()
	return arrow.NewSchema(fields, &metadata)
}

func writableField(field arrow.Field) arrow.Field {
	if i := field.Metadata.FindKey(fieldIDKey); i >= 0 {
		var keys, values []string
		for j := range field.Metadata.Len() {
			if j != i {
				keys = append(keys, field.Metadata.Keys()[j])
				values = append(values, field.Metadata.Values()[j])
			}
		}
		field.Metadata = arrow.NewMetadata(keys, values)
	}
	field.Type = writableType(field.Type)
	return field
}

func writableType(dtype arrow.DataType) arrow.DataType {
	switch t := dtype.(type) {
	case *arrow.StructType:
		fields := make([]arrow.Field, t.NumFields())
		for i, field := range t.Fields() {
			fields[i] = writableField(field)
		}
		return arrow.StructOf(fields...)
	case *arrow.ListType:
		return arrow.ListOfField(writableField(t.ElemField()))
	case *arrow.LargeListType:
		return arrow.LargeListOfField(writableField(t.ElemField()))
	case *arrow.FixedSizeListType:
		return arrow.FixedSizeListOfField(t.Len(), writableField(t.ElemField()))
	default:
		return dtype
	}
}

func (c *client) IngestWriter(ctx context.Context, table sink.TableVersion) (sink.Writer, error) {
	w, err := c.sdk.IngestWriter(ctx, version(table))
	if err != nil {
		return nil, classify(err, sink.Retryable)
	}
	return writer{w}, nil
}

func version(table sink.TableVersion) contract.TableVersion {
	return contract.TableVersion{ResourceID: table.ResourceID, VersionID: table.VersionID}
}

type writer struct{ sdk *spiral.IngestWriter }

func (w writer) Write(ctx context.Context, rows arrow.RecordBatch) error {
	reader, err := array.NewRecordReader(rows.Schema(), []arrow.RecordBatch{rows})
	if err != nil {
		return &sink.Failure{Kind: sink.Rejected, Err: err}
	}
	defer reader.Release()
	if _, err := w.sdk.Write(ctx, reader); err != nil {
		return classify(err, sink.Retryable)
	}
	return nil
}

// classify maps an SDK error to what the sender should do. fallback covers other refusals and
// errors without an HTTP status. The projection has already checked the telemetry against the
// Table's schema, so a refused write most likely means the Table changed since it was resolved:
// writes fall back to Retryable, and the retry resolves the Table again.
func classify(err error, fallback sink.FailureKind) error {
	var refused *spiral.APIError
	var tokenRefused *spiral.TokenError
	isAPI := errors.As(err, &refused)
	isToken := errors.As(err, &tokenRefused)
	switch {
	case spiral.IsInvalidGrant(err):
		// The Workload's trust policy does not match the platform token, or it expired.
		return &sink.Failure{Kind: sink.Denied, Err: err}
	case errors.Is(err, spiral.ErrRetryWindowClosed):
		// The failed segment may be stored; the writer is abandoned and the Collector resends.
		return &sink.Failure{Kind: sink.Retryable, Err: err}
	case isAPI && refused.Status == http.StatusTooManyRequests:
		return &sink.Failure{Kind: sink.Throttled, RetryAfter: refused.RetryAfter, Err: err}
	case isToken && tokenRefused.Status == http.StatusTooManyRequests:
		return &sink.Failure{Kind: sink.Throttled, Err: err}
	case spiral.IsRetryable(err):
		return &sink.Failure{Kind: sink.Retryable, Err: err}
	case isAPI && (refused.Status == http.StatusUnauthorized || refused.Status == http.StatusForbidden || refused.Status == http.StatusNotFound):
		return &sink.Failure{Kind: sink.Denied, Err: err}
	case isToken:
		return &sink.Failure{Kind: sink.Denied, Err: err}
	default:
		return &sink.Failure{Kind: fallback, Err: err}
	}
}
