package main

import (
	"context"
	"crypto/sha256"
	"encoding/binary"
	"errors"
	"math"
	"sort"

	"github.com/prometheus/otlptranslator"
	"github.com/prometheus/prometheus/config"
	"github.com/prometheus/prometheus/model/value"
	converter "github.com/prometheus/prometheus/storage/remote/otlptranslator/prometheusremotewrite"
	"go.opentelemetry.io/collector/pdata/pmetric"
	collectorpb "go.opentelemetry.io/proto/otlp/collector/metrics/v1"
	commonpb "go.opentelemetry.io/proto/otlp/common/v1"
	metricpb "go.opentelemetry.io/proto/otlp/metrics/v1"
	resourcepb "go.opentelemetry.io/proto/otlp/resource/v1"
	"google.golang.org/protobuf/proto"
)

const maxContextBytes = 16 << 20
const noRecordedValue = uint32(1)

type pointGroup struct {
	request *collectorpb.ExportMetricsServiceRequest
	metric  *metricpb.Metric
	times   map[uint64]string
	millis  map[uint64]uint64
}
type inputState struct {
	groups                    map[string]*pointGroup
	descriptor                []byte
	aliases                   map[string]bool
	points, bytes             int
	descriptors, contextBytes int
}

func marshal(message proto.Message) []byte {
	data, _ := proto.MarshalOptions{Deterministic: true}.Marshal(message)
	return data
}

