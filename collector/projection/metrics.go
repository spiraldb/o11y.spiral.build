package projection

import (
	"math"

	"github.com/apache/arrow-go/v18/arrow"
	"github.com/apache/arrow-go/v18/arrow/array"
	"github.com/apache/arrow-go/v18/arrow/memory"
	"go.opentelemetry.io/collector/pdata/pcommon"
	"go.opentelemetry.io/collector/pdata/pmetric"
)

// MetricFamily discriminates `point_proto`; decode it with the corresponding OTLP type.
type MetricFamily int32

const (
	FamilyGauge MetricFamily = iota
	FamilySum
	FamilyHistogram
	FamilyExponentialHistogram
	FamilySummary
)

// point is one data point of any family, with the accessors the projection needs.
type point struct {
	family      MetricFamily
	number      pmetric.NumberDataPoint
	histogram   pmetric.HistogramDataPoint
	exponential pmetric.ExponentialHistogramDataPoint
	summary     pmetric.SummaryDataPoint
}

func (p point) attributes() pcommon.Map {
	switch p.family {
	case FamilyGauge, FamilySum:
		return p.number.Attributes()
	case FamilyHistogram:
		return p.histogram.Attributes()
	case FamilyExponentialHistogram:
		return p.exponential.Attributes()
	default:
		return p.summary.Attributes()
	}
}

func (p point) times() (start, time uint64) {
	switch p.family {
	case FamilyGauge, FamilySum:
		return uint64(p.number.StartTimestamp()), uint64(p.number.Timestamp())
	case FamilyHistogram:
		return uint64(p.histogram.StartTimestamp()), uint64(p.histogram.Timestamp())
	case FamilyExponentialHistogram:
		return uint64(p.exponential.StartTimestamp()), uint64(p.exponential.Timestamp())
	default:
		return uint64(p.summary.StartTimestamp()), uint64(p.summary.Timestamp())
	}
}

func (p point) flags() uint32 {
	switch p.family {
	case FamilyGauge, FamilySum:
		return uint32(p.number.Flags())
	case FamilyHistogram:
		return uint32(p.histogram.Flags())
	case FamilyExponentialHistogram:
		return uint32(p.exponential.Flags())
	default:
		return uint32(p.summary.Flags())
	}
}

func (p point) encode() []byte {
	switch p.family {
	case FamilyGauge, FamilySum:
		return encodeNumberPoint(p.number)
	case FamilyHistogram:
		return encodeHistogramPoint(p.histogram)
	case FamilyExponentialHistogram:
		return encodeExponentialPoint(p.exponential)
	default:
		return encodeSummaryPoint(p.summary)
	}
}

// count, sum, min and max are the distribution summaries; Number points have none.
func (p point) count() (uint64, bool) {
	switch p.family {
	case FamilyHistogram:
		return p.histogram.Count(), true
	case FamilyExponentialHistogram:
		return p.exponential.Count(), true
	case FamilySummary:
		return p.summary.Count(), true
	default:
		return 0, false
	}
}

func (p point) sum() (float64, bool) {
	switch p.family {
	case FamilyHistogram:
		return p.histogram.Sum(), p.histogram.HasSum()
	case FamilyExponentialHistogram:
		return p.exponential.Sum(), p.exponential.HasSum()
	case FamilySummary:
		return p.summary.Sum(), true
	default:
		return 0, false
	}
}

func (p point) min() (float64, bool) {
	switch p.family {
	case FamilyHistogram:
		return p.histogram.Min(), p.histogram.HasMin()
	case FamilyExponentialHistogram:
		return p.exponential.Min(), p.exponential.HasMin()
	default:
		return 0, false
	}
}

func (p point) max() (float64, bool) {
	switch p.family {
	case FamilyHistogram:
		return p.histogram.Max(), p.histogram.HasMax()
	case FamilyExponentialHistogram:
		return p.exponential.Max(), p.exponential.HasMax()
	default:
		return 0, false
	}
}

func total(values []uint64) (uint64, bool) {
	var sum uint64
	for _, v := range values {
		if sum+v < sum {
			return 0, false
		}
		sum += v
	}
	return sum, true
}

// noRecordedValue is OTLP's DataPointFlags.FLAG_NO_RECORDED_VALUE.
const noRecordedValue = uint32(1)

