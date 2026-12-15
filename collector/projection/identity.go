package projection

import (
	"encoding/binary"
	"math"
	"sort"

	"go.opentelemetry.io/collector/pdata/pcommon"
	"go.opentelemetry.io/collector/pdata/pmetric"
)

// The canonical metric identity keys stored in `series_key` and `descriptor_key`. They are the
// Rust intake's `o11y/otel-series/v1` encoding, which readers decode back into tags.

const maxIdentityDepth = 64

func appendLengthPrefixed(out []byte, v []byte) []byte {
	out = binary.BigEndian.AppendUint64(out, uint64(len(v)))
	return append(out, v...)
}

type keyValue struct {
	key   string
	value pcommon.Value
}

func appendIdentityAttributes(out []byte, attributes pcommon.Map, depth int) ([]byte, error) {
	if depth > maxIdentityDepth {
		return nil, ErrInvalid
	}
	ordered := make([]keyValue, 0, attributes.Len())
	attributes.Range(func(k string, v pcommon.Value) bool {
		ordered = append(ordered, keyValue{k, v})
		return true
	})
	sort.SliceStable(ordered, func(i, j int) bool { return ordered[i].key < ordered[j].key })
	for i := 1; i < len(ordered); i++ {
		if ordered[i-1].key == ordered[i].key {
			return nil, ErrInvalid
		}
	}
	out = binary.BigEndian.AppendUint64(out, uint64(len(ordered)))
	for _, kv := range ordered {
		out = appendLengthPrefixed(out, []byte(kv.key))
		var err error
		if out, err = appendIdentityValue(out, kv.value, depth+1); err != nil {
			return nil, err
		}
	}
	return out, nil
}

// appendIdentityValue encodes a present AnyValue. pdata cannot represent an absent one, which
// matches what Rust decodes from a Collector's bytes: pdata always emits a key's value.
func appendIdentityValue(out []byte, v pcommon.Value, depth int) ([]byte, error) {
	if depth > maxIdentityDepth {
		return nil, ErrInvalid
	}
	switch v.Type() {
	case pcommon.ValueTypeEmpty:
		out = append(out, 1)
	case pcommon.ValueTypeStr:
		out = append(out, 2)
		out = appendLengthPrefixed(out, []byte(v.Str()))
	case pcommon.ValueTypeBool:
		b := byte(0)
		if v.Bool() {
			b = 1
		}
		out = append(out, 3, b)
	case pcommon.ValueTypeInt:
		out = append(out, 4)
		out = binary.BigEndian.AppendUint64(out, uint64(v.Int()))
	case pcommon.ValueTypeDouble:
		out = append(out, 5)
		out = binary.BigEndian.AppendUint64(out, math.Float64bits(v.Double()))
	case pcommon.ValueTypeBytes:
		out = append(out, 6)
		out = appendLengthPrefixed(out, v.Bytes().AsRaw())
	case pcommon.ValueTypeSlice:
		values := v.Slice()
		out = append(out, 7)
		out = binary.BigEndian.AppendUint64(out, uint64(values.Len()))
		for i := range values.Len() {
			var err error
			if out, err = appendIdentityValue(out, values.At(i), depth+1); err != nil {
				return nil, err
			}
		}
	case pcommon.ValueTypeMap:
		out = append(out, 8)
		return appendIdentityAttributes(out, v.Map(), depth+1)
	default:
		return nil, ErrInvalid
	}
	return out, nil
}

func appendDescriptorIdentity(out []byte, m pmetric.Metric) ([]byte, error) {
	out = appendLengthPrefixed(out, []byte(m.Unit()))
	switch m.Type() {
	case pmetric.MetricTypeGauge:
		out = append(out, 0)
	case pmetric.MetricTypeSum:
		monotonic := byte(0)
		if m.Sum().IsMonotonic() {
			monotonic = 1
		}
		out = append(out, 1, monotonic)
		out = binary.BigEndian.AppendUint32(out, uint32(m.Sum().AggregationTemporality()))
	case pmetric.MetricTypeHistogram:
		out = append(out, 2)
		out = binary.BigEndian.AppendUint32(out, uint32(m.Histogram().AggregationTemporality()))
	case pmetric.MetricTypeExponentialHistogram:
		out = append(out, 3)
		out = binary.BigEndian.AppendUint32(out, uint32(m.ExponentialHistogram().AggregationTemporality()))
	case pmetric.MetricTypeSummary:
		out = append(out, 4)
	default:
		return nil, ErrInvalid
	}
	return out, nil
}

// seriesIdentity is the versioned canonical series key: resource, scope, metric name,
// descriptor and point attributes. Attribute order is irrelevant; duplicates are invalid.
func seriesIdentity(resource pcommon.Resource, scope pcommon.InstrumentationScope, m pmetric.Metric, point pcommon.Map) ([]byte, error) {
	out := []byte("o11y/otel-series/v1\x00")
	var err error
	if out, err = appendIdentityAttributes(out, resource.Attributes(), 0); err != nil {
		return nil, err
	}
	out = appendLengthPrefixed(out, []byte(scope.Name()))
	out = appendLengthPrefixed(out, []byte(scope.Version()))
	if out, err = appendIdentityAttributes(out, scope.Attributes(), 0); err != nil {
		return nil, err
	}
	out = appendLengthPrefixed(out, []byte(m.Name()))
	if out, err = appendDescriptorIdentity(out, m); err != nil {
		return nil, err
	}
	return appendIdentityAttributes(out, point, 0)
}

func descriptorIdentity(m pmetric.Metric) ([]byte, error) {
	return appendDescriptorIdentity([]byte("o11y/otel-descriptor/v1\x00"), m)
}

// checkAnnotations rejects metadata that cannot be keyed, as the Rust intake does.
func checkAnnotations(m pmetric.Metric) error {
	_, err := appendIdentityAttributes(nil, m.Metadata(), 0)
	return err
}
