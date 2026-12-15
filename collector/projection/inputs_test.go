package projection

import (
	"encoding/json"
	"flag"
	"math"
	"os"
	"path/filepath"
	"testing"

	"go.opentelemetry.io/collector/pdata/pcommon"
	"go.opentelemetry.io/collector/pdata/plog"
	"go.opentelemetry.io/collector/pdata/pmetric"
	"go.opentelemetry.io/collector/pdata/ptrace"
	commonpb "go.opentelemetry.io/proto/otlp/common/v1"
	logspb "go.opentelemetry.io/proto/otlp/logs/v1"
	resourcepb "go.opentelemetry.io/proto/otlp/resource/v1"
	"google.golang.org/protobuf/proto"
)

// The golden inputs are OTLP requests as a stock Collector sends them: pdata's protobuf
// encoding. `go test ./projection -run TestWriteGoldenInputs -update-inputs` rewrites them;
// the Rust intake then projects each into the expected rows (see testdata/projection/README.md).
var updateInputs = flag.Bool("update-inputs", false, "rewrite the golden OTLP inputs and case manifest")

const goldenDir = "../testdata/projection"

// goldenIngestedAt is the ingestion time both projections use for every case.
const goldenIngestedAt = uint64(1_700_000_000_123_456_789)

// goldenProject is the sink's Project, written as every row's sink_id.
const goldenProject = "proj_golden"

type goldenCase struct {
	Name            string           `json:"name"`
	Signal          string           `json:"signal"`
	Input           string           `json:"input"`
	ResourceColumns []ResourceColumn `json:"resource_columns,omitempty"`
	ExtraColumns    []extraColumn    `json:"extra_columns,omitempty"`
	DropTimestamp   bool             `json:"drop_timestamp,omitempty"`
}

type extraColumn struct {
	Name string `json:"name"`
	Type string `json:"type"`
}

func (r ResourceColumn) MarshalJSON() ([]byte, error) {
	return json.Marshal(map[string]string{"column": r.Column, "attribute": r.Attribute})
}

func (r *ResourceColumn) UnmarshalJSON(data []byte) error {
	var v map[string]string
	if err := json.Unmarshal(data, &v); err != nil {
		return err
	}
	r.Column, r.Attribute = v["column"], v["attribute"]
	return nil
}

