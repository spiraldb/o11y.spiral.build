package endpoint

import (
	"context"
	"net/http"
	"strconv"
	"strings"
	"time"

	"go.opentelemetry.io/collector/pdata/plog/plogotlp"
	"go.opentelemetry.io/collector/pdata/pmetric/pmetricotlp"
	"go.opentelemetry.io/collector/pdata/ptrace/ptraceotlp"
	"google.golang.org/genproto/googleapis/rpc/errdetails"
	"google.golang.org/grpc"
	"google.golang.org/grpc/codes"
	_ "google.golang.org/grpc/encoding/gzip" // Collectors compress gRPC exports with gzip by default.
	"google.golang.org/grpc/metadata"
	"google.golang.org/grpc/status"
	"google.golang.org/protobuf/types/known/durationpb"

	"github.com/spiraldb/o11y.spiral.build/collector/internal/sink"
)

// Metadata keys that name a sink on gRPC, whose method paths cannot.
const (
	ProjectHeader  = "x-o11y-project"
	WorkloadHeader = "x-o11y-workload"
)

// Handler serves OTLP/gRPC and OTLP/HTTP on one port, over HTTP/1.1 or HTTP/2 with or without
// TLS, so the endpoint needs one listener.
func (s *Server) Handler() http.Handler {
	grpcServer := s.grpcServer()
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.ProtoMajor == 2 && strings.HasPrefix(r.Header.Get("Content-Type"), "application/grpc") {
			// The permit is taken before gRPC reads the message, so it bounds the memory
			// requests hold.
			if !s.acquire() {
				refuseGRPC(w, s.limits.RetryAfter)
				return
			}
			defer s.release()
			grpcServer.ServeHTTP(w, r)
			return
		}
		s.serveHTTP(w, r)
	})
}

// refuseGRPC writes a trailers-only Unavailable response without reading the request.
func refuseGRPC(w http.ResponseWriter, retryAfter time.Duration) {
	w.Header().Set("Content-Type", "application/grpc")
	w.Header().Set("Grpc-Status", strconv.Itoa(int(codes.Unavailable)))
	w.Header().Set("Grpc-Message", "collector busy; retry")
	w.Header().Set("Retry-After", strconv.Itoa(int((retryAfter+time.Second-1)/time.Second)))
	w.WriteHeader(http.StatusOK)
}

// grpcServer serves the three OTLP export services. Handler admits its requests.
func (s *Server) grpcServer() *grpc.Server {
	server := grpc.NewServer(grpc.MaxRecvMsgSize(int(s.limits.MaxBodyBytes)))
	plogotlp.RegisterGRPCServer(server, &logsService{s: s})
	ptraceotlp.RegisterGRPCServer(server, &tracesService{s: s})
	pmetricotlp.RegisterGRPCServer(server, &metricsService{s: s})
	return server
}

// grpcRequest returns one gRPC export's credential, Project and bounded context.
func (s *Server) grpcRequest(ctx context.Context) (context.Context, func(), sink.Credential, string, error) {
	md, _ := metadata.FromIncomingContext(ctx)
	token, ok := bearer(md.Get("authorization"))
	if !ok {
		return nil, nil, sink.Credential{}, "", status.Error(codes.Unauthenticated, "one bearer token is required")
	}
	projects, workloads := md.Get(ProjectHeader), md.Get(WorkloadHeader)
	if len(projects) != 1 || projects[0] == "" || len(workloads) > 1 || (len(workloads) == 1 && workloads[0] == "") {
		return nil, nil, sink.Credential{}, "", status.Error(codes.InvalidArgument, "one x-o11y-project and at most one x-o11y-workload are required")
	}
	workload := ""
	if len(workloads) == 1 {
		workload = workloads[0]
	}
	ctx, cancel := context.WithTimeout(ctx, s.limits.Timeout)
	return ctx, cancel, credential(workload, token), projects[0], nil
}

// retryableStatus is Unavailable, which OTLP/gRPC always retries, with the advised delay.
func (s *Server) retryableStatus(message string, delay time.Duration) error {
	st := status.New(codes.Unavailable, message)
	if detailed, err := st.WithDetails(&errdetails.RetryInfo{RetryDelay: durationpb.New(delay)}); err == nil {
		st = detailed
	}
	return st.Err()
}

func (s *Server) grpcFailure(err error) error {
	if err == nil {
		return nil
	}
	f := sink.Classify(err)
	switch f.Kind {
	case sink.Rejected:
		return status.Error(codes.InvalidArgument, "invalid telemetry: "+f.Error())
	case sink.Denied:
		return status.Error(codes.PermissionDenied, "this credential may not write this sink")
	default:
		return s.retryableStatus("write not committed; retry", s.retryAfter(f))
	}
}

type logsService struct {
	plogotlp.UnimplementedGRPCServer
	s *Server
}

func (l *logsService) Export(ctx context.Context, req plogotlp.ExportRequest) (plogotlp.ExportResponse, error) {
	ctx, done, cred, project, err := l.s.grpcRequest(ctx)
	if err != nil {
		return plogotlp.NewExportResponse(), err
	}
	defer done()
	return plogotlp.NewExportResponse(), l.s.grpcFailure(l.s.sink.WriteLogs(ctx, cred, project, req.Logs()))
}

type tracesService struct {
	ptraceotlp.UnimplementedGRPCServer
	s *Server
}

func (t *tracesService) Export(ctx context.Context, req ptraceotlp.ExportRequest) (ptraceotlp.ExportResponse, error) {
	ctx, done, cred, project, err := t.s.grpcRequest(ctx)
	if err != nil {
		return ptraceotlp.NewExportResponse(), err
	}
	defer done()
	return ptraceotlp.NewExportResponse(), t.s.grpcFailure(t.s.sink.WriteTraces(ctx, cred, project, req.Traces()))
}

type metricsService struct {
	pmetricotlp.UnimplementedGRPCServer
	s *Server
}

func (m *metricsService) Export(ctx context.Context, req pmetricotlp.ExportRequest) (pmetricotlp.ExportResponse, error) {
	ctx, done, cred, project, err := m.s.grpcRequest(ctx)
	if err != nil {
		return pmetricotlp.NewExportResponse(), err
	}
	defer done()
	return pmetricotlp.NewExportResponse(), m.s.grpcFailure(m.s.sink.WriteMetrics(ctx, cred, project, req.Metrics()))
}
