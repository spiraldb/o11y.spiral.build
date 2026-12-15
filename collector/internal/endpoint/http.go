// Package endpoint serves OTLP/HTTP and OTLP/gRPC for sinks and writes each request through
// sink.Writers before responding.
//
// OTLP/HTTP names the sink in the path, so a stock `otlphttp` exporter's endpoint is the sink's
// URL and the exporter appends `/v1/logs`, `/v1/traces` or `/v1/metrics`:
//
//	/projects/{project}/workloads/{workload}/v1/{signal}   platform token, exchanged for the Workload
//	/projects/{project}/v1/{signal}                        Spiral token, used unchanged
//
// gRPC methods have fixed paths, so a gRPC exporter names the sink in metadata instead:
// `x-o11y-project`, and `x-o11y-workload` for a platform token.
package endpoint

import (
	"compress/gzip"
	"context"
	"encoding/json"
	"errors"
	"io"
	"mime"
	"net/http"
	"strconv"
	"strings"
	"time"

	"go.opentelemetry.io/collector/pdata/plog"
	"go.opentelemetry.io/collector/pdata/plog/plogotlp"
	"go.opentelemetry.io/collector/pdata/pmetric"
	"go.opentelemetry.io/collector/pdata/pmetric/pmetricotlp"
	"go.opentelemetry.io/collector/pdata/ptrace"
	"go.opentelemetry.io/collector/pdata/ptrace/ptraceotlp"
	"google.golang.org/grpc/codes"
	"google.golang.org/protobuf/encoding/protowire"

	"github.com/spiraldb/o11y.spiral.build/collector/internal/sink"
)

// Sink writes one request's telemetry and returns once it is durable.
type Sink interface {
	WriteLogs(ctx context.Context, cred sink.Credential, project string, logs plog.Logs) error
	WriteTraces(ctx context.Context, cred sink.Credential, project string, traces ptrace.Traces) error
	WriteMetrics(ctx context.Context, cred sink.Credential, project string, metrics pmetric.Metrics) error
}

// Limits bound each request and the endpoint as a whole. Zero values take the defaults.
type Limits struct {
	// MaxBodyBytes bounds a request body after decompression. The projection refuses more.
	MaxBodyBytes int64
	// MaxConcurrent bounds requests in progress; more are told to retry. With MaxBodyBytes it
	// bounds the memory requests hold.
	MaxConcurrent int
	// Timeout bounds one request, from receipt to its write's commit.
	Timeout time.Duration
	// RetryAfter is the delay advised with a retryable failure that names none.
	RetryAfter time.Duration
}

func (l Limits) withDefaults() Limits {
	if l.MaxBodyBytes == 0 {
		l.MaxBodyBytes = 16 << 20
	}
	if l.MaxConcurrent == 0 {
		l.MaxConcurrent = 64
	}
	if l.Timeout == 0 {
		l.Timeout = time.Minute
	}
	if l.RetryAfter == 0 {
		l.RetryAfter = time.Second
	}
	return l
}

// Server serves both OTLP transports on one handler: gRPC requests go to the gRPC server.
type Server struct {
	sink    Sink
	limits  Limits
	permits chan struct{}
}

// New returns a Server writing through sink.
func New(s Sink, limits Limits) *Server {
	limits = limits.withDefaults()
	return &Server{sink: s, limits: limits, permits: make(chan struct{}, limits.MaxConcurrent)}
}

// acquire takes a request permit without waiting: an overloaded endpoint asks senders to retry
// rather than queueing their requests in memory.
func (s *Server) acquire() bool {
	select {
	case s.permits <- struct{}{}:
		return true
	default:
		return false
	}
}

func (s *Server) release() { <-s.permits }

type route struct {
	project, workload string
	signal            sink.Signal
}

func parseRoute(path string) (route, bool) {
	parts := strings.Split(strings.Trim(path, "/"), "/")
	var r route
	switch {
	case len(parts) == 4 && parts[0] == "projects" && parts[2] == "v1":
		r.project = parts[1]
	case len(parts) == 6 && parts[0] == "projects" && parts[2] == "workloads" && parts[4] == "v1":
		r.project, r.workload = parts[1], parts[3]
		if r.workload == "" {
			return route{}, false
		}
	default:
		return route{}, false
	}
	switch parts[len(parts)-1] {
	case "logs":
		r.signal = sink.Logs
	case "traces":
		r.signal = sink.Traces
	case "metrics":
		r.signal = sink.Metrics
	default:
		return route{}, false
	}
	return r, r.project != ""
}