func TestWriteGoldenInputs(t *testing.T) {
	if !*updateInputs {
		t.Skip("pass -update-inputs to rewrite golden inputs")
	}
	var cases []goldenCase
	write := func(c goldenCase, data []byte, err error) {
		t.Helper()
		if err != nil {
			t.Fatal(err)
		}
		if c.Input == "" {
			c.Input = c.Name + ".pb"
			if err := os.WriteFile(filepath.Join(goldenDir, c.Input), data, 0o644); err != nil {
				t.Fatal(err)
			}
		}
		cases = append(cases, c)
	}
	logs := func(c goldenCase, l plog.Logs) {
		data, err := (&plog.ProtoMarshaler{}).MarshalLogs(l)
		c.Signal = "logs"
		write(c, data, err)
	}
	traces := func(c goldenCase, tr ptrace.Traces) {
		data, err := (&ptrace.ProtoMarshaler{}).MarshalTraces(tr)
		c.Signal = "traces"
		write(c, data, err)
	}
	metrics := func(c goldenCase, m pmetric.Metrics) {
		data, err := (&pmetric.ProtoMarshaler{}).MarshalMetrics(m)
		c.Signal = "metrics"
		write(c, data, err)
	}
	if err := os.MkdirAll(goldenDir, 0o755); err != nil {
		t.Fatal(err)
	}

	mappings := []ResourceColumn{
		{Column: "resource.deployment.environment", Attribute: "deployment.environment"},
		{Column: "resource.cloud.region", Attribute: "cloud.region"},
	}
	logs(goldenCase{Name: "logs_basic"}, sampleLogs())
	logs(goldenCase{
		Name:            "logs_resource_columns",
		ResourceColumns: mappings,
		ExtraColumns:    []extraColumn{{"customer_note", "utf8"}, {"customer_count", "int64"}},
	}, mappedLogs())
	logs(goldenCase{Name: "logs_legacy_table", DropTimestamp: true}, sampleLogs())
	logs(goldenCase{Name: "logs_empty"}, emptyLogs())
	logs(goldenCase{Name: "logs_too_many_records"}, manyLogs(maxRows+1))
	data, err := proto.Marshal(duplicateMappedKey())
	write(goldenCase{Name: "logs_duplicate_mapped_attribute", Signal: "logs", ResourceColumns: mappings}, data, err)
	traces(goldenCase{Name: "traces_basic"}, sampleTraces())
	traces(goldenCase{Name: "traces_added_columns", ExtraColumns: []extraColumn{{"customer_note", "utf8"}}}, sampleTraces())
	metrics(goldenCase{Name: "metrics_all_families"}, sampleMetrics())
	metrics(goldenCase{Name: "metrics_unspecified_temporality"}, invalidMetric(func(m pmetric.Metric) {
		s := m.SetEmptySum()
		p := s.DataPoints().AppendEmpty()
		p.SetTimestamp(10)
		p.SetIntValue(1)
	}))
	metrics(goldenCase{Name: "metrics_histogram_bucket_mismatch"}, invalidMetric(func(m pmetric.Metric) {
		h := m.SetEmptyHistogram()
		h.SetAggregationTemporality(pmetric.AggregationTemporalityCumulative)
		p := h.DataPoints().AppendEmpty()
		p.SetTimestamp(10)
		p.SetCount(3)
		p.BucketCounts().FromRaw([]uint64{1, 1})
		p.ExplicitBounds().FromRaw([]float64{1})
	}))
	metrics(goldenCase{Name: "metrics_exemplar_without_time"}, invalidMetric(func(m pmetric.Metric) {
		p := m.SetEmptyGauge().DataPoints().AppendEmpty()
		p.SetTimestamp(10)
		p.SetDoubleValue(1)
		p.Exemplars().AppendEmpty().SetDoubleValue(2)
	}))
	// The repository's protoc-encoded fixtures: not what a Collector sends, so they also show
	// what pdata normalizes (see the README).
	for _, signal := range []string{"logs", "traces", "metrics"} {
		write(goldenCase{Name: "official_" + signal, Signal: signal, Input: "../../../fixtures/otel/" + signal + ".pb"}, nil, nil)
	}

	manifest, err := json.MarshalIndent(cases, "", "  ")
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(goldenDir, "cases.json"), append(manifest, '\n'), 0o644); err != nil {
		t.Fatal(err)
	}
}

func fillAttributes(m pcommon.Map) {
	m.PutStr("string", "value")
	m.PutStr("empty", "")
	m.PutInt("int", -42)
	m.PutDouble("double", 1.5)
	m.PutDouble("nan", math.NaN())
	m.PutBool("false", false)
	m.PutEmptyBytes("bytes").FromRaw([]byte{0, 1, 2})
	m.PutEmpty("absent")
	nested := m.PutEmptyMap("map")
	nested.PutStr("inner", "x")
	nested.PutEmptySlice("list").AppendEmpty().SetInt(0)
	list := m.PutEmptySlice("slice")
	list.AppendEmpty().SetStr("a")
	list.AppendEmpty().SetBool(true)
	list.AppendEmpty()
}

