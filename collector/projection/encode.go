package projection

import (
	"math"

	"go.opentelemetry.io/collector/pdata/pcommon"
	"go.opentelemetry.io/collector/pdata/plog"
	"go.opentelemetry.io/collector/pdata/pmetric"
	"go.opentelemetry.io/collector/pdata/ptrace"
	"google.golang.org/protobuf/encoding/protowire"
)

// The *_proto columns hold each record, span, point, Resource and scope as the Rust intake
// stores them: a prost re-encoding of what a stock Collector sent. That fixes two rules this
// encoder follows. Fields appear in ascending tag order, with a oneof at its lowest tag, as
// prost-derive sorts them. A field is present when pdata's marshaler emits it, because the
// Collector's bytes are what prost decoded: pdata always emits Resource, scope, a log body,
// a key's value, a span status and both exponential bucket sets, so they are never absent here.
//
// pdata exposes no Resource entity references or string-table indexes, so neither is encoded.

func appendFixed64(b []byte, n protowire.Number, v uint64) []byte {
	if v == 0 {
		return b
	}
	b = protowire.AppendTag(b, n, protowire.Fixed64Type)
	return protowire.AppendFixed64(b, v)
}

func appendFixed32(b []byte, n protowire.Number, v uint32) []byte {
	if v == 0 {
		return b
	}
	b = protowire.AppendTag(b, n, protowire.Fixed32Type)
	return protowire.AppendFixed32(b, v)
}

func appendVarint(b []byte, n protowire.Number, v uint64) []byte {
	if v == 0 {
		return b
	}
	b = protowire.AppendTag(b, n, protowire.VarintType)
	return protowire.AppendVarint(b, v)
}

// appendEnum encodes an int32 enumeration as protobuf does: negative values sign-extend.
func appendEnum(b []byte, n protowire.Number, v int32) []byte {
	return appendVarint(b, n, uint64(int64(v)))
}

func appendDouble(b []byte, n protowire.Number, v float64) []byte {
	return appendFixed64(b, n, math.Float64bits(v))
}

// appendOptionalDouble encodes a proto3 `optional double`, present even when zero.
func appendOptionalDouble(b []byte, n protowire.Number, v float64, present bool) []byte {
	if !present {
		return b
	}
	b = protowire.AppendTag(b, n, protowire.Fixed64Type)
	return protowire.AppendFixed64(b, math.Float64bits(v))
}

func appendString(b []byte, n protowire.Number, v string) []byte {
	if v == "" {
		return b
	}
	b = protowire.AppendTag(b, n, protowire.BytesType)
	return protowire.AppendString(b, v)
}

func appendBytes(b []byte, n protowire.Number, v []byte) []byte {
	if len(v) == 0 {
		return b
	}
	b = protowire.AppendTag(b, n, protowire.BytesType)
	return protowire.AppendBytes(b, v)
}

// appendMessage always emits the field, as prost does for a present submessage.
func appendMessage(b []byte, n protowire.Number, encode func([]byte) []byte) []byte {
	b = protowire.AppendTag(b, n, protowire.BytesType)
	start := len(b)
	b = encode(b)
	body := append([]byte(nil), b[start:]...)
	return protowire.AppendBytes(b[:start], body)
}

func appendPackedFixed64(b []byte, n protowire.Number, values []uint64) []byte {
	if len(values) == 0 {
		return b
	}
	b = protowire.AppendTag(b, n, protowire.BytesType)
	b = protowire.AppendVarint(b, uint64(8*len(values)))
	for _, v := range values {
		b = protowire.AppendFixed64(b, v)
	}
	return b
}

func appendPackedDouble(b []byte, n protowire.Number, values []float64) []byte {
	if len(values) == 0 {
		return b
	}
	b = protowire.AppendTag(b, n, protowire.BytesType)
	b = protowire.AppendVarint(b, uint64(8*len(values)))
	for _, v := range values {
		b = protowire.AppendFixed64(b, math.Float64bits(v))
	}
	return b
}

func appendPackedVarint(b []byte, n protowire.Number, values []uint64) []byte {
	if len(values) == 0 {
		return b
	}
	size := 0
	for _, v := range values {
		size += protowire.SizeVarint(v)
	}
	b = protowire.AppendTag(b, n, protowire.BytesType)
	b = protowire.AppendVarint(b, uint64(size))
	for _, v := range values {
		b = protowire.AppendVarint(b, v)
	}
	return b
}