// bearer returns the single bearer token in an Authorization header value list.
func bearer(values []string) (string, bool) {
	if len(values) != 1 {
		return "", false
	}
	scheme, token, ok := strings.Cut(values[0], " ")
	if !ok || !strings.EqualFold(scheme, "bearer") || token == "" || strings.ContainsAny(token, " \t\r\n") {
		return "", false
	}
	return token, true
}

func credential(workload, token string) sink.Credential {
	if workload == "" {
		return sink.Credential{Mode: sink.SpiralToken, Token: token}
	}
	return sink.Credential{Mode: sink.PlatformToken, WorkloadID: workload, Token: token}
}

type encoding int

const (
	protobufEncoding encoding = iota
	jsonEncoding
)

// serveHTTP serves one OTLP/HTTP export.
func (s *Server) serveHTTP(w http.ResponseWriter, r *http.Request) {
	route, ok := parseRoute(r.URL.Path)
	if !ok {
		writeStatus(w, protobufEncoding, http.StatusNotFound, codes.NotFound, "no sink at this path", 0)
		return
	}
	enc := protobufEncoding
	mediaType, _, _ := mime.ParseMediaType(r.Header.Get("Content-Type"))
	switch mediaType {
	case "application/x-protobuf":
	case "application/json":
		enc = jsonEncoding
	default:
		writeStatus(w, enc, http.StatusUnsupportedMediaType, codes.Unimplemented, "use application/x-protobuf or application/json", 0)
		return
	}
	if r.Method != http.MethodPost {
		writeStatus(w, enc, http.StatusMethodNotAllowed, codes.Unimplemented, "use POST", 0)
		return
	}
	token, ok := bearer(r.Header.Values("Authorization"))
	if !ok {
		w.Header().Set("WWW-Authenticate", "Bearer")
		writeStatus(w, enc, http.StatusUnauthorized, codes.Unauthenticated, "one bearer token is required", 0)
		return
	}
	if !s.acquire() {
		writeStatus(w, enc, http.StatusTooManyRequests, codes.Unavailable, "collector busy; retry", s.limits.RetryAfter)
		return
	}
	defer s.release()
	ctx, cancel := context.WithTimeout(r.Context(), s.limits.Timeout)
	defer cancel()

	body, status, message := s.readBody(w, r)
	if status != 0 {
		writeStatus(w, enc, status, codeFor(status), message, s.limits.RetryAfter)
		return
	}
	cred := credential(route.workload, token)
	var response interface {
		MarshalProto() ([]byte, error)
		MarshalJSON() ([]byte, error)
	}
	var err error
	switch route.signal {
	case sink.Logs:
		req := plogotlp.NewExportRequest()
		if err = unmarshal(enc, body, req.UnmarshalProto, req.UnmarshalJSON); err == nil {
			err = s.sink.WriteLogs(ctx, cred, route.project, req.Logs())
		} else {
			err = &sink.Failure{Kind: sink.Rejected, Err: errors.New("invalid OTLP logs request")}
		}
		response = plogotlp.NewExportResponse()
	case sink.Traces:
		req := ptraceotlp.NewExportRequest()
		if err = unmarshal(enc, body, req.UnmarshalProto, req.UnmarshalJSON); err == nil {
			err = s.sink.WriteTraces(ctx, cred, route.project, req.Traces())
		} else {
			err = &sink.Failure{Kind: sink.Rejected, Err: errors.New("invalid OTLP traces request")}
		}
		response = ptraceotlp.NewExportResponse()
	case sink.Metrics:
		req := pmetricotlp.NewExportRequest()
		if err = unmarshal(enc, body, req.UnmarshalProto, req.UnmarshalJSON); err == nil {
			err = s.sink.WriteMetrics(ctx, cred, route.project, req.Metrics())
		} else {
			err = &sink.Failure{Kind: sink.Rejected, Err: errors.New("invalid OTLP metrics request")}
		}
		response = pmetricotlp.NewExportResponse()
	}
	if err != nil {
		status, code, message, retryAfter := s.failure(err)
		writeStatus(w, enc, status, code, message, retryAfter)
		return
	}
	var out []byte
	if enc == jsonEncoding {
		out, err = response.MarshalJSON()
	} else {
		out, err = response.MarshalProto()
	}
	if err != nil {
		writeStatus(w, enc, http.StatusInternalServerError, codes.Internal, "response encoding failed", 0)
		return
	}
	w.Header().Set("Content-Type", contentType(enc))
	w.WriteHeader(http.StatusOK)
	_, _ = w.Write(out)
}

