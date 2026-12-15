// Package sink writes projected OTLP into a sink's signal Tables through Spiral, one ingest
// segment per request, acknowledging only after the segment commits.
//
// A sink is a dedicated Project whose signal Tables are named `logs`, `traces` and `metrics`
// on `main`. Each request brings its own credential; Tables, schemas and writers are resolved
// and cached under that credential only, so no caller's authority serves another's request.
package sink

import (
	"context"
	"errors"
	"fmt"
	"time"

	"github.com/apache/arrow-go/v18/arrow"
	"github.com/apache/arrow-go/v18/arrow/memory"
	"go.opentelemetry.io/collector/pdata/plog"
	"go.opentelemetry.io/collector/pdata/pmetric"
	"go.opentelemetry.io/collector/pdata/ptrace"

	"github.com/spiraldb/o11y.spiral.build/collector/projection"
)

// Signal is one of a sink's three Tables.
type Signal int

const (
	Logs Signal = iota
	Traces
	Metrics
)

// Table is the Catalog name of the signal's Table in the sink's Project.
func (s Signal) Table() string {
	switch s {
	case Logs:
		return "logs"
	case Traces:
		return "traces"
	default:
		return "metrics"
	}
}

func (s Signal) String() string { return s.Table() }

// Mode is how a request's bearer token becomes a Spiral credential. The endpoint path chooses
// it; the token itself is never inspected.
type Mode int

const (
	// PlatformToken is an OIDC token from the Collector's platform, exchanged with the
	// JWT-bearer grant for the sink's Workload.
	PlatformToken Mode = iota
	// SpiralToken is a Spiral access token the Collector obtained itself, used unchanged.
	SpiralToken
)

// Credential is the authority one request carries.
type Credential struct {
	Mode Mode
	// WorkloadID is the producer Workload a platform token is exchanged for.
	WorkloadID string
	Token      string
}

// Destination is where one request's telemetry goes.
type Destination struct {
	Project string
	Signal  Signal
}

// FailureKind is how a sender should treat a failed write.
type FailureKind int

const (
	// Retryable failures may succeed if the same telemetry is sent again.
	Retryable FailureKind = iota
	// Throttled failures are retryable after the advised delay.
	Throttled
	// Denied failures will not succeed with this credential: the token was refused, or it
	// may not write this sink (a missing sink is indistinguishable).
	Denied
	// Rejected failures will not succeed with this telemetry.
	Rejected
)

// Failure is a classified write failure. Err never carries credential material.
type Failure struct {
	Kind       FailureKind
	RetryAfter time.Duration
	Err        error
}

func (f *Failure) Error() string { return f.Err.Error() }
func (f *Failure) Unwrap() error { return f.Err }

// Classify returns err's failure kind; an unclassified error is retryable.
func Classify(err error) *Failure {
	var failure *Failure
	if errors.As(err, &failure) {
		return failure
	}
	switch {
	case errors.Is(err, projection.ErrInvalid):
		return &Failure{Kind: Rejected, Err: err}
	case errors.Is(err, projection.ErrUnavailable):
		return &Failure{Kind: Retryable, Err: err}
	}
	return &Failure{Kind: Retryable, Err: err}
}

// TableVersion pins a Table at the version its writers write against.
type TableVersion struct {
	ResourceID, VersionID string
}

// Client is Spiral, as one credential sees it. Implementations return *Failure errors.
type Client interface {
	// ResolveTable resolves a Table name on the Project's main branch.
	ResolveTable(ctx context.Context, project, name string) (TableVersion, error)
	// TableSchema is the version's input schema: the columns write input carries.
	TableSchema(ctx context.Context, table TableVersion) (*arrow.Schema, error)
	// IngestWriter mints a segment writer for the version.
	IngestWriter(ctx context.Context, table TableVersion) (Writer, error)
}

// Writer writes ingest segments; calls must not overlap.
type Writer interface {
	// Write stores rows as one segment and returns once it is durable.
	Write(ctx context.Context, rows arrow.RecordBatch) error
}

// Connector makes a Client for a credential. The returned Client may cache an exchanged token.
type Connector func(Credential) (Client, error)

// project projects one request into the Table's schema; nil rows means the request has none.
type project func(mem memory.Allocator, schema *arrow.Schema, provenance projection.Provenance, ingestedAt uint64) (arrow.RecordBatch, error)

func projectLogs(logs plog.Logs) project {
	return func(mem memory.Allocator, schema *arrow.Schema, p projection.Provenance, at uint64) (arrow.RecordBatch, error) {
		return projection.Logs(mem, logs, schema, p, at)
	}
}

func projectTraces(traces ptrace.Traces) project {
	return func(mem memory.Allocator, schema *arrow.Schema, p projection.Provenance, at uint64) (arrow.RecordBatch, error) {
		return projection.Traces(mem, traces, schema, p, at)
	}
}

func projectMetrics(metrics pmetric.Metrics) project {
	return func(mem memory.Allocator, schema *arrow.Schema, p projection.Provenance, at uint64) (arrow.RecordBatch, error) {
		return projection.Metrics(mem, metrics, schema, p, at)
	}
}

// WriteLogs writes one logs request and returns once its rows are durable.
func (w *Writers) WriteLogs(ctx context.Context, cred Credential, project string, logs plog.Logs) error {
	return w.write(ctx, cred, Destination{project, Logs}, projectLogs(logs))
}

// WriteTraces writes one traces request and returns once its rows are durable.
func (w *Writers) WriteTraces(ctx context.Context, cred Credential, project string, traces ptrace.Traces) error {
	return w.write(ctx, cred, Destination{project, Traces}, projectTraces(traces))
}

// WriteMetrics writes one metrics request and returns once its rows are durable.
func (w *Writers) WriteMetrics(ctx context.Context, cred Credential, project string, metrics pmetric.Metrics) error {
	return w.write(ctx, cred, Destination{project, Metrics}, projectMetrics(metrics))
}

func validate(cred Credential, dest Destination) error {
	if cred.Token == "" || dest.Project == "" || (cred.Mode == PlatformToken && cred.WorkloadID == "") {
		return &Failure{Kind: Denied, Err: fmt.Errorf("a sink Project, a token and, for a platform token, a Workload are required")}
	}
	return nil
}