func encodeAnyValue(b []byte, v pcommon.Value) []byte {
	switch v.Type() {
	case pcommon.ValueTypeStr:
		b = protowire.AppendTag(b, 1, protowire.BytesType)
		b = protowire.AppendString(b, v.Str())
	case pcommon.ValueTypeBool:
		b = protowire.AppendTag(b, 2, protowire.VarintType)
		b = protowire.AppendVarint(b, protowire.EncodeBool(v.Bool()))
	case pcommon.ValueTypeInt:
		b = protowire.AppendTag(b, 3, protowire.VarintType)
		b = protowire.AppendVarint(b, uint64(v.Int()))
	case pcommon.ValueTypeDouble:
		b = protowire.AppendTag(b, 4, protowire.Fixed64Type)
		b = protowire.AppendFixed64(b, math.Float64bits(v.Double()))
	case pcommon.ValueTypeSlice:
		values := v.Slice()
		b = appendMessage(b, 5, func(b []byte) []byte {
			for i := range values.Len() {
				b = appendMessage(b, 1, func(b []byte) []byte { return encodeAnyValue(b, values.At(i)) })
			}
			return b
		})
	case pcommon.ValueTypeMap:
		values := v.Map()
		b = appendMessage(b, 6, func(b []byte) []byte { return appendAttributes(b, 1, values) })
	case pcommon.ValueTypeBytes:
		b = protowire.AppendTag(b, 7, protowire.BytesType)
		b = protowire.AppendBytes(b, v.Bytes().AsRaw())
	case pcommon.ValueTypeEmpty:
	}
	return b
}

// appendAttributes encodes every entry in received order, duplicates included.
func appendAttributes(b []byte, n protowire.Number, attributes pcommon.Map) []byte {
	attributes.Range(func(key string, value pcommon.Value) bool {
		b = appendMessage(b, n, func(b []byte) []byte {
			b = appendString(b, 1, key)
			return appendMessage(b, 2, func(b []byte) []byte { return encodeAnyValue(b, value) })
		})
		return true
	})
	return b
}

func encodeResource(r pcommon.Resource) []byte {
	b := appendAttributes(nil, 1, r.Attributes())
	return appendVarint(b, 2, uint64(r.DroppedAttributesCount()))
}

func encodeScope(s pcommon.InstrumentationScope) []byte {
	b := appendString(nil, 1, s.Name())
	b = appendString(b, 2, s.Version())
	b = appendAttributes(b, 3, s.Attributes())
	return appendVarint(b, 4, uint64(s.DroppedAttributesCount()))
}

func traceID(id pcommon.TraceID) []byte {
	if id.IsEmpty() {
		return nil
	}
	return id[:]
}

func spanID(id pcommon.SpanID) []byte {
	if id.IsEmpty() {
		return nil
	}
	return id[:]
}

func encodeLogRecord(r plog.LogRecord) []byte {
	b := appendFixed64(nil, 1, uint64(r.Timestamp()))
	b = appendEnum(b, 2, int32(r.SeverityNumber()))
	b = appendString(b, 3, r.SeverityText())
	b = appendMessage(b, 5, func(b []byte) []byte { return encodeAnyValue(b, r.Body()) })
	b = appendAttributes(b, 6, r.Attributes())
	b = appendVarint(b, 7, uint64(r.DroppedAttributesCount()))
	b = appendFixed32(b, 8, uint32(r.Flags()))
	b = appendBytes(b, 9, traceID(r.TraceID()))
	b = appendBytes(b, 10, spanID(r.SpanID()))
	b = appendFixed64(b, 11, uint64(r.ObservedTimestamp()))
	return appendString(b, 12, r.EventName())
}

