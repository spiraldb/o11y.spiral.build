package projection

import (
	"errors"

	"github.com/apache/arrow-go/v18/arrow"
	"github.com/apache/arrow-go/v18/arrow/array"
	"github.com/apache/arrow-go/v18/arrow/memory"
)

var (
	// ErrInvalid marks telemetry the request itself makes unwritable: retrying it cannot help.
	ErrInvalid = errors.New("invalid telemetry")
	// ErrUnavailable marks a destination whose schema or configuration cannot take the rows
	// now. The sink's owner can fix it, so the sender should retry.
	ErrUnavailable = errors.New("destination schema unavailable")
)

// TimestampColumn holds a row's native UTC time for partitioning and clustering.
const TimestampColumn = "timestamp"

// Content-stable identities of the V1 projections, written in every row's
// `schema_revision` and `processor_revision`. The logs processor also covers resource-column
// mappings; see [LogsProcessorRevision].
const (
	LogsSchemaV1       = "914b1e43-7696-4dbb-9b65-6137b10f753c"
	LogsProcessorV1    = "b9e49b41-3579-4f4c-a272-d580a9562e03"
	TracesSchemaV1     = "5033820e-b9a8-41f6-a061-4ee5183b1782"
	TracesProcessorV1  = "72b875f0-0d89-4340-8f86-8675d8ebc39b"
	MetricsSchemaV1    = "ad721eff-bf34-4ae2-9c0b-1d073219a0e9"
	MetricsProcessorV1 = "9f20d645-588c-4fd7-81f9-d63a7cba2795"
)

var timestampType = &arrow.TimestampType{Unit: arrow.Nanosecond, TimeZone: "UTC"}

type column struct {
	name  string
	dtype arrow.DataType
}

func nullableSchema(columns []column) *arrow.Schema {
	fields := make([]arrow.Field, len(columns))
	for i, c := range columns {
		fields[i] = arrow.Field{Name: c.name, Type: c.dtype, Nullable: true}
	}
	return arrow.NewSchema(fields, nil)
}

// LogsSchema is the canonical V1 logs Table schema; every column is nullable.
func LogsSchema() *arrow.Schema {
	return nullableSchema([]column{
		{"time_unix_nano", arrow.PrimitiveTypes.Uint64},
		{"observed_time_unix_nano", arrow.PrimitiveTypes.Uint64},
		{"ingested_at_unix_nano", arrow.PrimitiveTypes.Uint64},
		{"severity_number", arrow.PrimitiveTypes.Int32},
		{"severity_text", arrow.BinaryTypes.String},
		{"body_text", arrow.BinaryTypes.String},
		{"service_name", arrow.BinaryTypes.String},
		{"trace_id", arrow.BinaryTypes.Binary},
		{"span_id", arrow.BinaryTypes.Binary},
		{"flags", arrow.PrimitiveTypes.Uint32},
		{"event_name", arrow.BinaryTypes.String},
		{"resource_schema_url", arrow.BinaryTypes.String},
		{"scope_schema_url", arrow.BinaryTypes.String},
		{"log_record_proto", arrow.BinaryTypes.Binary},
		{"resource_proto", arrow.BinaryTypes.Binary},
		{"scope_proto", arrow.BinaryTypes.Binary},
		{"sink_id", arrow.BinaryTypes.String},
		{"sink_revision", arrow.PrimitiveTypes.Uint64},
		{"schema_revision", arrow.BinaryTypes.String},
		{"processor_revision", arrow.BinaryTypes.String},
		{TimestampColumn, timestampType},
	})
}

// TracesSchema is the canonical V1 spans Table schema; every column is nullable.
func TracesSchema() *arrow.Schema {
	return nullableSchema([]column{
		{"trace_id", arrow.BinaryTypes.Binary},
		{"span_id", arrow.BinaryTypes.Binary},
		{"parent_span_id", arrow.BinaryTypes.Binary},
		{"start_time_unix_nano", arrow.PrimitiveTypes.Uint64},
		{"end_time_unix_nano", arrow.PrimitiveTypes.Uint64},
		{"ingested_at_unix_nano", arrow.PrimitiveTypes.Uint64},
		{"name", arrow.BinaryTypes.String},
		{"kind", arrow.PrimitiveTypes.Int32},
		{"service_name", arrow.BinaryTypes.String},
		{"status_code", arrow.PrimitiveTypes.Int32},
		{"status_message", arrow.BinaryTypes.String},
		{"flags", arrow.PrimitiveTypes.Uint32},
		{"resource_schema_url", arrow.BinaryTypes.String},
		{"scope_schema_url", arrow.BinaryTypes.String},
		{"span_proto", arrow.BinaryTypes.Binary},
		{"resource_proto", arrow.BinaryTypes.Binary},
		{"scope_proto", arrow.BinaryTypes.Binary},
		{"sink_id", arrow.BinaryTypes.String},
		{"sink_revision", arrow.PrimitiveTypes.Uint64},
		{"schema_revision", arrow.BinaryTypes.String},
		{"processor_revision", arrow.BinaryTypes.String},
		{TimestampColumn, timestampType},
	})
}