func sampleLogs() plog.Logs {
	l := plog.NewLogs()
	r := l.ResourceLogs().AppendEmpty()
	r.SetSchemaUrl("https://opentelemetry.io/schemas/1.30.0")
	r.Resource().Attributes().PutStr("service.name", "checkout")
	r.Resource().Attributes().PutStr("host.name", "h1")
	r.Resource().SetDroppedAttributesCount(2)
	s := r.ScopeLogs().AppendEmpty()
	s.SetSchemaUrl("https://opentelemetry.io/schemas/1.29.0")
	s.Scope().SetName("fixture")
	s.Scope().SetVersion("1")
	s.Scope().Attributes().PutBool("enabled", true)
	s.Scope().SetDroppedAttributesCount(1)

	rec := s.LogRecords().AppendEmpty()
	rec.SetTimestamp(1_700_000_000_000_000_001)
	rec.SetObservedTimestamp(1_700_000_000_000_000_009)
	rec.SetSeverityNumber(plog.SeverityNumberError)
	rec.SetSeverityText("ERROR")
	rec.Body().SetStr("payment failed")
	fillAttributes(rec.Attributes())
	rec.SetDroppedAttributesCount(3)
	rec.SetFlags(plog.DefaultLogRecordFlags.WithIsSampled(true))
	rec.SetTraceID(pcommon.TraceID{1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16})
	rec.SetSpanID(pcommon.SpanID{1, 2, 3, 4, 5, 6, 7, 8})
	rec.SetEventName("payment.failed")

	rec = s.LogRecords().AppendEmpty()
	rec.SetObservedTimestamp(1_700_000_000_000_000_100)
	rec.Body().SetEmptyMap().PutInt("code", 7)
	rec.SetSeverityNumber(plog.SeverityNumberInfo)

	rec = s.LogRecords().AppendEmpty()
	rec.Body().SetInt(5)

	rec = s.LogRecords().AppendEmpty()
	rec.SetTimestamp(math.MaxUint64)
	rec.Body().SetStr("")

	r.ScopeLogs().AppendEmpty().Scope().SetName("no records")

	r = l.ResourceLogs().AppendEmpty()
	r.Resource().Attributes().PutInt("service.name", 7)
	s = r.ScopeLogs().AppendEmpty()
	s.LogRecords().AppendEmpty().SetTimestamp(1_700_000_000_000_000_200)

	r = l.ResourceLogs().AppendEmpty()
	s = r.ScopeLogs().AppendEmpty()
	s.LogRecords().AppendEmpty().Body().SetEmptySlice().AppendEmpty().SetDouble(-0.5)
	return l
}

func mappedLogs() plog.Logs {
	l := plog.NewLogs()
	add := func(fill func(pcommon.Map)) {
		r := l.ResourceLogs().AppendEmpty()
		fill(r.Resource().Attributes())
		s := r.ScopeLogs().AppendEmpty()
		s.LogRecords().AppendEmpty().SetTimestamp(1_700_000_000_000_000_001)
		s.LogRecords().AppendEmpty().SetTimestamp(1_700_000_000_000_000_002)
	}
	add(func(m pcommon.Map) {
		m.PutStr("service.name", "api")
		m.PutStr("deployment.environment", "production")
		m.PutStr("cloud.region", "us-east4")
	})
	add(func(m pcommon.Map) {
		m.PutInt("deployment.environment", 1)
		m.PutStr("cloud.region", "")
	})
	add(func(pcommon.Map) {})
	return l
}

func emptyLogs() plog.Logs {
	l := plog.NewLogs()
	l.ResourceLogs().AppendEmpty().ScopeLogs().AppendEmpty()
	return l
}

func manyLogs(n int) plog.Logs {
	l := plog.NewLogs()
	records := l.ResourceLogs().AppendEmpty().ScopeLogs().AppendEmpty().LogRecords()
	for range n {
		records.AppendEmpty()
	}
	return l
}

// duplicateMappedKey repeats a mapped resource attribute, which pdata's API cannot build.
// LogsData has the wire format of ExportLogsServiceRequest.
func duplicateMappedKey() *logspb.LogsData {
	str := func(v string) *commonpb.AnyValue {
		return &commonpb.AnyValue{Value: &commonpb.AnyValue_StringValue{StringValue: v}}
	}
	return &logspb.LogsData{ResourceLogs: []*logspb.ResourceLogs{{
		Resource: &resourcepb.Resource{Attributes: []*commonpb.KeyValue{
			{Key: "deployment.environment", Value: str("a")},
			{Key: "deployment.environment", Value: str("b")},
		}},
		ScopeLogs: []*logspb.ScopeLogs{{LogRecords: []*logspb.LogRecord{{TimeUnixNano: 1}}}},
	}}}
}