func encodeSpan(s ptrace.Span) []byte {
	b := appendBytes(nil, 1, traceID(s.TraceID()))
	b = appendBytes(b, 2, spanID(s.SpanID()))
	b = appendString(b, 3, s.TraceState().AsRaw())
	b = appendBytes(b, 4, spanID(s.ParentSpanID()))
	b = appendString(b, 5, s.Name())
	b = appendEnum(b, 6, int32(s.Kind()))
	b = appendFixed64(b, 7, uint64(s.StartTimestamp()))
	b = appendFixed64(b, 8, uint64(s.EndTimestamp()))
	b = appendAttributes(b, 9, s.Attributes())
	b = appendVarint(b, 10, uint64(s.DroppedAttributesCount()))
	events := s.Events()
	for i := range events.Len() {
		event := events.At(i)
		b = appendMessage(b, 11, func(b []byte) []byte {
			b = appendFixed64(b, 1, uint64(event.Timestamp()))
			b = appendString(b, 2, event.Name())
			b = appendAttributes(b, 3, event.Attributes())
			return appendVarint(b, 4, uint64(event.DroppedAttributesCount()))
		})
	}
	b = appendVarint(b, 12, uint64(s.DroppedEventsCount()))
	links := s.Links()
	for i := range links.Len() {
		link := links.At(i)
		b = appendMessage(b, 13, func(b []byte) []byte {
			b = appendBytes(b, 1, traceID(link.TraceID()))
			b = appendBytes(b, 2, spanID(link.SpanID()))
			b = appendString(b, 3, link.TraceState().AsRaw())
			b = appendAttributes(b, 4, link.Attributes())
			b = appendVarint(b, 5, uint64(link.DroppedAttributesCount()))
			return appendFixed32(b, 6, link.Flags())
		})
	}
	b = appendVarint(b, 14, uint64(s.DroppedLinksCount()))
	status := s.Status()
	b = appendMessage(b, 15, func(b []byte) []byte {
		b = appendString(b, 2, status.Message())
		return appendEnum(b, 3, int32(status.Code()))
	})
	return appendFixed32(b, 16, s.Flags())
}

func appendExemplars(b []byte, n protowire.Number, exemplars pmetric.ExemplarSlice) []byte {
	for i := range exemplars.Len() {
		e := exemplars.At(i)
		b = appendMessage(b, n, func(b []byte) []byte {
			b = appendFixed64(b, 2, uint64(e.Timestamp()))
			switch e.ValueType() {
			case pmetric.ExemplarValueTypeDouble:
				b = protowire.AppendTag(b, 3, protowire.Fixed64Type)
				b = protowire.AppendFixed64(b, math.Float64bits(e.DoubleValue()))
			case pmetric.ExemplarValueTypeInt:
				b = protowire.AppendTag(b, 6, protowire.Fixed64Type)
				b = protowire.AppendFixed64(b, uint64(e.IntValue()))
			case pmetric.ExemplarValueTypeEmpty:
			}
			b = appendBytes(b, 4, spanID(e.SpanID()))
			b = appendBytes(b, 5, traceID(e.TraceID()))
			return appendAttributes(b, 7, e.FilteredAttributes())
		})
	}
	return b
}

func encodeNumberPoint(p pmetric.NumberDataPoint) []byte {
	b := appendFixed64(nil, 2, uint64(p.StartTimestamp()))
	b = appendFixed64(b, 3, uint64(p.Timestamp()))
	switch p.ValueType() {
	case pmetric.NumberDataPointValueTypeDouble:
		b = protowire.AppendTag(b, 4, protowire.Fixed64Type)
		b = protowire.AppendFixed64(b, math.Float64bits(p.DoubleValue()))
	case pmetric.NumberDataPointValueTypeInt:
		b = protowire.AppendTag(b, 6, protowire.Fixed64Type)
		b = protowire.AppendFixed64(b, uint64(p.IntValue()))
	case pmetric.NumberDataPointValueTypeEmpty:
	}
	b = appendExemplars(b, 5, p.Exemplars())
	b = appendAttributes(b, 7, p.Attributes())
	return appendVarint(b, 8, uint64(p.Flags()))
}