// validate rejects points the Rust intake rejects. A point flagged as having no recorded value
// is valid whatever its payload, which is never interpreted.
func (p point) validate() error {
	start, time := p.times()
	if time == 0 || (p.family != FamilyGauge && start > time) {
		return ErrInvalid
	}
	if p.flags()&noRecordedValue != 0 {
		return nil
	}
	exemplars := pmetric.NewExemplarSlice()
	switch p.family {
	case FamilyGauge, FamilySum:
		if p.number.ValueType() == pmetric.NumberDataPointValueTypeEmpty {
			return ErrInvalid
		}
		exemplars = p.number.Exemplars()
	case FamilyHistogram:
		counts, bounds := p.histogram.BucketCounts().AsRaw(), p.histogram.ExplicitBounds().AsRaw()
		if len(counts) > 0 {
			sum, ok := total(counts)
			if !ok {
				return ErrInvalid
			}
			if len(counts) != len(bounds)+1 || sum != p.histogram.Count() {
				return ErrInvalid
			}
		} else if len(bounds) > 0 {
			return ErrInvalid
		}
		for i, bound := range bounds {
			if math.IsNaN(bound) || (i > 0 && bounds[i-1] >= bound) {
				return ErrInvalid
			}
		}
		exemplars = p.histogram.Exemplars()
	case FamilyExponentialHistogram:
		positive, ok := total(p.exponential.Positive().BucketCounts().AsRaw())
		if !ok {
			return ErrInvalid
		}
		negative, ok := total(p.exponential.Negative().BucketCounts().AsRaw())
		if !ok {
			return ErrInvalid
		}
		sum, ok := total([]uint64{positive, negative, p.exponential.ZeroCount()})
		threshold := p.exponential.ZeroThreshold()
		if !ok || sum != p.exponential.Count() || math.IsNaN(threshold) || math.IsInf(threshold, 0) || threshold < 0 {
			return ErrInvalid
		}
		exemplars = p.exponential.Exemplars()
	case FamilySummary:
		quantiles := p.summary.QuantileValues()
		for i := range quantiles.Len() {
			q := quantiles.At(i)
			if !(q.Quantile() >= 0 && q.Quantile() <= 1) || q.Value() < 0 {
				return ErrInvalid
			}
			if i > 0 && quantiles.At(i-1).Quantile() >= q.Quantile() {
				return ErrInvalid
			}
		}
	}
	if count, ok := p.count(); ok && count == 0 {
		if sum, ok := p.sum(); ok && sum != 0 {
			return ErrInvalid
		}
	}
	minimum, hasMin := p.min()
	maximum, hasMax := p.max()
	if hasMin && hasMax && (math.IsNaN(minimum) || math.IsNaN(maximum) || minimum > maximum) {
		return ErrInvalid
	}
	for i := range exemplars.Len() {
		e := exemplars.At(i)
		// pdata sends an all-zero trace or span ID as empty, which is valid.
		if e.ValueType() == pmetric.ExemplarValueTypeEmpty || e.Timestamp() == 0 {
			return ErrInvalid
		}
	}
	return nil
}

type metricRow struct {
	resource                    pcommon.Resource
	resourceProto, scopeProto   []byte
	resourceSchema, scopeSchema string
	metric                      pmetric.Metric
	point                       point
	temporality                 int32
	hasTemporality              bool
	series, descriptorKey       []byte
	descriptor, pointProto      []byte
}

func metricPoints(m pmetric.Metric) (MetricFamily, []point, bool) {
	var points []point
	switch m.Type() {
	case pmetric.MetricTypeGauge:
		list := m.Gauge().DataPoints()
		for i := range list.Len() {
			points = append(points, point{family: FamilyGauge, number: list.At(i)})
		}
		return FamilyGauge, points, true
	case pmetric.MetricTypeSum:
		list := m.Sum().DataPoints()
		for i := range list.Len() {
			points = append(points, point{family: FamilySum, number: list.At(i)})
		}
		return FamilySum, points, true
	case pmetric.MetricTypeHistogram:
		list := m.Histogram().DataPoints()
		for i := range list.Len() {
			points = append(points, point{family: FamilyHistogram, histogram: list.At(i)})
		}
		return FamilyHistogram, points, true
	case pmetric.MetricTypeExponentialHistogram:
		list := m.ExponentialHistogram().DataPoints()
		for i := range list.Len() {
			points = append(points, point{family: FamilyExponentialHistogram, exponential: list.At(i)})
		}
		return FamilyExponentialHistogram, points, true
	case pmetric.MetricTypeSummary:
		list := m.Summary().DataPoints()
		for i := range list.Len() {
			points = append(points, point{family: FamilySummary, summary: list.At(i)})
		}
		return FamilySummary, points, true
	default:
		return 0, nil, false
	}
}

func temporality(m pmetric.Metric) (int32, bool) {
	switch m.Type() {
	case pmetric.MetricTypeSum:
		return int32(m.Sum().AggregationTemporality()), true
	case pmetric.MetricTypeHistogram:
		return int32(m.Histogram().AggregationTemporality()), true
	case pmetric.MetricTypeExponentialHistogram:
		return int32(m.ExponentialHistogram().AggregationTemporality()), true
	default:
		return 0, false
	}
}

