package endpoint_test

import (
	"bytes"
	"compress/gzip"
	"context"
	"errors"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/apache/arrow-go/v18/arrow"
	"go.opentelemetry.io/collector/pdata/plog"
	"go.opentelemetry.io/collector/pdata/plog/plogotlp"
	"golang.org/x/net/http2"
	"golang.org/x/net/http2/h2c"
	"google.golang.org/grpc"
	"google.golang.org/grpc/codes"
	"google.golang.org/grpc/credentials/insecure"
	"google.golang.org/grpc/metadata"
	"google.golang.org/grpc/status"

	"github.com/spiraldb/o11y.spiral.build/collector/internal/endpoint"
	"github.com/spiraldb/o11y.spiral.build/collector/internal/sink"
	"github.com/spiraldb/o11y.spiral.build/collector/projection"
)

// fakeSpiral is Spiral as the tests need it: tokens it accepts, per-token Workload grants and
// scripted write outcomes.
type fakeSpiral struct {
	mu        sync.Mutex
	accepted  map[string]bool // token -> accepted
	connects  []sink.Credential
	resolves  int
	writers   int
	committed int
	failNext  []error
	block     chan struct{}
}

func newFake(tokens ...string) *fakeSpiral {
	f := &fakeSpiral{accepted: map[string]bool{}}
	for _, t := range tokens {
		f.accepted[t] = true
	}
	return f
}

func (f *fakeSpiral) connect(cred sink.Credential) (sink.Client, error) {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.connects = append(f.connects, cred)
	return &fakeClient{f: f, cred: cred}, nil
}

type fakeClient struct {
	f    *fakeSpiral
	cred sink.Credential
}

func (c *fakeClient) ResolveTable(_ context.Context, project, name string) (sink.TableVersion, error) {
	c.f.mu.Lock()
	defer c.f.mu.Unlock()
	if !c.f.accepted[c.cred.Token] {
		return sink.TableVersion{}, &sink.Failure{Kind: sink.Denied, Err: errors.New("invalid_grant")}
	}
	c.f.resolves++
	return sink.TableVersion{ResourceID: project + "/" + name, VersionID: "v1"}, nil
}

func (c *fakeClient) TableSchema(context.Context, sink.TableVersion) (*arrow.Schema, error) {
	return projection.LogsSchema(), nil
}

func (c *fakeClient) IngestWriter(context.Context, sink.TableVersion) (sink.Writer, error) {
	c.f.mu.Lock()
	defer c.f.mu.Unlock()
	c.f.writers++
	return fakeWriter{c.f}, nil
}

type fakeWriter struct{ f *fakeSpiral }

func (w fakeWriter) Write(ctx context.Context, rows arrow.RecordBatch) error {
	if w.f.block != nil {
		select {
		case <-w.f.block:
		case <-ctx.Done():
			return ctx.Err()
		}
	}
	w.f.mu.Lock()
	defer w.f.mu.Unlock()
	if len(w.f.failNext) > 0 {
		err := w.f.failNext[0]
		w.f.failNext = w.f.failNext[1:]
		return err
	}
	w.f.committed += int(rows.NumRows())
	return nil
}

func newServer(f *fakeSpiral, limits endpoint.Limits) *endpoint.Server {
	return endpoint.New(sink.NewWriters(sink.Options{Connect: f.connect}), limits)
}

func logsBody(t *testing.T) []byte {
	t.Helper()
	logs := plog.NewLogs()
	record := logs.ResourceLogs().AppendEmpty().ScopeLogs().AppendEmpty().LogRecords().AppendEmpty()
	record.SetTimestamp(1_700_000_000_000_000_000)
	record.Body().SetStr("hello")
	body, err := plogotlp.NewExportRequestFromLogs(logs).MarshalProto()
	if err != nil {
		t.Fatal(err)
	}
	return body
}

func post(t *testing.T, server http.Handler, path, token string, body []byte, header ...string) *httptest.ResponseRecorder {
	t.Helper()
	req := httptest.NewRequest(http.MethodPost, path, bytes.NewReader(body))
	req.Header.Set("Content-Type", "application/x-protobuf")
	if token != "" {
		req.Header.Set("Authorization", "Bearer "+token)
	}
	for i := 0; i+1 < len(header); i += 2 {
		req.Header.Set(header[i], header[i+1])
	}
	rec := httptest.NewRecorder()
	server.ServeHTTP(rec, req)
	return rec
}

func TestPathSelectsCredentialMode(t *testing.T) {
	f := newFake("platform-token", "spiral-token")
	h := newServer(f, endpoint.Limits{}).Handler()
	if rec := post(t, h, "/projects/proj_a/workloads/wl_a/v1/logs", "platform-token", logsBody(t)); rec.Code != http.StatusOK {
		t.Fatalf("platform: %d %s", rec.Code, rec.Body)
	}
	if rec := post(t, h, "/projects/proj_a/v1/logs", "spiral-token", logsBody(t)); rec.Code != http.StatusOK {
		t.Fatalf("spiral: %d %s", rec.Code, rec.Body)
	}
	want := []sink.Credential{
		{Mode: sink.PlatformToken, WorkloadID: "wl_a", Token: "platform-token"},
		{Mode: sink.SpiralToken, Token: "spiral-token"},
	}
	if len(f.connects) != 2 || f.connects[0] != want[0] || f.connects[1] != want[1] {
		t.Fatalf("connects = %+v", f.connects)
	}
	if f.committed != 2 {
		t.Fatalf("committed %d rows", f.committed)
	}
}

