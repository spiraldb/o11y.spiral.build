package main

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"io"
	"math"
	"strconv"
	"strings"
	"testing"
	"time"

	"github.com/prometheus/prometheus/model/value"
	collectorpb "go.opentelemetry.io/proto/otlp/collector/metrics/v1"
	commonpb "go.opentelemetry.io/proto/otlp/common/v1"
	metricpb "go.opentelemetry.io/proto/otlp/metrics/v1"
	resourcepb "go.opentelemetry.io/proto/otlp/resource/v1"
	"google.golang.org/protobuf/proto"
)

func kv(key, v string) *commonpb.KeyValue {
	return &commonpb.KeyValue{Key: key, Value: &commonpb.AnyValue{Value: &commonpb.AnyValue_StringValue{StringValue: v}}}
}
func point(seconds uint64, v float64) *metricpb.NumberDataPoint {
	return &metricpb.NumberDataPoint{TimeUnixNano: seconds * 1000000000, Value: &metricpb.NumberDataPoint_AsDouble{AsDouble: v}}
}
func gauge(name string, points ...*metricpb.NumberDataPoint) *metricpb.Metric {
	return &metricpb.Metric{Name: name, Data: &metricpb.Metric_Gauge{Gauge: &metricpb.Gauge{DataPoints: points}}}
}
func request(metrics ...*metricpb.Metric) *collectorpb.ExportMetricsServiceRequest {
	return &collectorpb.ExportMetricsServiceRequest{ResourceMetrics: []*metricpb.ResourceMetrics{{Resource: &resourcepb.Resource{Attributes: []*commonpb.KeyValue{kv("service.name", "demo")}}, ScopeMetrics: []*metricpb.ScopeMetrics{{Scope: &commonpb.InstrumentationScope{Name: "test"}, Metrics: metrics}}}}}
}
func evalArgs(name, expr string) []string {
	return []string{"eval", "--raw-metric-name", name, "--complete-input", "--query", expr, "--time-ms", "150000"}
}
func execute(t *testing.T, input *collectorpb.ExportMetricsServiceRequest, args []string) map[string]any {
	t.Helper()
	output, err := run(context.Background(), args, bytes.NewReader(marshal(input)))
	if err != nil {
		t.Fatal(err)
	}
	var result map[string]any
	if err = json.Unmarshal(output, &result); err != nil {
		t.Fatal(err)
	}
	return result["data"].(map[string]any)
}
func vectorValue(t *testing.T, result map[string]any) string {
	t.Helper()
	values := result["result"].([]any)
	if len(values) != 1 {
		t.Fatalf("wanted one vector value, got %v", result)
	}
	return values[0].(map[string]any)["value"].([]any)[1].(string)
}
func expectError(t *testing.T, input *collectorpb.ExportMetricsServiceRequest, args []string, want failure) {
	t.Helper()
	output, err := run(context.Background(), args, bytes.NewReader(marshal(input)))
	if !errors.Is(err, want) || len(output) != 0 {
		t.Fatalf("want %s with no partial output, got %v (%d bytes)", want, err, len(output))
	}
}

