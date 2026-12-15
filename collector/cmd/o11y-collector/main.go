// Command o11y-collector is the hosted OTLP endpoint for o11y sinks. It accepts OTLP/HTTP and
// OTLP/gRPC on one port and writes each request into its sink's Tables before responding.
package main

import (
	"context"
	"errors"
	"flag"
	"log/slog"
	"net/http"
	"os"
	"os/signal"
	"syscall"
	"time"

	"golang.org/x/net/http2"
	"golang.org/x/net/http2/h2c"

	"github.com/spiraldb/o11y.spiral.build/collector/internal/endpoint"
	"github.com/spiraldb/o11y.spiral.build/collector/internal/sink"
	"github.com/spiraldb/o11y.spiral.build/collector/internal/spiralsdk"
)

func env(name, fallback string) string {
	if value := os.Getenv(name); value != "" {
		return value
	}
	return fallback
}

func main() {
	addr := flag.String("listen", env("O11Y_COLLECTOR_LISTEN", ":"+env("PORT", "4318")), "listen address; serves OTLP/HTTP and OTLP/gRPC (h2c)")
	apiURL := flag.String("api-url", env("SPIRAL_API_URL", ""), "the Spiral stack's API")
	authURL := flag.String("auth-url", env("SPIRAL_AUTH_URL", ""), "Spiral's authorization server, for JWT-bearer exchange")
	scandalURL := flag.String("scandal-url", env("SPIRAL_SCANDAL_URL", ""), "the Spiral stack's ScanDAL")
	flag.Parse()
	if *apiURL == "" || *authURL == "" || *scandalURL == "" {
		slog.Error("--api-url, --auth-url and --scandal-url (or SPIRAL_API_URL, SPIRAL_AUTH_URL, SPIRAL_SCANDAL_URL) are required")
		os.Exit(2)
	}

	writers := sink.NewWriters(sink.Options{
		Connect: spiralsdk.Connector(spiralsdk.Config{APIURL: *apiURL, AuthURL: *authURL, ScandalURL: *scandalURL}),
	})
	server := endpoint.New(writers, endpoint.Limits{})
	httpServer := &http.Server{
		Addr:              *addr,
		Handler:           h2c.NewHandler(server.Handler(), &http2.Server{}),
		ReadHeaderTimeout: 10 * time.Second,
	}

	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()
	go func() {
		<-ctx.Done()
		// Requests in flight finish their writes; new ones are refused.
		shutdown, cancel := context.WithTimeout(context.Background(), 90*time.Second)
		defer cancel()
		_ = httpServer.Shutdown(shutdown)
	}()
	slog.Info("o11y collector listening", "addr", *addr)
	if err := httpServer.ListenAndServe(); err != nil && !errors.Is(err, http.ErrServerClosed) {
		slog.Error("serve", "err", err)
		os.Exit(1)
	}
}
