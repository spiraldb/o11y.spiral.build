// Package spiralexporter is an OpenTelemetry Collector exporter that writes into a Spiral o11y
// sink directly, with the same projection and write path as the hosted collector.
//
// Each export is one synchronous ingest write, acknowledged once its segment commits. The
// exporter keeps no sending queue: failures go back through the pipeline, retried in process
// per `retry_on_failure` and otherwise returned to the receiver's sender.
package spiralexporter

import (
	"context"
	"errors"
	"fmt"
	"os"
	"strings"
	"sync"

	"go.opentelemetry.io/collector/component"
	"go.opentelemetry.io/collector/config/configretry"
	"go.opentelemetry.io/collector/consumer"
	"go.opentelemetry.io/collector/consumer/consumererror"
	"go.opentelemetry.io/collector/exporter"
	"go.opentelemetry.io/collector/exporter/exporterhelper"
	"go.opentelemetry.io/collector/pdata/plog"
	"go.opentelemetry.io/collector/pdata/pmetric"
	"go.opentelemetry.io/collector/pdata/ptrace"

	"github.com/spiraldb/o11y.spiral.build/collector/internal/sink"
	"github.com/spiraldb/o11y.spiral.build/collector/internal/spiralsdk"
)

// Type is the exporter's configuration key, `spiral`.
var Type = component.MustNewType("spiral")

// Config names the sink and the credential the exporter writes with.
type Config struct {
	APIURL     string `mapstructure:"api_url"`
	AuthURL    string `mapstructure:"auth_url"`
	ScandalURL string `mapstructure:"scandal_url"`
	// Project is the sink's dedicated Project.
	Project string `mapstructure:"project"`
	// WorkloadID, when set, makes TokenFile a platform OIDC token exchanged for this producer
	// Workload. When empty, TokenFile holds a Spiral access token used unchanged.
	WorkloadID string `mapstructure:"workload_id"`
	// TokenFile is read on every export, so a rotated token (such as a projected Kubernetes
	// service account token) takes effect without a restart.
	TokenFile string `mapstructure:"token_file"`

	exporterhelper.TimeoutConfig `mapstructure:",squash"`
	BackOffConfig                configretry.BackOffConfig `mapstructure:"retry_on_failure"`
}

// Validate reports a configuration that cannot name a sink and credential.
func (c *Config) Validate() error {
	var missing []string
	for name, value := range map[string]string{"api_url": c.APIURL, "auth_url": c.AuthURL, "scandal_url": c.ScandalURL, "project": c.Project, "token_file": c.TokenFile} {
		if value == "" {
			missing = append(missing, name)
		}
	}
	if len(missing) > 0 {
		return fmt.Errorf("spiral exporter requires %s", strings.Join(missing, ", "))
	}
	return nil
}

// NewFactory returns the exporter's factory, for a Collector distribution's builder config.
func NewFactory() exporter.Factory {
	return exporter.NewFactory(Type, createDefaultConfig,
		exporter.WithLogs(createLogs, component.StabilityLevelAlpha),
		exporter.WithTraces(createTraces, component.StabilityLevelAlpha),
		exporter.WithMetrics(createMetrics, component.StabilityLevelAlpha),
	)
}

func createDefaultConfig() component.Config {
	return &Config{
		TimeoutConfig: exporterhelper.NewDefaultTimeoutConfig(),
		BackOffConfig: configretry.NewDefaultBackOffConfig(),
	}
}

// spiralExporter is shared by a Config's three signal exporters, so they share one credential
// cache and one token exchange.
type spiralExporter struct {
	cfg     *Config
	writers *sink.Writers
}

var exporters sync.Map // *Config -> *spiralExporter

func exporterFor(cfg *Config) *spiralExporter {
	shared, _ := exporters.LoadOrStore(cfg, newExporter(cfg))
	return shared.(*spiralExporter)
}

func newExporter(cfg *Config) *spiralExporter {
	return &spiralExporter{cfg: cfg, writers: sink.NewWriters(sink.Options{
		Connect: spiralsdk.Connector(spiralsdk.Config{APIURL: cfg.APIURL, AuthURL: cfg.AuthURL, ScandalURL: cfg.ScandalURL}),
		// One credential at a time, plus the previous one while a rotated token takes over.
		MaxClients: 2,
	})}
}

func (e *spiralExporter) credential() (sink.Credential, error) {
	raw, err := os.ReadFile(e.cfg.TokenFile)
	if err != nil {
		return sink.Credential{}, fmt.Errorf("read token file: %w", err)
	}
	token := strings.TrimSpace(string(raw))
	if e.cfg.WorkloadID == "" {
		return sink.Credential{Mode: sink.SpiralToken, Token: token}, nil
	}
	return sink.Credential{Mode: sink.PlatformToken, WorkloadID: e.cfg.WorkloadID, Token: token}, nil
}

// consumerError maps a sink failure to the pipeline's retry semantics.
func consumerError(err error) error {
	if err == nil {
		return nil
	}
	f := sink.Classify(err)
	switch f.Kind {
	case sink.Rejected, sink.Denied:
		return consumererror.NewPermanent(f)
	case sink.Throttled:
		return exporterhelper.NewThrottleRetry(f, f.RetryAfter)
	default:
		return f
	}
}

func (e *spiralExporter) pushLogs(ctx context.Context, logs plog.Logs) error {
	cred, err := e.credential()
	if err != nil {
		return err
	}
	return consumerError(e.writers.WriteLogs(ctx, cred, e.cfg.Project, logs))
}

func (e *spiralExporter) pushTraces(ctx context.Context, traces ptrace.Traces) error {
	cred, err := e.credential()
	if err != nil {
		return err
	}
	return consumerError(e.writers.WriteTraces(ctx, cred, e.cfg.Project, traces))
}

func (e *spiralExporter) pushMetrics(ctx context.Context, metrics pmetric.Metrics) error {
	cred, err := e.credential()
	if err != nil {
		return err
	}
	return consumerError(e.writers.WriteMetrics(ctx, cred, e.cfg.Project, metrics))
}

func config(cfg component.Config) (*Config, error) {
	c, ok := cfg.(*Config)
	if !ok {
		return nil, errors.New("spiral exporter: unexpected configuration type")
	}
	return c, nil
}

// options keep the pipeline synchronous: no sending queue, so a write is acknowledged only
// after it commits, and the data's sender holds anything not yet written.
func options(c *Config) []exporterhelper.Option {
	return []exporterhelper.Option{
		exporterhelper.WithTimeout(c.TimeoutConfig),
		exporterhelper.WithRetry(c.BackOffConfig),
		exporterhelper.WithCapabilities(consumer.Capabilities{MutatesData: false}),
	}
}

func createLogs(ctx context.Context, set exporter.Settings, cfg component.Config) (exporter.Logs, error) {
	c, err := config(cfg)
	if err != nil {
		return nil, err
	}
	return exporterhelper.NewLogs(ctx, set, cfg, exporterFor(c).pushLogs, options(c)...)
}

func createTraces(ctx context.Context, set exporter.Settings, cfg component.Config) (exporter.Traces, error) {
	c, err := config(cfg)
	if err != nil {
		return nil, err
	}
	return exporterhelper.NewTraces(ctx, set, cfg, exporterFor(c).pushTraces, options(c)...)
}

func createMetrics(ctx context.Context, set exporter.Settings, cfg component.Config) (exporter.Metrics, error) {
	c, err := config(cfg)
	if err != nil {
		return nil, err
	}
	return exporterhelper.NewMetrics(ctx, set, cfg, exporterFor(c).pushMetrics, options(c)...)
}