func TestOfficialGaugeInstantRangeRegexAndStaleGolden(t *testing.T) {
	points := []*metricpb.NumberDataPoint{point(60, 1), point(90, 2), point(120, 3), {TimeUnixNano: 151000000000, Flags: 1}}
	for _, p := range points {
		p.Attributes = []*commonpb.KeyValue{kv("region", "west")}
	}
	metric := gauge("temperature", points...)
	metric.Unit = "Cel"
	input := request(metric)
	if got := vectorValue(t, execute(t, input, evalArgs("temperature", `sum(temperature_celsius{region=~"we.*",missing=""})`))); got != "3" {
		t.Fatal(got)
	}
	result := execute(t, input, []string{"eval", "--raw-metric-name", "temperature", "--complete-input", "--query", `temperature_celsius{region!="east"}`, "--start-ms", "60000", "--end-ms", "180000", "--step-ms", "30000"})
	values := result["result"].([]any)[0].(map[string]any)["values"]
	encoded, _ := json.Marshal(values)
	if string(encoded) != `[[60,"1"],[90,"2"],[120,"3"],[150,"3"]]` {
		t.Fatalf("range/staleness golden: %s", encoded)
	}
	// Numeric properties on flagged points are ignored, never interpreted as a zero.
	points[3].Value = &metricpb.NumberDataPoint_AsInt{AsInt: 999}
	args := evalArgs("temperature", "temperature_celsius")
	args[len(args)-1] = "180000"
	if len(execute(t, input, args)["result"].([]any)) != 0 {
		t.Fatal("stale series returned")
	}
}
func TestCumulativeResetUsesActualStartTimestamp(t *testing.T) {
	data := []*metricpb.NumberDataPoint{point(60, 100), point(90, 120), point(120, 150), point(150, 160)}
	for i, p := range data {
		p.StartTimeUnixNano = 1000000000
		if i >= 2 {
			p.StartTimeUnixNano = 100000000000
		}
	}
	metric := &metricpb.Metric{Name: "requests", Unit: "1", Data: &metricpb.Metric_Sum{Sum: &metricpb.Sum{IsMonotonic: true, AggregationTemporality: metricpb.AggregationTemporality_AGGREGATION_TEMPORALITY_CUMULATIVE, DataPoints: data}}}
	if got := vectorValue(t, execute(t, request(metric), evalArgs("requests", "resets(requests_total[2m])"))); got != "1" {
		t.Fatalf("increasing values still reset at changed start timestamp: %s", got)
	}
	rate := vectorValue(t, execute(t, request(metric), evalArgs("requests", "rate(requests_total[2m])")))
	if rate != "1.9999999999999998" {
		t.Fatalf("pinned reference rate golden: %s", rate)
	}
}
func histogramMetric(points ...*metricpb.HistogramDataPoint) *metricpb.Metric {
	return &metricpb.Metric{Name: "latency", Unit: "s", Data: &metricpb.Metric_Histogram{Histogram: &metricpb.Histogram{AggregationTemporality: metricpb.AggregationTemporality_AGGREGATION_TEMPORALITY_CUMULATIVE, DataPoints: points}}}
}
func TestOfficialClassicHistogramQuantileAndStaleFanout(t *testing.T) {
	sum := 5.0
	recorded := &metricpb.HistogramDataPoint{TimeUnixNano: 120000000000, Count: 3, Sum: &sum, ExplicitBounds: []float64{1, 2}, BucketCounts: []uint64{1, 1, 1}}
	input := request(histogramMetric(recorded))
	if got := vectorValue(t, execute(t, input, evalArgs("latency", "histogram_quantile(0.5,latency_seconds_bucket)"))); got != "1.5" {
		t.Fatal(got)
	}
	input.ResourceMetrics[0].ScopeMetrics[0].Metrics[0].GetHistogram().DataPoints = append(input.ResourceMetrics[0].ScopeMetrics[0].Metrics[0].GetHistogram().DataPoints, &metricpb.HistogramDataPoint{TimeUnixNano: 151000000000, Flags: 1, Count: 999})
	args := evalArgs("latency", "latency_seconds_bucket")
	args[len(args)-1] = "180000"
	if len(execute(t, input, args)["result"].([]any)) != 0 {
		t.Fatal("stale finite buckets survived an absent-bounds marker")
	}
	args[5] = "latency_seconds_sum"
	if len(execute(t, input, args)["result"].([]any)) != 0 {
		t.Fatal("stale sum survived")
	}
}
func TestPrometheusPrecisionAndNonfiniteRepresentation(t *testing.T) {
	cases := []struct {
		value    isNumber
		expected string
	}{{isNumber{integer: 9007199254740993, isInt: true}, "9007199254740992"}, {isNumber{number: math.Inf(1)}, "+Inf"}, {isNumber{number: math.Inf(-1)}, "-Inf"}, {isNumber{number: math.Copysign(0, -1)}, "-0"}, {isNumber{number: math.Float64frombits(0x7ff8000000000042)}, "NaN"}}
	for _, test := range cases {
		p := point(120, test.value.number)
		if test.value.isInt {
			p.Value = &metricpb.NumberDataPoint_AsInt{AsInt: test.value.integer}
		}
		if got := vectorValue(t, execute(t, request(gauge("precise", p)), evalArgs("precise", "precise"))); got != test.expected {
			t.Fatalf("want %s got %s", test.expected, got)
		}
	}
	p := point(120, math.Float64frombits(value.StaleNaN))
	expectError(t, request(gauge("precise", p)), evalArgs("precise", "precise"), unsupportedMetric)
}