func encodeHistogramPoint(p pmetric.HistogramDataPoint) []byte {
	b := appendFixed64(nil, 2, uint64(p.StartTimestamp()))
	b = appendFixed64(b, 3, uint64(p.Timestamp()))
	b = appendFixed64(b, 4, p.Count())
	b = appendOptionalDouble(b, 5, p.Sum(), p.HasSum())
	b = appendPackedFixed64(b, 6, p.BucketCounts().AsRaw())
	b = appendPackedDouble(b, 7, p.ExplicitBounds().AsRaw())
	b = appendExemplars(b, 8, p.Exemplars())
	b = appendAttributes(b, 9, p.Attributes())
	b = appendVarint(b, 10, uint64(p.Flags()))
	b = appendOptionalDouble(b, 11, p.Min(), p.HasMin())
	return appendOptionalDouble(b, 12, p.Max(), p.HasMax())
}

func encodeBuckets(b []byte, buckets pmetric.ExponentialHistogramDataPointBuckets) []byte {
	b = appendVarint(b, 1, protowire.EncodeZigZag(int64(buckets.Offset())))
	return appendPackedVarint(b, 2, buckets.BucketCounts().AsRaw())
}

func encodeExponentialPoint(p pmetric.ExponentialHistogramDataPoint) []byte {
	b := appendAttributes(nil, 1, p.Attributes())
	b = appendFixed64(b, 2, uint64(p.StartTimestamp()))
	b = appendFixed64(b, 3, uint64(p.Timestamp()))
	b = appendFixed64(b, 4, p.Count())
	b = appendOptionalDouble(b, 5, p.Sum(), p.HasSum())
	b = appendVarint(b, 6, protowire.EncodeZigZag(int64(p.Scale())))
	b = appendFixed64(b, 7, p.ZeroCount())
	b = appendMessage(b, 8, func(b []byte) []byte { return encodeBuckets(b, p.Positive()) })
	b = appendMessage(b, 9, func(b []byte) []byte { return encodeBuckets(b, p.Negative()) })
	b = appendVarint(b, 10, uint64(p.Flags()))
	b = appendExemplars(b, 11, p.Exemplars())
	b = appendOptionalDouble(b, 12, p.Min(), p.HasMin())
	b = appendOptionalDouble(b, 13, p.Max(), p.HasMax())
	return appendDouble(b, 14, p.ZeroThreshold())
}

func encodeSummaryPoint(p pmetric.SummaryDataPoint) []byte {
	b := appendFixed64(nil, 2, uint64(p.StartTimestamp()))
	b = appendFixed64(b, 3, uint64(p.Timestamp()))
	b = appendFixed64(b, 4, p.Count())
	b = appendDouble(b, 5, p.Sum())
	quantiles := p.QuantileValues()
	for i := range quantiles.Len() {
		q := quantiles.At(i)
		b = appendMessage(b, 6, func(b []byte) []byte {
			b = appendDouble(b, 1, q.Quantile())
			return appendDouble(b, 2, q.Value())
		})
	}
	b = appendAttributes(b, 7, p.Attributes())
	return appendVarint(b, 8, uint64(p.Flags()))
}

// encodeDescriptor is the Rust intake's `metric_descriptor_proto`: the Metric without data
// points, keeping only its family and the family's temporality and monotonicity.
func encodeDescriptor(m pmetric.Metric) []byte {
	b := appendString(nil, 1, m.Name())
	b = appendString(b, 2, m.Description())
	b = appendString(b, 3, m.Unit())
	switch m.Type() {
	case pmetric.MetricTypeGauge:
		b = appendMessage(b, 5, func(b []byte) []byte { return b })
	case pmetric.MetricTypeSum:
		b = appendMessage(b, 7, func(b []byte) []byte {
			b = appendEnum(b, 2, int32(m.Sum().AggregationTemporality()))
			return appendVarint(b, 3, protowire.EncodeBool(m.Sum().IsMonotonic()))
		})
	case pmetric.MetricTypeHistogram:
		b = appendMessage(b, 9, func(b []byte) []byte {
			return appendEnum(b, 2, int32(m.Histogram().AggregationTemporality()))
		})
	case pmetric.MetricTypeExponentialHistogram:
		b = appendMessage(b, 10, func(b []byte) []byte {
			return appendEnum(b, 2, int32(m.ExponentialHistogram().AggregationTemporality()))
		})
	case pmetric.MetricTypeSummary:
		b = appendMessage(b, 11, func(b []byte) []byte { return b })
	case pmetric.MetricTypeEmpty:
	}
	return appendAttributes(b, 12, m.Metadata())
}