// Metrics projects one OTLP metrics request into the destination Table's input schema: one
// row per point, with raw duplicates, order and exact numeric types kept. Invalid points
// reject the request. It returns nil for a request with no points.
func Metrics(mem memory.Allocator, metrics pmetric.Metrics, target *arrow.Schema, provenance Provenance, ingestedAt uint64) (arrow.RecordBatch, error) {
	if (&pmetric.ProtoMarshaler{}).MetricsSize(metrics) > maxRequestBytes {
		return nil, ErrInvalid
	}
	var rows []metricRow
	bytes := 0
	resources := metrics.ResourceMetrics()
	for i := range resources.Len() {
		resource := resources.At(i)
		resourceProto := encodeResource(resource.Resource())
		scopes := resource.ScopeMetrics()
		for j := range scopes.Len() {
			scope := scopes.At(j)
			scopeProto := encodeScope(scope.Scope())
			list := scope.Metrics()
			for k := range list.Len() {
				m := list.At(k)
				if m.Name() == "" || len(m.Name()) > 1024 {
					return nil, ErrInvalid
				}
				if err := checkAnnotations(m); err != nil {
					return nil, err
				}
				_, points, ok := metricPoints(m)
				if !ok {
					return nil, ErrInvalid
				}
				temporality, hasTemporality := temporality(m)
				if hasTemporality && temporality != 1 && temporality != 2 {
					return nil, ErrInvalid
				}
				if len(points) > maxRows-len(rows) {
					return nil, ErrInvalid
				}
				descriptor := encodeDescriptor(m)
				descriptorKey, err := descriptorIdentity(m)
				if err != nil {
					return nil, err
				}
				for _, p := range points {
					if err := p.validate(); err != nil {
						return nil, err
					}
					series, err := seriesIdentity(resource.Resource(), scope.Scope(), m, p.attributes())
					if err != nil {
						return nil, err
					}
					native := 0
					switch p.family {
					case FamilyHistogram:
						native = 8 * (p.histogram.BucketCounts().Len() + p.histogram.ExplicitBounds().Len())
					case FamilyExponentialHistogram:
						native = 8 * (p.exponential.Positive().BucketCounts().Len() + p.exponential.Negative().BucketCounts().Len())
					case FamilySummary:
						native = 16 * p.summary.QuantileValues().Len()
					}
					// The encoded point is counted here and kept: it is the point_proto value.
					encoded := p.encode()
					bytes += native + len(encoded) + len(resourceProto) + len(scopeProto) +
						len(resource.SchemaUrl()) + len(scope.SchemaUrl()) + len(descriptor) +
						len(descriptorKey) + len(series) + len(m.Name()) + len(m.Unit()) +
						len(m.Description()) + 256
					if bytes > maxRequestBytes {
						return nil, ErrInvalid
					}
					rows = append(rows, metricRow{
						resource: resource.Resource(), resourceProto: resourceProto, scopeProto: scopeProto,
						resourceSchema: resource.SchemaUrl(), scopeSchema: scope.SchemaUrl(),
						metric: m, point: p, temporality: temporality, hasTemporality: hasTemporality,
						series: series, descriptorKey: descriptorKey, descriptor: descriptor,
						pointProto: encoded,
					})
				}
			}
		}
	}
	if len(rows) == 0 {
		return nil, nil
	}
	return metricsBatch(mem, rows, target, provenance, ingestedAt)
}