func sampleTraces() ptrace.Traces {
	tr := ptrace.NewTraces()
	r := tr.ResourceSpans().AppendEmpty()
	r.SetSchemaUrl("https://opentelemetry.io/schemas/1.30.0")
	r.Resource().Attributes().PutStr("service.name", "frontend")
	s := r.ScopeSpans().AppendEmpty()
	s.Scope().SetName("tracer")
	s.Scope().SetVersion("2.0")
	s.SetSchemaUrl("https://opentelemetry.io/schemas/1.29.0")

	span := s.Spans().AppendEmpty()
	span.SetTraceID(pcommon.TraceID{0xa, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15})
	span.SetSpanID(pcommon.SpanID{0xb, 1, 2, 3, 4, 5, 6, 7})
	span.SetParentSpanID(pcommon.SpanID{0xc, 1, 2, 3, 4, 5, 6, 7})
	span.TraceState().FromRaw("vendor=value")
	span.SetName("GET /checkout")
	span.SetKind(ptrace.SpanKindServer)
	span.SetStartTimestamp(1_700_000_000_000_000_000)
	span.SetEndTimestamp(1_700_000_000_500_000_000)
	fillAttributes(span.Attributes())
	span.SetDroppedAttributesCount(1)
	span.SetFlags(0x301)
	event := span.Events().AppendEmpty()
	event.SetTimestamp(1_700_000_000_100_000_000)
	event.SetName("exception")
	event.Attributes().PutStr("exception.message", "boom")
	event.SetDroppedAttributesCount(2)
	span.SetDroppedEventsCount(4)
	link := span.Links().AppendEmpty()
	link.SetTraceID(pcommon.TraceID{0xd, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15})
	link.SetSpanID(pcommon.SpanID{0xe, 1, 2, 3, 4, 5, 6, 7})
	link.TraceState().FromRaw("k=v")
	link.Attributes().PutInt("link.index", 0)
	link.SetDroppedAttributesCount(1)
	link.SetFlags(1)
	span.SetDroppedLinksCount(5)
	span.Status().SetCode(ptrace.StatusCodeError)
	span.Status().SetMessage("failed")

	span = s.Spans().AppendEmpty()
	span.SetName("root without times")

	r = tr.ResourceSpans().AppendEmpty()
	r.Resource().Attributes().PutStr("service.name", "a")
	r.Resource().Attributes().PutStr("service.name", "b")
	s = r.ScopeSpans().AppendEmpty()
	span = s.Spans().AppendEmpty()
	span.SetKind(ptrace.SpanKindClient)
	span.SetStartTimestamp(1)
	span.Status().SetCode(ptrace.StatusCodeOk)
	return tr
}