type isNumber struct {
	integer int64
	number  float64
	isInt   bool
}

func TestEquivalentDuplicatesAndContextReordering(t *testing.T) {
	a := point(120, 3)
	a.Attributes = []*commonpb.KeyValue{kv("b", "2"), kv("a", "1")}
	a.StartTimeUnixNano = 999000000000
	b := proto.Clone(a).(*metricpb.NumberDataPoint)
	b.Attributes[0], b.Attributes[1] = b.Attributes[1], b.Attributes[0]
	b.StartTimeUnixNano = 0
	input := request(gauge("sample", a))
	other := proto.Clone(input.ResourceMetrics[0]).(*metricpb.ResourceMetrics)
	other.ScopeMetrics[0].Metrics[0].GetGauge().DataPoints = []*metricpb.NumberDataPoint{b}
	input.ResourceMetrics = append(input.ResourceMetrics, other)
	if got := vectorValue(t, execute(t, input, evalArgs("sample", "sum(sample)"))); got != "3" {
		t.Fatal("duplicate was accumulated", got)
	}
	b.Value = &metricpb.NumberDataPoint_AsDouble{AsDouble: 4}
	expectError(t, input, evalArgs("sample", "sample"), conflictingDuplicate)
	b.Value = &metricpb.NumberDataPoint_AsDouble{AsDouble: 3}
	b.TimeUnixNano++
	expectError(t, input, evalArgs("sample", "sample"), timestampCollision)
}
func TestMappingCollisionsAndConflictingDescriptorsFailClosed(t *testing.T) {
	a := point(120, 1)
	a.Attributes = []*commonpb.KeyValue{kv("typed", "1")}
	b := proto.Clone(a).(*metricpb.NumberDataPoint)
	b.Attributes[0].Value = &commonpb.AnyValue{Value: &commonpb.AnyValue_IntValue{IntValue: 1}}
	expectError(t, request(gauge("sample", a, b)), evalArgs("sample", "sample"), ambiguousSeries)
	a.Attributes = []*commonpb.KeyValue{kv("a.b", "x"), kv("a_b", "y")}
	expectError(t, request(gauge("sample", a)), evalArgs("sample", "sample"), conversionFailed)
	first := gauge("sample", point(120, 1))
	second := gauge("sample", point(121, 2))
	second.Unit = "s"
	expectError(t, request(first, second), evalArgs("sample", "sample"), ambiguousSeries)
}
func TestEmptyDescriptorsAreRequiredAndScopeIsExplicit(t *testing.T) {
	args := evalArgs("sample", "sample")
	expectError(t, &collectorpb.ExportMetricsServiceRequest{}, args, missingDescriptor)
	if len(execute(t, request(gauge("sample")), args)["result"].([]any)) != 0 {
		t.Fatal("empty descriptor should produce empty results")
	}
	expectError(t, request(gauge("sample")), evalArgs("sample", "unrelated"), unsupportedSelector)
	expectError(t, request(gauge("sample")), evalArgs("sample", `{__name__=~".+"}`), unsupportedSelector)
	expectError(t, request(gauge("sample")), evalArgs("sample", "sample + unrelated"), unsupportedSelector)
	expectError(t, request(gauge("unrelated")), args, unsupportedMetric)
	args = append(args[:3], args[4:]...)
	expectError(t, request(gauge("sample")), args, incompleteInput)
}
func TestUnsupportedFamiliesInvalidPointsAndMalformedInput(t *testing.T) {
	delta := &metricpb.Metric{Name: "x", Data: &metricpb.Metric_Sum{Sum: &metricpb.Sum{AggregationTemporality: metricpb.AggregationTemporality_AGGREGATION_TEMPORALITY_DELTA}}}
	for _, m := range []*metricpb.Metric{delta, {Name: "x", Data: &metricpb.Metric_ExponentialHistogram{ExponentialHistogram: &metricpb.ExponentialHistogram{}}}, {Name: "x", Data: &metricpb.Metric_Summary{Summary: &metricpb.Summary{}}}} {
		expectError(t, request(m), evalArgs("x", "x"), unsupportedMetric)
	}
	for _, p := range []*metricpb.NumberDataPoint{{}, {TimeUnixNano: 120000000000}} {
		expectError(t, request(gauge("x", p)), evalArgs("x", "x"), invalidInput)
	}
	bad := histogramMetric(&metricpb.HistogramDataPoint{TimeUnixNano: 120000000000, Count: 3, BucketCounts: []uint64{1}})
	expectError(t, request(bad), evalArgs("latency", "latency_seconds_count"), invalidInput)
	output, err := run(context.Background(), evalArgs("x", "x"), bytes.NewReader([]byte{0xff}))
	if err != invalidInput || len(output) != 0 {
		t.Fatal(err)
	}
}
func TestInputPointContextAndSeriesBudgets(t *testing.T) {
	if _, err := readInput(context.Background(), strings.NewReader(strings.Repeat("x", maxInputBytes+1))); err != inputLimit {
		t.Fatal(err)
	}
	points := make([]*metricpb.NumberDataPoint, maxPoints+1)
	for i := range points {
		points[i] = point(120, 1)
	}
	expectError(t, request(gauge("x", points...)), evalArgs("x", "x"), inputLimit)
	points = points[:1001]
	for i := range points {
		points[i] = point(120, 1)
		points[i].Attributes = []*commonpb.KeyValue{kv("unique", strconv.Itoa(i))}
	}
	expectError(t, request(gauge("x", points...)), evalArgs("x", "x"), inputLimit)
	repeated := request(gauge("x", make([]*metricpb.NumberDataPoint, 5000)...))
	for i := range repeated.ResourceMetrics[0].ScopeMetrics[0].Metrics[0].GetGauge().DataPoints {
		repeated.ResourceMetrics[0].ScopeMetrics[0].Metrics[0].GetGauge().DataPoints[i] = point(120, 1)
	}
	repeated.ResourceMetrics[0].Resource.Attributes = append(repeated.ResourceMetrics[0].Resource.Attributes, kv("large", strings.Repeat("x", 4096)))
	expectError(t, repeated, evalArgs("x", "x"), inputLimit)
}
func TestPlannerUsesOfficialOffsetSubqueryAndLookbackBounds(t *testing.T) {
	args := []string{"plan", "--query", "rate(requests_total[5m] offset 1m)", "--start-ms", "600000", "--end-ms", "900000", "--step-ms", "30000"}
	data, err := run(context.Background(), args, nil)
	if err != nil {
		t.Fatal(err)
	}
	var p plan
	if json.Unmarshal(data, &p) != nil {
		t.Fatal("invalid plan")
	}
	if p.Version != 1 || p.Engine != engineVersion || p.MinMS != 240001 || p.MaxMS != 840000 || len(p.Selectors) != 1 {
		t.Fatalf("official planner bounds: %+v", p)
	}
	if bytes.Contains(data, []byte(args[2])) {
		t.Fatal("full query echoed in plan")
	}
	output, err := run(context.Background(), []string{"plan", "--query", "(", "--time-ms", "0"}, nil)
	if err != invalidQuery || len(output) != 0 {
		t.Fatal(err)
	}
}
func TestCancellationDeadlineOutputAndEngineSampleBudgets(t *testing.T) {
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	if _, err := run(ctx, []string{"plan", "--query", "x", "--time-ms", "1000"}, nil); err != deadlineExceeded {
		t.Fatal(err)
	}
	reader, writer := io.Pipe()
	defer reader.Close()
	defer writer.Close()
	ctx, cancel = context.WithTimeout(context.Background(), time.Millisecond)
	defer cancel()
	if _, err := readInput(ctx, reader); err != deadlineExceeded {
		t.Fatal(err)
	}
	if _, err := encodeOutput(strings.Repeat("x", maxOutputBytes)); err != outputLimit {
		t.Fatal(err)
	}
	points := []*metricpb.NumberDataPoint{}
	for i := 0; i < 20; i++ {
		p := point(1, 1)
		p.TimeUnixNano = 1000000
		p.Attributes = []*commonpb.KeyValue{kv("series", strconv.Itoa(i))}
		points = append(points, p)
	}
	args := []string{"eval", "--raw-metric-name", "x", "--complete-input", "--query", "x", "--start-ms", "0", "--end-ms", "9999", "--step-ms", "1"}
	expectError(t, request(gauge("x", points...)), args, evaluationFailed)
}