func unmarshal(enc encoding, body []byte, proto, json func([]byte) error) error {
	if enc == jsonEncoding {
		return json(body)
	}
	return proto(body)
}

// readBody reads the bounded, possibly gzip-compressed body. A nonzero status reports a failure.
func (s *Server) readBody(w http.ResponseWriter, r *http.Request) ([]byte, int, string) {
	reader := io.Reader(http.MaxBytesReader(w, r.Body, s.limits.MaxBodyBytes))
	switch strings.ToLower(r.Header.Get("Content-Encoding")) {
	case "", "identity":
	case "gzip":
		gz, err := gzip.NewReader(reader)
		if err != nil {
			return nil, http.StatusBadRequest, "invalid gzip body"
		}
		defer gz.Close()
		reader = gz
	default:
		return nil, http.StatusUnsupportedMediaType, "use gzip or no content encoding"
	}
	body, err := io.ReadAll(io.LimitReader(reader, s.limits.MaxBodyBytes+1))
	var tooLarge *http.MaxBytesError
	switch {
	case errors.As(err, &tooLarge) || int64(len(body)) > s.limits.MaxBodyBytes:
		return nil, http.StatusRequestEntityTooLarge, "request body exceeds the collector's limit"
	case errors.Is(err, gzip.ErrHeader) || errors.Is(err, gzip.ErrChecksum) || errors.Is(err, io.ErrUnexpectedEOF):
		return nil, http.StatusBadRequest, "invalid gzip body"
	case err != nil:
		return nil, http.StatusServiceUnavailable, "request body could not be received"
	}
	return body, 0, ""
}

// failure maps a write failure to the OTLP/HTTP response that tells the sender whether to
// retry: 429 and 503 are retryable, 400 and 403 are not.
func (s *Server) failure(err error) (int, codes.Code, string, time.Duration) {
	f := sink.Classify(err)
	switch f.Kind {
	case sink.Rejected:
		return http.StatusBadRequest, codes.InvalidArgument, "invalid telemetry: " + f.Error(), 0
	case sink.Denied:
		return http.StatusForbidden, codes.PermissionDenied, "this credential may not write this sink", 0
	case sink.Throttled:
		return http.StatusTooManyRequests, codes.Unavailable, "Spiral is throttling writes; retry", s.retryAfter(f)
	default:
		return http.StatusServiceUnavailable, codes.Unavailable, "write not committed; retry", s.retryAfter(f)
	}
}

func (s *Server) retryAfter(f *sink.Failure) time.Duration {
	if f.RetryAfter > 0 {
		return f.RetryAfter
	}
	return s.limits.RetryAfter
}

func codeFor(status int) codes.Code {
	switch status {
	case http.StatusBadRequest:
		return codes.InvalidArgument
	case http.StatusRequestEntityTooLarge:
		return codes.ResourceExhausted
	case http.StatusUnsupportedMediaType:
		return codes.Unimplemented
	default:
		return codes.Unavailable
	}
}

func contentType(enc encoding) string {
	if enc == jsonEncoding {
		return "application/json"
	}
	return "application/x-protobuf"
}

// writeStatus writes a google.rpc.Status body, as OTLP/HTTP specifies for failures.
func writeStatus(w http.ResponseWriter, enc encoding, status int, code codes.Code, message string, retryAfter time.Duration) {
	var body []byte
	if enc == jsonEncoding {
		body, _ = json.Marshal(struct {
			Code    int    `json:"code"`
			Message string `json:"message"`
		}{int(code), message})
	} else {
		body = protowire.AppendTag(body, 1, protowire.VarintType)
		body = protowire.AppendVarint(body, uint64(code))
		body = protowire.AppendTag(body, 2, protowire.BytesType)
		body = protowire.AppendString(body, message)
	}
	if retryAfter > 0 && (status == http.StatusTooManyRequests || status == http.StatusServiceUnavailable) {
		w.Header().Set("Retry-After", strconv.Itoa(int((retryAfter+time.Second-1)/time.Second)))
	}
	w.Header().Set("Content-Type", contentType(enc))
	w.WriteHeader(status)
	_, _ = w.Write(body)
}