func metricsBatch(mem memory.Allocator, rows []metricRow, target *arrow.Schema, provenance Provenance, ingestedAt uint64) (arrow.RecordBatch, error) {
	b := newBatch(mem, MetricsSchema(), len(rows))
	services, names, units, descriptions := b.strings(), b.strings(), b.strings(), b.strings()
	families, temporalities, monotonic := b.int32s(), b.int32s(), b.bools()
	starts, times, ingested, flags := b.uint64s(), b.uint64s(), b.uint64s(), b.uint32s()
	ints, doubles := b.int64s(), b.float64s()
	counts, sums, mins, maxes := b.uint64s(), b.float64s(), b.float64s(), b.float64s()
	seriesKeys, descriptorKeys, pointProtos, descriptorProtos := b.binaries(), b.binaries(), b.binaries(), b.binaries()
	resourceProtos, scopeProtos, resourceSchemas, scopeSchemas := b.binaries(), b.binaries(), b.strings(), b.strings()
	for _, r := range rows {
		name, ok := serviceName(r.resource)
		appendOptionalString(services, name, ok)
		names.Append(r.metric.Name())
		units.Append(r.metric.Unit())
		descriptions.Append(r.metric.Description())
		families.Append(int32(r.point.family))
		appendOptionalInt32(temporalities, r.temporality, r.hasTemporality)
		if r.point.family == FamilySum {
			monotonic.Append(r.metric.Sum().IsMonotonic())
		} else {
			monotonic.AppendNull()
		}
		start, time := r.point.times()
		starts.Append(start)
		times.Append(time)
		ingested.Append(ingestedAt)
		flags.Append(r.point.flags())
		isNumber := r.point.family == FamilyGauge || r.point.family == FamilySum
		switch {
		case isNumber && r.point.number.ValueType() == pmetric.NumberDataPointValueTypeInt:
			ints.Append(r.point.number.IntValue())
			doubles.AppendNull()
		case isNumber && r.point.number.ValueType() == pmetric.NumberDataPointValueTypeDouble:
			ints.AppendNull()
			doubles.Append(r.point.number.DoubleValue())
		default:
			ints.AppendNull()
			doubles.AppendNull()
		}
		count, ok := r.point.count()
		appendOptionalUint64(counts, count, ok)
		sum, ok := r.point.sum()
		appendOptionalFloat(sums, sum, ok)
		minimum, ok := r.point.min()
		appendOptionalFloat(mins, minimum, ok)
		maximum, ok := r.point.max()
		appendOptionalFloat(maxes, maximum, ok)
		seriesKeys.Append(r.series)
		descriptorKeys.Append(r.descriptorKey)
		pointProtos.Append(r.pointProto)
		descriptorProtos.Append(r.descriptor)
		resourceProtos.Append(r.resourceProto)
		scopeProtos.Append(r.scopeProto)
		resourceSchemas.Append(r.resourceSchema)
		scopeSchemas.Append(r.scopeSchema)
	}
	appendProvenance(b, provenance, MetricsSchemaV1, MetricsProcessorV1, len(rows))
	bucketCounts, explicitBounds := b.lists(), b.lists()
	positive, negative := b.lists(), b.lists()
	quantiles, quantileValues := b.lists(), b.lists()
	for _, r := range rows {
		p := r.point
		switch p.family {
		case FamilyHistogram:
			appendUint64List(bucketCounts, p.histogram.BucketCounts().AsRaw())
			appendFloat64List(explicitBounds, p.histogram.ExplicitBounds().AsRaw())
		default:
			bucketCounts.AppendNull()
			explicitBounds.AppendNull()
		}
		if p.family == FamilyExponentialHistogram {
			appendUint64List(positive, p.exponential.Positive().BucketCounts().AsRaw())
			appendUint64List(negative, p.exponential.Negative().BucketCounts().AsRaw())
		} else {
			positive.AppendNull()
			negative.AppendNull()
		}
		if p.family == FamilySummary {
			values := p.summary.QuantileValues()
			qs, vs := make([]float64, values.Len()), make([]float64, values.Len())
			for i := range values.Len() {
				qs[i], vs[i] = values.At(i).Quantile(), values.At(i).Value()
			}
			appendFloat64List(quantiles, qs)
			appendFloat64List(quantileValues, vs)
		} else {
			quantiles.AppendNull()
			quantileValues.AppendNull()
		}
	}
	scales, zeroCounts, zeroThresholds := b.int32s(), b.uint64s(), b.float64s()
	positiveOffsets, negativeOffsets := b.int32s(), b.int32s()
	stamps := b.timestamps()
	for _, r := range rows {
		p := r.point
		if p.family == FamilyExponentialHistogram {
			scales.Append(p.exponential.Scale())
			zeroCounts.Append(p.exponential.ZeroCount())
			zeroThresholds.Append(p.exponential.ZeroThreshold())
			positiveOffsets.Append(p.exponential.Positive().Offset())
			negativeOffsets.Append(p.exponential.Negative().Offset())
		} else {
			scales.AppendNull()
			zeroCounts.AppendNull()
			zeroThresholds.AppendNull()
			positiveOffsets.AppendNull()
			negativeOffsets.AppendNull()
		}
		_, time := p.times()
		appendTimestamp(stamps, time)
	}
	return align(mem, b.finish(), target)
}

func appendUint64List(b *array.ListBuilder, values []uint64) {
	b.Append(true)
	items := b.ValueBuilder().(*array.Uint64Builder)
	items.AppendValues(values, nil)
}

func appendFloat64List(b *array.ListBuilder, values []float64) {
	b.Append(true)
	items := b.ValueBuilder().(*array.Float64Builder)
	items.AppendValues(values, nil)
}
