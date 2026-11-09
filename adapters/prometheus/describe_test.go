package main

import (
	"bytes"
	"context"
	"os"
	"os/exec"
	"strings"
	"testing"
	"time"

	collectorpb "go.opentelemetry.io/proto/otlp/collector/metrics/v1"
	metricpb "go.opentelemetry.io/proto/otlp/metrics/v1"
	"google.golang.org/protobuf/proto"
)

const cliTestEnvironment = "O11Y_PROMETHEUS_CLI_TEST"

// Re-execute the actual main entry point without requiring a separate build during tests.
func TestDescribeCLIProcessHelper(t *testing.T) {
	if os.Getenv(cliTestEnvironment) != "1" {
		return
	}
	for i, arg := range os.Args {
		if arg == "--" {
			os.Args = append([]string{os.Args[0]}, os.Args[i+1:]...)
			main()
			os.Exit(0)
		}
	}
	os.Exit(2)
}
func cliDescribe(t *testing.T, input *collectorpb.ExportMetricsServiceRequest, args ...string) (string, string, error) {
	t.Helper()
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	command := exec.CommandContext(ctx, os.Args[0], append([]string{"-test.run=^TestDescribeCLIProcessHelper$", "--"}, args...)...)
	command.Env = []string{cliTestEnvironment + "=1"}
	command.Stdin = bytes.NewReader(marshal(input))
	var output, diagnostic bytes.Buffer
	command.Stdout = &output
	command.Stderr = &diagnostic
	err := command.Run()
	return output.String(), diagnostic.String(), err
}
func TestDescribeRealCLIGoldens(t *testing.T) {
	cumulative := metricpb.AggregationTemporality_AGGREGATION_TEMPORALITY_CUMULATIVE
	tests := []struct {
		metric *metricpb.Metric
		want   string
	}{
		{&metricpb.Metric{Name: "temperature", Unit: "Cel", Data: &metricpb.Metric_Gauge{Gauge: &metricpb.Gauge{}}}, `{"version":1,"engine":"prometheus-v0.316.0","translation":"otlp-underscore-suffix-v1","raw_metric_name":"temperature","unit":"Cel","family":"gauge","aliases":["temperature_celsius"]}`},
		{&metricpb.Metric{Name: "requests", Unit: "1", Data: &metricpb.Metric_Sum{Sum: &metricpb.Sum{AggregationTemporality: cumulative, IsMonotonic: true}}}, `{"version":1,"engine":"prometheus-v0.316.0","translation":"otlp-underscore-suffix-v1","raw_metric_name":"requests","unit":"1","family":"sum","aggregation_temporality":"cumulative","is_monotonic":true,"aliases":["requests_total"]}`},
		{&metricpb.Metric{Name: "active", Data: &metricpb.Metric_Sum{Sum: &metricpb.Sum{AggregationTemporality: cumulative}}}, `{"version":1,"engine":"prometheus-v0.316.0","translation":"otlp-underscore-suffix-v1","raw_metric_name":"active","unit":"","family":"sum","aggregation_temporality":"cumulative","is_monotonic":false,"aliases":["active"]}`},
		{histogramMetric(), `{"version":1,"engine":"prometheus-v0.316.0","translation":"otlp-underscore-suffix-v1","raw_metric_name":"latency","unit":"s","family":"histogram","aggregation_temporality":"cumulative","aliases":["latency_seconds_bucket","latency_seconds_count","latency_seconds_sum"]}`},
	}
	for _, test := range tests {
		t.Run(test.metric.Name, func(t *testing.T) {
			input := request(test.metric)
			input.ResourceMetrics = append(input.ResourceMetrics, proto.Clone(input.ResourceMetrics[0]).(*metricpb.ResourceMetrics))
			output, diagnostic, err := cliDescribe(t, input, "describe", "--raw-metric-name", test.metric.Name, "--complete-input")
			if err != nil || diagnostic != "" || output != test.want+"\n" {
				t.Fatalf("CLI golden mismatch: %v stdout=%s stderr=%s", err, output, diagnostic)
			}
		})
	}
}
func TestDescribeRealCLIFailsWithoutPartialOutput(t *testing.T) {
	conflicting := request(gauge("x"), &metricpb.Metric{Name: "x", Unit: "s", Data: &metricpb.Metric_Gauge{Gauge: &metricpb.Gauge{}}})
	cases := []struct {
		input *collectorpb.ExportMetricsServiceRequest
		args  []string
		code  failure
	}{
		{request(gauge("x", point(1, 1))), []string{"describe", "--raw-metric-name", "x", "--complete-input"}, invalidInput},
		{request(gauge("x", &metricpb.NumberDataPoint{TimeUnixNano: 1, Flags: 1})), []string{"describe", "--raw-metric-name", "x", "--complete-input"}, invalidInput},
		{request(gauge("x")), []string{"describe", "--raw-metric-name", "x"}, incompleteInput},
		{request(gauge("x")), []string{"describe", "--raw-metric-name", "x", "--complete-input", "--time-ms", "1"}, invalidOptions},
		{&collectorpb.ExportMetricsServiceRequest{}, []string{"describe", "--raw-metric-name", "x", "--complete-input"}, missingDescriptor},
		{conflicting, []string{"describe", "--raw-metric-name", "x", "--complete-input"}, ambiguousSeries},
		{request(&metricpb.Metric{Name: "x", Data: &metricpb.Metric_ExponentialHistogram{ExponentialHistogram: &metricpb.ExponentialHistogram{}}}), []string{"describe", "--raw-metric-name", "x", "--complete-input"}, unsupportedMetric},
	}
	for _, test := range cases {
		output, diagnostic, err := cliDescribe(t, test.input, test.args...)
		if err == nil || output != "" || diagnostic != string(test.code)+"\n" {
			t.Fatalf("want %s no partial stdout, got %v %q %q", test.code, err, output, diagnostic)
		}
	}
}
func TestDescribeSharesMetadataBudgetsAndDeadline(t *testing.T) {
	input := request(gauge("x"))
	input.ResourceMetrics[0].SchemaUrl = strings.Repeat("s", 1<<20)
	for i := 0; i < 20; i++ {
		input.ResourceMetrics[0].ScopeMetrics[0].Metrics = append(input.ResourceMetrics[0].ScopeMetrics[0].Metrics, gauge("x"))
	}
	output, err := run(context.Background(), []string{"describe", "--raw-metric-name", "x", "--complete-input"}, bytes.NewReader(marshal(input)))
	if err != inputLimit || len(output) != 0 {
		t.Fatal(err)
	}
	output, err = run(context.Background(), []string{"describe", "--raw-metric-name", "x", "--complete-input"}, strings.NewReader(strings.Repeat("x", maxInputBytes+1)))
	if err != inputLimit || len(output) != 0 {
		t.Fatal(err)
	}
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	output, err = run(ctx, []string{"describe", "--raw-metric-name", "x", "--complete-input"}, bytes.NewReader(marshal(request(gauge("x")))))
	if err != deadlineExceeded || len(output) != 0 {
		t.Fatal(err)
	}
}