// normalizeAttrs only orders official protobuf map entries; it is not a stored series codec.
// Exact typed protobuf values (including absent/empty values and float bits) remain distinct.
func normalizeAttrs(attrs []*commonpb.KeyValue, depth int) error {
	if depth > 64 || len(attrs) > 128 {
		return inputLimit
	}
	seen := map[string]bool{}
	for _, kv := range attrs {
		if kv == nil || kv.KeyStrindex != 0 || len(kv.ProtoReflect().GetUnknown()) != 0 {
			return invalidInput
		}
		if kv.Key == "" || len(kv.Key) > 1024 || seen[kv.Key] {
			return invalidInput
		}
		seen[kv.Key] = true
		if err := normalizeValue(kv.Value, depth+1); err != nil {
			return err
		}
	}
	sort.Slice(attrs, func(i, j int) bool { return attrs[i].Key < attrs[j].Key })
	return nil
}
func normalizeValue(v *commonpb.AnyValue, depth int) error {
	if depth > 64 {
		return inputLimit
	}
	if v == nil {
		return nil
	}
	if len(v.ProtoReflect().GetUnknown()) != 0 {
		return unsupportedMetric
	}
	switch x := v.Value.(type) {
	case *commonpb.AnyValue_StringValue:
		if len(x.StringValue) > 4096 {
			return inputLimit
		}
	case *commonpb.AnyValue_BytesValue:
		if len(x.BytesValue) > 4096 {
			return inputLimit
		}
	case *commonpb.AnyValue_KvlistValue:
		if x.KvlistValue == nil {
			return invalidInput
		}
		return normalizeAttrs(x.KvlistValue.Values, depth+1)
	case *commonpb.AnyValue_ArrayValue:
		if x.ArrayValue == nil {
			return invalidInput
		}
		if len(x.ArrayValue.Values) > 4096 {
			return inputLimit
		}
		for _, v := range x.ArrayValue.Values {
			if err := normalizeValue(v, depth+1); err != nil {
				return err
			}
		}
	case *commonpb.AnyValue_StringValueStrindex:
		return unsupportedMetric
	}
	return nil
}
func descriptor(metric *metricpb.Metric) (*metricpb.Metric, error) {
	if metric == nil || metric.Name == "" || len(metric.Name) > 1024 || len(metric.Unit) > 1024 {
		return nil, invalidInput
	}
	d := &metricpb.Metric{Name: metric.Name, Unit: metric.Unit}
	switch x := metric.Data.(type) {
	case *metricpb.Metric_Gauge:
		if x.Gauge == nil {
			return nil, invalidInput
		}
		d.Data = &metricpb.Metric_Gauge{Gauge: &metricpb.Gauge{}}
	case *metricpb.Metric_Sum:
		if x.Sum == nil {
			return nil, invalidInput
		}
		if x.Sum.AggregationTemporality != metricpb.AggregationTemporality_AGGREGATION_TEMPORALITY_CUMULATIVE {
			return nil, unsupportedMetric
		}
		d.Data = &metricpb.Metric_Sum{Sum: &metricpb.Sum{IsMonotonic: x.Sum.IsMonotonic, AggregationTemporality: x.Sum.AggregationTemporality}}
	case *metricpb.Metric_Histogram:
		if x.Histogram == nil {
			return nil, invalidInput
		}
		if x.Histogram.AggregationTemporality != metricpb.AggregationTemporality_AGGREGATION_TEMPORALITY_CUMULATIVE {
			return nil, unsupportedMetric
		}
		d.Data = &metricpb.Metric_Histogram{Histogram: &metricpb.Histogram{AggregationTemporality: x.Histogram.AggregationTemporality}}
	default:
		return nil, unsupportedMetric
	}
	return d, nil
}
func aliasesFor(d *metricpb.Metric) (map[string]bool, error) {
	request := &collectorpb.ExportMetricsServiceRequest{ResourceMetrics: []*metricpb.ResourceMetrics{{ScopeMetrics: []*metricpb.ScopeMetrics{{Metrics: []*metricpb.Metric{d}}}}}}
	metrics, err := (&pmetric.ProtoUnmarshaler{}).UnmarshalMetrics(marshal(request))
	if err != nil {
		return nil, invalidInput
	}
	metric := metrics.ResourceMetrics().At(0).ScopeMetrics().At(0).Metrics().At(0)
	namer := otlptranslator.NewMetricNamer("", otlptranslator.UnderscoreEscapingWithSuffixes)
	name, err := namer.Build(converter.TranslatorMetricFromOtelMetric(metric))
	if err != nil {
		return nil, conversionFailed
	}
	aliases := map[string]bool{name: true}
	if d.GetHistogram() != nil {
		aliases = map[string]bool{name + "_bucket": true, name + "_sum": true, name + "_count": true}
	}
	return aliases, nil
}
func convert(ctx context.Context, data []byte, name string) (*memoryStore, map[string]bool, error) {
	request := &collectorpb.ExportMetricsServiceRequest{}
	if proto.Unmarshal(data, request) != nil {
		return nil, nil, invalidInput
	}
	return convertRequest(ctx, request, name)
}
func convertRequest(ctx context.Context, request *collectorpb.ExportMetricsServiceRequest, name string) (*memoryStore, map[string]bool, error) {
	state := inputState{groups: map[string]*pointGroup{}}
	for _, resource := range request.ResourceMetrics {
		if resource == nil {
			return nil, nil, invalidInput
		}
		if resource.Resource != nil {
			if err := normalizeAttrs(resource.Resource.Attributes, 0); err != nil {
				return nil, nil, err
			}
		}
		for _, scope := range resource.ScopeMetrics {
			if scope == nil {
				return nil, nil, invalidInput
			}
			if scope.Scope != nil {
				if err := normalizeAttrs(scope.Scope.Attributes, 0); err != nil {
					return nil, nil, err
				}
			}
			contextBytes := proto.Size(resource.Resource) + proto.Size(scope.Scope) + len(resource.SchemaUrl) + len(scope.SchemaUrl)
			for _, metric := range scope.Metrics {
				if err := contextFailure(ctx); err != nil {
					return nil, nil, err
				}
				if metric == nil || metric.Name != name {
					return nil, nil, unsupportedMetric
				}
				d, err := descriptor(metric)
				if err != nil {
					return nil, nil, err
				}
				state.descriptors++
				if state.descriptors > maxPoints || contextBytes+proto.Size(d) > maxContextBytes-state.bytes {
					return nil, nil, inputLimit
				}
				state.contextBytes = contextBytes
				state.bytes += contextBytes + proto.Size(d)
				encoded := marshal(d)
				if state.descriptor == nil {
					state.descriptor = encoded
					state.aliases, err = aliasesFor(d)
					if err != nil {
						return nil, nil, err
					}
				} else if string(encoded) != string(state.descriptor) {
					return nil, nil, ambiguousSeries
				}
				// Canonical query equality ignores description, dropped counts and resource schema URLs.
				r := &resourcepb.Resource{}
				if resource.Resource != nil {
					r.Attributes = resource.Resource.Attributes
				}
				s := &commonpb.InstrumentationScope{}
				if scope.Scope != nil {
					s.Name = scope.Scope.Name
					s.Version = scope.Scope.Version
					s.Attributes = scope.Scope.Attributes
				}
				// Scope schema URL is a label under this frozen official translation policy.
				base := [][]byte{encoded, marshal(r), marshal(s), []byte(scope.SchemaUrl)}
				switch x := metric.Data.(type) {
				case *metricpb.Metric_Gauge:
					for _, p := range x.Gauge.DataPoints {
						if err := state.number(ctx, resource, scope, d, base, p, true); err != nil {
							return nil, nil, err
						}
					}
				case *metricpb.Metric_Sum:
					for _, p := range x.Sum.DataPoints {
						if err := state.number(ctx, resource, scope, d, base, p, false); err != nil {
							return nil, nil, err
						}
					}
				case *metricpb.Metric_Histogram:
					for _, p := range x.Histogram.DataPoints {
						if err := state.histogram(ctx, resource, scope, d, base, p); err != nil {
							return nil, nil, err
						}
					}
				}
			}
		}
	}
	if state.descriptor == nil {
		return nil, nil, missingDescriptor
	}
	store := &memoryStore{series: map[string]*series{}}
	settings := converter.Settings{AddMetricSuffixes: true, DisableTargetInfo: true, PromoteScopeMetadata: true, PromoteResourceAttributes: converter.NewPromoteResourceAttributes(config.OTLPConfig{PromoteAllResourceAttributes: true}), LookbackDelta: lookback}
	// Sort fingerprints for deterministic conversion order; storage iterators independently sort time.
	keys := make([]string, 0, len(state.groups))
	for key := range state.groups {
		keys = append(keys, key)
	}
	sort.Strings(keys)
	for _, key := range keys {
		if err := contextFailure(ctx); err != nil {
			return nil, nil, err
		}
		store.currentSource = key
		md, err := (&pmetric.ProtoUnmarshaler{}).UnmarshalMetrics(marshal(state.groups[key].request))
		if err != nil {
			return nil, nil, invalidInput
		}
		c := converter.NewPrometheusConverter(store)
		warnings, err := c.FromMetrics(ctx, md, settings)
		if err != nil {
			if contextFailure(ctx) != nil {
				return nil, nil, deadlineExceeded
			}
			var f failure
			if errors.As(err, &f) {
				return nil, nil, f
			}
			return nil, nil, conversionFailed
		}
		// Conversion warnings can mean dropped metrics or merged label names. Never ignore them.
		if len(warnings) > 0 {
			return nil, nil, conversionFailed
		}
		if err = store.Commit(); err != nil {
			return nil, nil, conversionFailed
		}
	}
	if err := store.finish(); err != nil {
		return nil, nil, err
	}
	return store, state.aliases, nil
}
func validTime(start, end uint64, gauge bool) bool {
	return end > 0 && end <= math.MaxInt64 && (gauge || (start <= math.MaxInt64 && start <= end))
}
func (s *inputState) number(ctx context.Context, r *metricpb.ResourceMetrics, scope *metricpb.ScopeMetrics, d *metricpb.Metric, base [][]byte, p *metricpb.NumberDataPoint, gauge bool) error {
	if p == nil || !validTime(p.StartTimeUnixNano, p.TimeUnixNano, gauge) {
		return invalidInput
	}
	if err := normalizeAttrs(p.Attributes, 0); err != nil {
		return err
	}
	payload := proto.Clone(p).(*metricpb.NumberDataPoint)
	payload.Attributes = nil
	payload.Exemplars = nil
	if gauge {
		payload.StartTimeUnixNano = 0
	}
	if p.Flags&noRecordedValue != 0 {
		payload.Value = nil
		payload.Flags = noRecordedValue
	} else if p.Value == nil {
		return invalidInput
	} else if v, ok := p.Value.(*metricpb.NumberDataPoint_AsDouble); ok && math.Float64bits(v.AsDouble) == value.StaleNaN {
		return unsupportedMetric
	}
	group, duplicate, err := s.accept(ctx, r, scope, d, base, p.Attributes, p.TimeUnixNano, marshal(payload))
	if err != nil || duplicate {
		return err
	}
	// Exemplars are not part of evaluation or measurement equality. Do not send ignored gauge
	// starts/stale payloads to the translator's start-timestamp or exemplar paths.
	normalized := proto.Clone(payload).(*metricpb.NumberDataPoint)
	normalized.Attributes = p.Attributes
	if gauge {
		group.metric.GetGauge().DataPoints = append(group.metric.GetGauge().DataPoints, normalized)
	} else {
		group.metric.GetSum().DataPoints = append(group.metric.GetSum().DataPoints, normalized)
	}
	return nil
}
func (s *inputState) histogram(ctx context.Context, r *metricpb.ResourceMetrics, scope *metricpb.ScopeMetrics, d *metricpb.Metric, base [][]byte, p *metricpb.HistogramDataPoint) error {
	if p == nil || !validTime(p.StartTimeUnixNano, p.TimeUnixNano, false) {
		return invalidInput
	}
	if err := normalizeAttrs(p.Attributes, 0); err != nil {
		return err
	}
	if len(p.BucketCounts) > 4096 || len(p.ExplicitBounds) > 4096 {
		return inputLimit
	}
	payload := proto.Clone(p).(*metricpb.HistogramDataPoint)
	payload.Attributes = nil
	payload.Exemplars = nil
	if p.Flags&noRecordedValue != 0 {
		payload.Count = 0
		payload.Sum = nil
		payload.Min = nil
		payload.Max = nil
		payload.BucketCounts = nil
		payload.ExplicitBounds = nil
		payload.Flags = noRecordedValue
	} else {
		if len(p.BucketCounts) == 0 {
			if len(p.ExplicitBounds) != 0 {
				return invalidInput
			}
		} else if len(p.BucketCounts) != len(p.ExplicitBounds)+1 {
			return invalidInput
		}
		var total uint64
		for _, count := range p.BucketCounts {
			if count > math.MaxUint64-total {
				return invalidInput
			}
			total += count
		}
		if len(p.BucketCounts) > 0 && total != p.Count {
			return invalidInput
		}
		for i, bound := range p.ExplicitBounds {
			if math.IsNaN(bound) || math.IsInf(bound, 0) || (i > 0 && bound <= p.ExplicitBounds[i-1]) {
				return invalidInput
			}
		}
		if p.Count == 0 && p.Sum != nil && *p.Sum != 0 {
			return invalidInput
		}
		if p.Sum != nil && math.Float64bits(*p.Sum) == value.StaleNaN {
			return unsupportedMetric
		}
	}
	group, duplicate, err := s.accept(ctx, r, scope, d, base, p.Attributes, p.TimeUnixNano, marshal(payload))
	if err != nil || duplicate {
		return err
	}
	normalized := proto.Clone(payload).(*metricpb.HistogramDataPoint)
	normalized.Attributes = p.Attributes
	group.metric.GetHistogram().DataPoints = append(group.metric.GetHistogram().DataPoints, normalized)
	return nil
}
func (s *inputState) accept(ctx context.Context, r *metricpb.ResourceMetrics, scope *metricpb.ScopeMetrics, d *metricpb.Metric, base [][]byte, attrs []*commonpb.KeyValue, t uint64, payload []byte) (*pointGroup, bool, error) {
	if err := contextFailure(ctx); err != nil {
		return nil, false, err
	}
	s.points++
	if s.points > maxPoints {
		return nil, false, inputLimit
	}
	attrsBytes := marshal(&commonpb.KeyValueList{Values: attrs})
	cost := len(attrsBytes) + len(payload) + s.contextBytes
	for _, part := range base {
		cost += len(part)
	}
	if cost > maxContextBytes-s.bytes {
		return nil, false, inputLimit
	}
	s.bytes += cost
	hash := sha256.New()
	var size [8]byte
	for _, part := range append(base, attrsBytes) {
		binary.BigEndian.PutUint64(size[:], uint64(len(part)))
		hash.Write(size[:])
		hash.Write(part)
	}
	key := string(hash.Sum(nil))
	group := s.groups[key]
	if group == nil {
		if len(s.groups) >= maxSeries {
			return nil, false, inputLimit
		}
		metric := proto.Clone(d).(*metricpb.Metric)
		resource := &metricpb.ResourceMetrics{SchemaUrl: r.SchemaUrl}
		if r.Resource != nil {
			resource.Resource = proto.Clone(r.Resource).(*resourcepb.Resource)
		}
		scoped := &metricpb.ScopeMetrics{SchemaUrl: scope.SchemaUrl, Metrics: []*metricpb.Metric{metric}}
		if scope.Scope != nil {
			scoped.Scope = proto.Clone(scope.Scope).(*commonpb.InstrumentationScope)
		}
		resource.ScopeMetrics = []*metricpb.ScopeMetrics{scoped}
		group = &pointGroup{request: &collectorpb.ExportMetricsServiceRequest{ResourceMetrics: []*metricpb.ResourceMetrics{resource}}, metric: metric, times: map[uint64]string{}, millis: map[uint64]uint64{}}
		s.groups[key] = group
	}
	if previous, ok := group.times[t]; ok {
		if previous != string(payload) {
			return nil, false, conflictingDuplicate
		}
		return group, true, nil
	}
	ms := t / 1000000
	if previous, ok := group.millis[ms]; ok && previous != t {
		return nil, false, timestampCollision
	}
	group.times[t] = string(payload)
	group.millis[ms] = t
	return group, false, nil
}