func sampleMetrics() pmetric.Metrics {
	md := pmetric.NewMetrics()
	r := md.ResourceMetrics().AppendEmpty()
	r.SetSchemaUrl("https://opentelemetry.io/schemas/1.30.0")
	r.Resource().Attributes().PutStr("service.name", "worker")
	r.Resource().Attributes().PutStr("host.name", "h1")
	s := r.ScopeMetrics().AppendEmpty()
	s.Scope().SetName("meter")
	s.Scope().Attributes().PutInt("shard", 3)
	s.SetSchemaUrl("https://opentelemetry.io/schemas/1.29.0")
	ms := s.Metrics()

	m := ms.AppendEmpty()
	m.SetName("queue.depth")
	m.SetUnit("{item}")
	m.SetDescription("items waiting")
	m.Metadata().PutStr("source", "sdk")
	g := m.SetEmptyGauge()
	p := g.DataPoints().AppendEmpty()
	p.SetTimestamp(1_700_000_000_000_000_000)
	p.SetIntValue(12)
	fillAttributes(p.Attributes())
	e := p.Exemplars().AppendEmpty()
	e.SetTimestamp(1_700_000_000_000_000_001)
	e.SetIntValue(3)
	e.SetTraceID(pcommon.TraceID{1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1})
	e.SetSpanID(pcommon.SpanID{2, 2, 2, 2, 2, 2, 2, 2})
	e.FilteredAttributes().PutStr("user", "u1")
	p = g.DataPoints().AppendEmpty()
	p.SetTimestamp(1_700_000_000_000_000_010)
	p.SetStartTimestamp(1_700_000_000_000_000_020)
	p.SetDoubleValue(-0.25)
	p.Attributes().PutStr("queue", "b")
	p = g.DataPoints().AppendEmpty()
	p.SetTimestamp(1_700_000_000_000_000_030)
	p.SetFlags(pmetric.DefaultDataPointFlags.WithNoRecordedValue(true))

	m = ms.AppendEmpty()
	m.SetName("requests")
	m.SetUnit("1")
	sum := m.SetEmptySum()
	sum.SetIsMonotonic(true)
	sum.SetAggregationTemporality(pmetric.AggregationTemporalityCumulative)
	p = sum.DataPoints().AppendEmpty()
	p.SetStartTimestamp(1_699_999_999_000_000_000)
	p.SetTimestamp(1_700_000_000_000_000_000)
	p.SetIntValue(0)
	p.Exemplars().AppendEmpty().SetDoubleValue(0.5)
	p.Exemplars().At(0).SetTimestamp(1_700_000_000_000_000_000)

	m = ms.AppendEmpty()
	m.SetName("balance")
	sum = m.SetEmptySum()
	sum.SetAggregationTemporality(pmetric.AggregationTemporalityDelta)
	p = sum.DataPoints().AppendEmpty()
	p.SetTimestamp(1_700_000_000_000_000_000)
	p.SetDoubleValue(math.Inf(1))

	m = ms.AppendEmpty()
	m.SetName("latency")
	m.SetUnit("ms")
	h := m.SetEmptyHistogram()
	h.SetAggregationTemporality(pmetric.AggregationTemporalityDelta)
	hp := h.DataPoints().AppendEmpty()
	hp.SetStartTimestamp(1_699_999_999_000_000_000)
	hp.SetTimestamp(1_700_000_000_000_000_000)
	hp.SetCount(6)
	hp.SetSum(42.5)
	hp.SetMin(0.5)
	hp.SetMax(20)
	hp.BucketCounts().FromRaw([]uint64{1, 2, 3})
	hp.ExplicitBounds().FromRaw([]float64{1, 10})
	hp.Attributes().PutStr("route", "/")
	ex := hp.Exemplars().AppendEmpty()
	ex.SetTimestamp(1_700_000_000_000_000_000)
	ex.SetDoubleValue(4)
	hp = h.DataPoints().AppendEmpty()
	hp.SetTimestamp(1_700_000_000_000_000_001)
	hp.SetSum(0)

	m = ms.AppendEmpty()
	m.SetName("size")
	eh := m.SetEmptyExponentialHistogram()
	eh.SetAggregationTemporality(pmetric.AggregationTemporalityCumulative)
	ep := eh.DataPoints().AppendEmpty()
	ep.SetTimestamp(1_700_000_000_000_000_000)
	ep.SetScale(-2)
	ep.SetZeroCount(1)
	ep.SetZeroThreshold(0.001)
	ep.Positive().SetOffset(-3)
	ep.Positive().BucketCounts().FromRaw([]uint64{1, 0, 300})
	ep.Negative().SetOffset(2)
	ep.Negative().BucketCounts().FromRaw([]uint64{4})
	ep.SetCount(306)
	ep.SetSum(-12)
	ep.SetMin(-50)
	ep.SetMax(1000)
	ep = eh.DataPoints().AppendEmpty()
	ep.SetTimestamp(1_700_000_000_000_000_001)

	m = ms.AppendEmpty()
	m.SetName("rpc.duration")
	sp := m.SetEmptySummary().DataPoints().AppendEmpty()
	sp.SetTimestamp(1_700_000_000_000_000_000)
	sp.SetStartTimestamp(1_699_999_999_000_000_000)
	sp.SetCount(10)
	sp.SetSum(55)
	q := sp.QuantileValues().AppendEmpty()
	q.SetQuantile(0)
	q.SetValue(1)
	q = sp.QuantileValues().AppendEmpty()
	q.SetQuantile(0.99)
	q.SetValue(9)

	r = md.ResourceMetrics().AppendEmpty()
	s = r.ScopeMetrics().AppendEmpty()
	m = s.Metrics().AppendEmpty()
	m.SetName("orphan")
	p = m.SetEmptyGauge().DataPoints().AppendEmpty()
	p.SetTimestamp(5)
	p.SetDoubleValue(math.NaN())
	return md
}

func invalidMetric(fill func(pmetric.Metric)) pmetric.Metrics {
	md := pmetric.NewMetrics()
	m := md.ResourceMetrics().AppendEmpty().ScopeMetrics().AppendEmpty().Metrics().AppendEmpty()
	m.SetName("invalid")
	fill(m)
	return md
}