// MetricsSchema is the canonical V1 raw-points Table schema; every column is nullable.
func MetricsSchema() *arrow.Schema {
	u64s := arrow.ListOf(arrow.PrimitiveTypes.Uint64)
	f64s := arrow.ListOf(arrow.PrimitiveTypes.Float64)
	return nullableSchema([]column{
		{"service_name", arrow.BinaryTypes.String},
		{"metric_name", arrow.BinaryTypes.String},
		{"unit", arrow.BinaryTypes.String},
		{"description", arrow.BinaryTypes.String},
		{"family", arrow.PrimitiveTypes.Int32},
		{"aggregation_temporality", arrow.PrimitiveTypes.Int32},
		{"is_monotonic", arrow.FixedWidthTypes.Boolean},
		{"start_time_unix_nano", arrow.PrimitiveTypes.Uint64},
		{"time_unix_nano", arrow.PrimitiveTypes.Uint64},
		{"ingested_at_unix_nano", arrow.PrimitiveTypes.Uint64},
		{"flags", arrow.PrimitiveTypes.Uint32},
		{"value_int", arrow.PrimitiveTypes.Int64},
		{"value_double", arrow.PrimitiveTypes.Float64},
		{"count", arrow.PrimitiveTypes.Uint64},
		{"sum", arrow.PrimitiveTypes.Float64},
		{"min", arrow.PrimitiveTypes.Float64},
		{"max", arrow.PrimitiveTypes.Float64},
		{"series_key", arrow.BinaryTypes.Binary},
		{"descriptor_key", arrow.BinaryTypes.Binary},
		{"point_proto", arrow.BinaryTypes.Binary},
		{"metric_descriptor_proto", arrow.BinaryTypes.Binary},
		{"resource_proto", arrow.BinaryTypes.Binary},
		{"scope_proto", arrow.BinaryTypes.Binary},
		{"resource_schema_url", arrow.BinaryTypes.String},
		{"scope_schema_url", arrow.BinaryTypes.String},
		{"sink_id", arrow.BinaryTypes.String},
		{"sink_revision", arrow.PrimitiveTypes.Uint64},
		{"schema_revision", arrow.BinaryTypes.String},
		{"processor_revision", arrow.BinaryTypes.String},
		{"bucket_counts", u64s},
		{"explicit_bounds", f64s},
		{"positive_bucket_counts", u64s},
		{"negative_bucket_counts", u64s},
		{"quantiles", f64s},
		{"quantile_values", f64s},
		{"scale", arrow.PrimitiveTypes.Int32},
		{"zero_count", arrow.PrimitiveTypes.Uint64},
		{"zero_threshold", arrow.PrimitiveTypes.Float64},
		{"positive_offset", arrow.PrimitiveTypes.Int32},
		{"negative_offset", arrow.PrimitiveTypes.Int32},
		{TimestampColumn, timestampType},
	})
}

const (
	maxSchemaFields    = 256
	maxSchemaDepth     = 8
	maxSchemaBytes     = 64 * 1024
	maxNullBytes       = 16 * 1024 * 1024
	extensionNameKey   = "ARROW:extension:name"
	columnNotProjected = -1
)