func TestRejectedTokenDoesNotReuseAnAcceptedOne(t *testing.T) {
	f := newFake("good")
	h := newServer(f, endpoint.Limits{}).Handler()
	path := "/projects/proj_a/workloads/wl_a/v1/logs"
	if rec := post(t, h, path, "good", logsBody(t)); rec.Code != http.StatusOK {
		t.Fatalf("good token: %d", rec.Code)
	}
	if rec := post(t, h, path, "forged", logsBody(t)); rec.Code != http.StatusForbidden {
		t.Fatalf("forged token for the same Workload: %d, want 403", rec.Code)
	}
	if rec := post(t, h, "/projects/proj_a/workloads/wl_b/v1/logs", "good", logsBody(t)); rec.Code != http.StatusOK || len(f.connects) != 3 {
		t.Fatalf("a token reused for another Workload must be exchanged again: %d, %d connects", rec.Code, len(f.connects))
	}
	if f.committed != 2 {
		t.Fatalf("committed %d rows", f.committed)
	}
}

func TestFailuresTellTheSenderWhetherToRetry(t *testing.T) {
	cases := []struct {
		name       string
		path       string
		token      string
		body       []byte
		fail       error
		status     int
		retryAfter string
	}{
		{name: "retryable write", fail: errors.New("connection reset"), status: 503, retryAfter: "1"},
		{name: "throttled", fail: &sink.Failure{Kind: sink.Throttled, RetryAfter: 3 * time.Second, Err: errors.New("429")}, status: 429, retryAfter: "3"},
		{name: "rejected write", fail: &sink.Failure{Kind: sink.Rejected, Err: errors.New("bad rows")}, status: 400},
		{name: "invalid telemetry", body: []byte{0xff}, status: 400},
		{name: "no token", token: "-", status: 401},
		{name: "unknown path", path: "/v1/logs", status: 404},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			f := newFake("good")
			if c.fail != nil {
				f.failNext = []error{c.fail}
			}
			path, token, body := c.path, c.token, c.body
			if path == "" {
				path = "/projects/proj_a/v1/logs"
			}
			if token == "" {
				token = "good"
			} else if token == "-" {
				token = ""
			}
			if body == nil {
				body = logsBody(t)
			}
			rec := post(t, newServer(f, endpoint.Limits{}).Handler(), path, token, body)
			if rec.Code != c.status || rec.Header().Get("Retry-After") != c.retryAfter {
				t.Fatalf("got %d Retry-After %q; want %d %q", rec.Code, rec.Header().Get("Retry-After"), c.status, c.retryAfter)
			}
			if f.committed != 0 {
				t.Fatalf("a failed request committed %d rows", f.committed)
			}
		})
	}
}

func TestFailedWriterIsAbandoned(t *testing.T) {
	f := newFake("good")
	f.failNext = []error{errors.New("lost response")}
	h := newServer(f, endpoint.Limits{}).Handler()
	if rec := post(t, h, "/projects/proj_a/v1/logs", "good", logsBody(t)); rec.Code != 503 {
		t.Fatalf("first: %d", rec.Code)
	}
	if rec := post(t, h, "/projects/proj_a/v1/logs", "good", logsBody(t)); rec.Code != 200 {
		t.Fatalf("retry: %d", rec.Code)
	}
	if f.writers != 2 || f.resolves != 2 {
		t.Fatalf("writers %d resolves %d; the retry must use a new writer on a re-resolved Table", f.writers, f.resolves)
	}
	if rec := post(t, h, "/projects/proj_a/v1/logs", "good", logsBody(t)); rec.Code != 200 || f.writers != 2 {
		t.Fatalf("a committed writer is reused: %d writers", f.writers)
	}
}

func TestRespondsOnlyAfterCommit(t *testing.T) {
	f := newFake("good")
	f.block = make(chan struct{})
	h := newServer(f, endpoint.Limits{}).Handler()
	done := make(chan *httptest.ResponseRecorder)
	go func() { done <- post(t, h, "/projects/proj_a/v1/logs", "good", logsBody(t)) }()
	select {
	case rec := <-done:
		t.Fatalf("responded %d before the write committed", rec.Code)
	case <-time.After(50 * time.Millisecond):
	}
	close(f.block)
	if rec := <-done; rec.Code != 200 || f.committed != 1 {
		t.Fatalf("%d, %d rows", rec.Code, f.committed)
	}
}