func TestHistogramDuplicateAndNonMonotonicSumViews(t *testing.T) {
	hist := histogramMetric(&metricpb.HistogramDataPoint{TimeUnixNano: 120000000000, Count: 2, BucketCounts: []uint64{1, 1}, ExplicitBounds: []float64{1}})
	hist.GetHistogram().DataPoints = append(hist.GetHistogram().DataPoints, proto.Clone(hist.GetHistogram().DataPoints[0]).(*metricpb.HistogramDataPoint))
	if got := vectorValue(t, execute(t, request(hist), evalArgs("latency", "latency_seconds_count"))); got != "2" {
		t.Fatal("histogram duplicate was added", got)
	}
	hist.GetHistogram().DataPoints[1].BucketCounts = []uint64{0, 2}
	expectError(t, request(hist), evalArgs("latency", "latency_seconds_count"), conflictingDuplicate)
	sum := &metricpb.Metric{Name: "active", Data: &metricpb.Metric_Sum{Sum: &metricpb.Sum{AggregationTemporality: metricpb.AggregationTemporality_AGGREGATION_TEMPORALITY_CUMULATIVE, DataPoints: []*metricpb.NumberDataPoint{point(120, -5)}}}}
	if got := vectorValue(t, execute(t, request(sum), evalArgs("active", "active"))); got != "-5" {
		t.Fatal(got)
	}
}
func TestEmptyMetadataAmplificationIsAlsoBounded(t *testing.T) {
	input := request(gauge("x"))
	input.ResourceMetrics[0].SchemaUrl = strings.Repeat("s", 1<<20)
	metrics := input.ResourceMetrics[0].ScopeMetrics[0]
	for i := 0; i < 20; i++ {
		metrics.Metrics = append(metrics.Metrics, gauge("x"))
	}
	expectError(t, input, evalArgs("x", "x"), inputLimit)
}
func TestSubqueriesAtModifiersAndAbsentLabelMatcher(t *testing.T) {
	output, err := run(context.Background(), []string{"plan", "--query", "max_over_time(x[5m:30s] @ 600)", "--time-ms", "900000"}, nil)
	if err != nil {
		t.Fatal(err)
	}
	var p plan
	if json.Unmarshal(output, &p) != nil {
		t.Fatal("plan decode")
	}
	if p.MinMS != 1 || p.MaxMS != 600000 {
		t.Fatalf("official subquery+lookback plan golden: %+v", p)
	}
	input := request(gauge("x", point(120, 2)))
	if len(execute(t, input, evalArgs("x", `x{absent!=""}`))["result"].([]any)) != 0 {
		t.Fatal("absent label must match empty string")
	}
	for _, args := range [][]string{{"plan", "--query", "x", "--time-ms", "-1"}, {"plan", "--query", "x", "--start-ms", "0", "--end-ms", "1", "--step-ms", "9223372036854775807"}, {"plan", "--query", "x", "--time-ms", "0", "--timeout", "21s"}} {
		if _, err := run(context.Background(), args, nil); err != invalidOptions {
			t.Fatal(err)
		}
	}
}

