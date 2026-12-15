package projection

import (
	"github.com/apache/arrow-go/v18/arrow"
	"github.com/apache/arrow-go/v18/arrow/array"
	"github.com/apache/arrow-go/v18/arrow/memory"
)

// batch builds one canonical record batch column by column, in schema order.
type batch struct {
	schema   *arrow.Schema
	builder  *array.RecordBuilder
	position int
}

func newBatch(mem memory.Allocator, schema *arrow.Schema, rows int) *batch {
	b := &batch{schema: schema, builder: array.NewRecordBuilder(mem, schema)}
	b.builder.Reserve(rows)
	return b
}

func (b *batch) next() array.Builder {
	field := b.builder.Field(b.position)
	b.position++
	return field
}

func (b *batch) uint64s() *array.Uint64Builder   { return b.next().(*array.Uint64Builder) }
func (b *batch) uint32s() *array.Uint32Builder   { return b.next().(*array.Uint32Builder) }
func (b *batch) int32s() *array.Int32Builder     { return b.next().(*array.Int32Builder) }
func (b *batch) int64s() *array.Int64Builder     { return b.next().(*array.Int64Builder) }
func (b *batch) float64s() *array.Float64Builder { return b.next().(*array.Float64Builder) }
func (b *batch) bools() *array.BooleanBuilder    { return b.next().(*array.BooleanBuilder) }
func (b *batch) strings() *array.StringBuilder   { return b.next().(*array.StringBuilder) }
func (b *batch) binaries() *array.BinaryBuilder  { return b.next().(*array.BinaryBuilder) }
func (b *batch) lists() *array.ListBuilder       { return b.next().(*array.ListBuilder) }
func (b *batch) timestamps() *array.TimestampBuilder {
	return b.next().(*array.TimestampBuilder)
}

func (b *batch) finish() arrow.RecordBatch {
	defer b.builder.Release()
	if b.position != len(b.schema.Fields()) {
		panic("projection filled the wrong number of columns")
	}
	return b.builder.NewRecordBatch()
}

// timestamp is the nullable layout key for an unsigned OTLP clock: null when zero or past
// the largest signed nanosecond.
func appendTimestamp(b *array.TimestampBuilder, clock uint64) {
	if clock == 0 || clock > 1<<63-1 {
		b.AppendNull()
		return
	}
	b.Append(arrow.Timestamp(clock))
}

func appendOptionalString(b *array.StringBuilder, value string, present bool) {
	if present {
		b.Append(value)
	} else {
		b.AppendNull()
	}
}

func appendOptionalFloat(b *array.Float64Builder, value float64, present bool) {
	if present {
		b.Append(value)
	} else {
		b.AppendNull()
	}
}

func appendOptionalUint64(b *array.Uint64Builder, value uint64, present bool) {
	if present {
		b.Append(value)
	} else {
		b.AppendNull()
	}
}

func appendOptionalInt32(b *array.Int32Builder, value int32, present bool) {
	if present {
		b.Append(value)
	} else {
		b.AppendNull()
	}
}

func appendRepeatedString(b *array.StringBuilder, value string, rows int) {
	for range rows {
		b.Append(value)
	}
}

// Provenance is what every row records about where it was written. The hosted collector has
// no sink record of its own: a sink is its Project's signal Tables, so SinkID is the Project
// ID and rows carry no sink revision.
type Provenance struct {
	SinkID string
}

func appendProvenance(b *batch, p Provenance, schemaRevision, processorRevision string, rows int) {
	appendRepeatedString(b.strings(), p.SinkID, rows)
	revisions := b.uint64s()
	for range rows {
		revisions.AppendNull()
	}
	appendRepeatedString(b.strings(), schemaRevision, rows)
	appendRepeatedString(b.strings(), processorRevision, rows)
}