func TestBusyEndpointAsksForRetry(t *testing.T) {
	f := newFake("good")
	f.block = make(chan struct{})
	h := newServer(f, endpoint.Limits{MaxConcurrent: 1}).Handler()
	done := make(chan int)
	go func() { done <- post(t, h, "/projects/proj_a/v1/logs", "good", logsBody(t)).Code }()
	time.Sleep(20 * time.Millisecond)
	if rec := post(t, h, "/projects/proj_a/v1/logs", "good", logsBody(t)); rec.Code != 429 || rec.Header().Get("Retry-After") == "" {
		t.Fatalf("over the limit: %d", rec.Code)
	}
	close(f.block)
	if code := <-done; code != 200 {
		t.Fatalf("first: %d", code)
	}
}

func TestJSONAndGzip(t *testing.T) {
	f := newFake("good")
	h := newServer(f, endpoint.Limits{MaxBodyBytes: 1 << 20}).Handler()
	logs := plog.NewLogs()
	logs.ResourceLogs().AppendEmpty().ScopeLogs().AppendEmpty().LogRecords().AppendEmpty().Body().SetStr("json")
	body, err := plogotlp.NewExportRequestFromLogs(logs).MarshalJSON()
	if err != nil {
		t.Fatal(err)
	}
	var zipped bytes.Buffer
	gz := gzip.NewWriter(&zipped)
	_, _ = gz.Write(body)
	_ = gz.Close()
	rec := post(t, h, "/projects/proj_a/v1/logs", "good", zipped.Bytes(), "Content-Type", "application/json", "Content-Encoding", "gzip")
	if rec.Code != 200 || rec.Header().Get("Content-Type") != "application/json" || f.committed != 1 {
		t.Fatalf("%d %s; %d rows", rec.Code, rec.Body, f.committed)
	}
	huge := bytes.Repeat([]byte{0}, 2<<20)
	zipped.Reset()
	gz = gzip.NewWriter(&zipped)
	_, _ = gz.Write(huge)
	_ = gz.Close()
	if rec := post(t, h, "/projects/proj_a/v1/logs", "good", zipped.Bytes(), "Content-Encoding", "gzip"); rec.Code != http.StatusRequestEntityTooLarge {
		t.Fatalf("decompressed body over the limit: %d", rec.Code)
	}
}

func grpcLogsClient(t *testing.T, server *endpoint.Server) plogotlp.GRPCClient {
	t.Helper()
	// The production wiring: gRPC over cleartext HTTP/2 into Handler.
	listener := httptest.NewUnstartedServer(h2c.NewHandler(server.Handler(), &http2.Server{}))
	listener.Start()
	t.Cleanup(listener.Close)
	conn, err := grpc.NewClient(listener.Listener.Addr().String(), grpc.WithTransportCredentials(insecure.NewCredentials()))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = conn.Close() })
	return plogotlp.NewGRPCClient(conn)
}

func grpcExport(client plogotlp.GRPCClient, md ...string) error {
	logs := plog.NewLogs()
	logs.ResourceLogs().AppendEmpty().ScopeLogs().AppendEmpty().LogRecords().AppendEmpty().Body().SetStr("grpc")
	ctx := metadata.NewOutgoingContext(context.Background(), metadata.Pairs(md...))
	_, err := client.Export(ctx, plogotlp.NewExportRequestFromLogs(logs))
	return err
}

func TestGRPCNamesTheSinkInMetadata(t *testing.T) {
	f := newFake("good")
	client := grpcLogsClient(t, newServer(f, endpoint.Limits{}))
	if err := grpcExport(client, "authorization", "Bearer good", endpoint.ProjectHeader, "proj_a", endpoint.WorkloadHeader, "wl_a"); err != nil {
		t.Fatal(err)
	}
	if got := f.connects[0]; got.Mode != sink.PlatformToken || got.WorkloadID != "wl_a" || f.committed != 1 {
		t.Fatalf("credential %+v, %d rows", got, f.committed)
	}
	if err := grpcExport(client, "authorization", "Bearer good"); status.Code(err) != codes.InvalidArgument {
		t.Fatalf("no project: %v", err)
	}
	f.failNext = []error{errors.New("lost response")}
	err := grpcExport(client, "authorization", "Bearer good", endpoint.ProjectHeader, "proj_a")
	if status.Code(err) != codes.Unavailable || !strings.Contains(err.Error(), "retry") {
		t.Fatalf("retryable: %v", err)
	}
	if err := grpcExport(client, "authorization", "Bearer bad", endpoint.ProjectHeader, "proj_a"); status.Code(err) != codes.PermissionDenied {
		t.Fatalf("denied: %v", err)
	}
}

func TestBusyGRPCEndpointAsksForRetry(t *testing.T) {
	f := newFake("good")
	f.block = make(chan struct{})
	client := grpcLogsClient(t, newServer(f, endpoint.Limits{MaxConcurrent: 1}))
	md := []string{"authorization", "Bearer good", endpoint.ProjectHeader, "proj_a"}
	done := make(chan error)
	go func() { done <- grpcExport(client, md...) }()
	time.Sleep(50 * time.Millisecond)
	if err := grpcExport(client, md...); status.Code(err) != codes.Unavailable {
		t.Fatalf("over the limit: %v", err)
	}
	close(f.block)
	if err := <-done; err != nil {
		t.Fatal(err)
	}
}