func TestRealCLIGaugeIgnoresTheEntireUnsignedStartTime(t *testing.T) {
	p := point(120, 3)
	p.StartTimeUnixNano = math.MaxUint64
	input := request(gauge("sample", p))
	actual, diagnostic, err := cliDescribe(t, input, evalArgs("sample", "sample")...)
	if err != nil || diagnostic != "" {
		t.Fatalf("ignored gauge start rejected: %v %s", err, diagnostic)
	}
	p.StartTimeUnixNano = 0
	expected, diagnostic, err := cliDescribe(t, input, evalArgs("sample", "sample")...)
	if err != nil || diagnostic != "" || actual != expected {
		t.Fatalf("ignored gauge start changed evaluation: %v %s", err, diagnostic)
	}
	// The observation domain and meaningful cumulative windows remain checked.
	p.TimeUnixNano = math.MaxUint64
	expectError(t, input, evalArgs("sample", "sample"), invalidInput)
	p.TimeUnixNano = 120000000000
	p.StartTimeUnixNano = math.MaxUint64
	sum := &metricpb.Metric{Name: "sample", Data: &metricpb.Metric_Sum{Sum: &metricpb.Sum{AggregationTemporality: metricpb.AggregationTemporality_AGGREGATION_TEMPORALITY_CUMULATIVE, DataPoints: []*metricpb.NumberDataPoint{p}}}}
	expectError(t, request(sum), evalArgs("sample", "sample"), invalidInput)
}