// align arranges projected columns in the destination Table's input schema. Every projected
// column must exist there with the same type, nullability and metadata, except the layout
// timestamp, which older Tables lack. Columns the Table adds and the projection does not
// know are written as nulls, within a bounded schema and null allocation.
func align(mem memory.Allocator, projected arrow.RecordBatch, target *arrow.Schema) (arrow.RecordBatch, error) {
	defer projected.Release()
	budget := schemaBudget{}
	if err := budget.metadata(target.Metadata()); err != nil {
		return nil, err
	}
	canonical := projected.Schema()
	rows := int(projected.NumRows())
	names := make(map[string]bool, len(target.Fields()))
	indexes := make([]int, len(target.Fields()))
	added := 0
	for i, field := range target.Fields() {
		if names[field.Name] {
			return nil, ErrUnavailable
		}
		names[field.Name] = true
		if err := budget.field(field, 0); err != nil {
			return nil, err
		}
		found := canonical.FieldIndices(field.Name)
		if len(found) == 0 {
			if !field.Nullable {
				return nil, ErrUnavailable
			}
			bytes, err := nullBytes(field.Type, rows)
			if err != nil {
				return nil, err
			}
			added += bytes
			if added > maxNullBytes {
				return nil, ErrUnavailable
			}
			indexes[i] = columnNotProjected
			continue
		}
		original := canonical.Field(found[0])
		if !arrow.TypeEqual(original.Type, field.Type, arrow.CheckMetadata()) || original.Nullable != field.Nullable || !original.Metadata.Equal(field.Metadata) {
			return nil, ErrUnavailable
		}
		indexes[i] = found[0]
	}
	for _, field := range canonical.Fields() {
		if !names[field.Name] && field.Name != TimestampColumn {
			return nil, ErrUnavailable
		}
	}
	columns := make([]arrow.Array, len(indexes))
	for i, index := range indexes {
		if index == columnNotProjected {
			columns[i] = array.MakeArrayOfNull(mem, target.Field(i).Type, rows)
		} else {
			columns[i] = projected.Column(index)
			columns[i].Retain()
		}
	}
	defer func() {
		for _, c := range columns {
			c.Release()
		}
	}()
	return array.NewRecordBatch(target, columns, int64(rows)), nil
}

type schemaBudget struct{ fields, bytes int }

func (b *schemaBudget) add(n int) error {
	b.bytes += n
	if b.bytes > maxSchemaBytes {
		return ErrUnavailable
	}
	return nil
}

func (b *schemaBudget) metadata(m arrow.Metadata) error {
	for i := range m.Len() {
		if err := b.add(len(m.Keys()[i]) + len(m.Values()[i])); err != nil {
			return err
		}
	}
	return nil
}

func (b *schemaBudget) field(f arrow.Field, depth int) error {
	b.fields++
	if b.fields > maxSchemaFields || depth > maxSchemaDepth || f.Name == "" {
		return ErrUnavailable
	}
	if _, ok := f.Metadata.GetValue(extensionNameKey); ok {
		return ErrUnavailable
	}
	if err := b.add(len(f.Name)); err != nil {
		return err
	}
	if err := b.metadata(f.Metadata); err != nil {
		return err
	}
	switch t := f.Type.(type) {
	case *arrow.StructType:
		seen := map[string]bool{}
		for _, child := range t.Fields() {
			if seen[child.Name] {
				return ErrUnavailable
			}
			seen[child.Name] = true
			if err := b.field(child, depth+1); err != nil {
				return err
			}
		}
	case *arrow.ListType:
		return b.field(t.ElemField(), depth+1)
	case *arrow.LargeListType:
		return b.field(t.ElemField(), depth+1)
	default:
		_, err := scalarBytes(f.Type)
		return err
	}
	return nil
}

// nullBytes bounds the Arrow null buffers for a column the projection does not produce.
func nullBytes(dtype arrow.DataType, rows int) (int, error) {
	payload := 0
	switch t := dtype.(type) {
	case *arrow.StructType:
		for _, child := range t.Fields() {
			n, err := nullBytes(child.Type, rows)
			if err != nil {
				return 0, err
			}
			payload += n
		}
	case *arrow.ListType, *arrow.LargeListType:
		child, err := nullBytes(dtype.(arrow.ListLikeType).Elem(), 0)
		if err != nil {
			return 0, ErrUnavailable
		}
		payload = (rows+1)*8 + child
	default:
		n, err := scalarBytes(dtype)
		if err != nil {
			return 0, err
		}
		payload = rows * n
	}
	return payload + rows + 64, nil
}

func scalarBytes(dtype arrow.DataType) (int, error) {
	switch dtype.ID() {
	case arrow.NULL:
		return 0, nil
	case arrow.BOOL, arrow.INT8, arrow.UINT8:
		return 1, nil
	case arrow.INT16, arrow.UINT16, arrow.FLOAT16:
		return 2, nil
	case arrow.INT32, arrow.UINT32, arrow.FLOAT32:
		return 4, nil
	case arrow.INT64, arrow.UINT64, arrow.FLOAT64, arrow.TIMESTAMP:
		return 8, nil
	case arrow.STRING, arrow.LARGE_STRING, arrow.BINARY, arrow.LARGE_BINARY:
		return 16, nil
	default:
		return 0, ErrUnavailable
	}
}
