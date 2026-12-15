package projection

import (
	"github.com/apache/arrow-go/v18/arrow"
	"github.com/apache/arrow-go/v18/arrow/array"
	"github.com/apache/arrow-go/v18/arrow/memory"
	"go.opentelemetry.io/collector/pdata/pcommon"
	"go.opentelemetry.io/collector/pdata/plog"
)

const (
	maxRequestBytes  = 16 * 1024 * 1024
	maxRows          = 10_000
	maxPromotedBytes = 16 * 1024 * 1024
)

// logGroup is one scope's records with their shared, once-encoded context.
type logGroup struct {
	resource       pcommon.Resource
	resourceProto  []byte
	resourceSchema string
	scopeProto     []byte
	scopeSchema    string
	records        plog.LogRecordSlice
	encoded        [][]byte
}

// Logs projects one OTLP logs request into the destination Table's input schema, which also
// declares its resource-column mappings. It returns nil for a request with no records.
func Logs(mem memory.Allocator, logs plog.Logs, target *arrow.Schema, provenance Provenance, ingestedAt uint64) (arrow.RecordBatch, error) {
	mappings, err := ResourceColumns(target)
	if err != nil {
		return nil, err
	}
	if (&plog.ProtoMarshaler{}).LogsSize(logs) > maxRequestBytes {
		return nil, ErrInvalid
	}
	groups, rows, err := logGroups(logs)
	if err != nil {
		return nil, err
	}
	if rows == 0 {
		return nil, nil
	}
	b := newBatch(mem, LogsSchema(), rows)
	times, observed, ingested := b.uint64s(), b.uint64s(), b.uint64s()
	severity, severityText, body, service := b.int32s(), b.strings(), b.strings(), b.strings()
	traceIDs, spanIDs, flags, eventNames := b.binaries(), b.binaries(), b.uint32s(), b.strings()
	resourceSchemas, scopeSchemas := b.strings(), b.strings()
	recordProtos, resourceProtos, scopeProtos := b.binaries(), b.binaries(), b.binaries()
	for _, g := range groups {
		name, hasName := serviceName(g.resource)
		for i := range g.records.Len() {
			r := g.records.At(i)
			times.Append(uint64(r.Timestamp()))
			observed.Append(uint64(r.ObservedTimestamp()))
			ingested.Append(ingestedAt)
			severity.Append(int32(r.SeverityNumber()))
			severityText.Append(r.SeverityText())
			appendOptionalString(body, r.Body().Str(), r.Body().Type() == pcommon.ValueTypeStr)
			appendOptionalString(service, name, hasName)
			traceIDs.Append(traceID(r.TraceID()))
			spanIDs.Append(spanID(r.SpanID()))
			flags.Append(uint32(r.Flags()))
			eventNames.Append(r.EventName())
			resourceSchemas.Append(g.resourceSchema)
			scopeSchemas.Append(g.scopeSchema)
			recordProtos.Append(g.encoded[i])
			resourceProtos.Append(g.resourceProto)
			scopeProtos.Append(g.scopeProto)
		}
	}
	appendProvenance(b, provenance, LogsSchemaV1, LogsProcessorRevision(mappings), rows)
	stamps := b.timestamps()
	for _, g := range groups {
		for i := range g.records.Len() {
			r := g.records.At(i)
			appendTimestamp(stamps, logClock(uint64(r.Timestamp()), uint64(r.ObservedTimestamp()), ingestedAt))
		}
	}
	projected := b.finish()
	if len(mappings) > 0 {
		if projected, err = addResourceColumns(mem, projected, groups, mappings, target); err != nil {
			return nil, err
		}
	}
	return align(mem, projected, target)
}

// logClock is a log's time: nonzero event time, then observed time, then ingestion time.
func logClock(event, observed, ingested uint64) uint64 {
	for _, clock := range []uint64{event, observed, ingested} {
		if clock > 0 {
			return clock
		}
	}
	return 0
}

// logGroups encodes each record and its context once, charging repeated context per row
// against the request limit before any row is materialized.
func logGroups(logs plog.Logs) ([]logGroup, int, error) {
	var groups []logGroup
	rows, projected := 0, 0
	charge := func(n int) error {
		projected += n
		if projected > maxRequestBytes {
			return ErrInvalid
		}
		return nil
	}
	resources := logs.ResourceLogs()
	for i := range resources.Len() {
		resource := resources.At(i)
		var resourceProto []byte
		resourceEncoded := false
		scopes := resource.ScopeLogs()
		for j := range scopes.Len() {
			scope := scopes.At(j)
			records := scope.LogRecords()
			count := records.Len()
			if count == 0 {
				continue
			}
			rows += count
			if rows > maxRows {
				return nil, 0, ErrInvalid
			}
			if !resourceEncoded {
				resourceProto, resourceEncoded = encodeResource(resource.Resource()), true
			}
			scopeProto := encodeScope(scope.Scope())
			context := len(resourceProto) + len(resource.SchemaUrl()) + len(scopeProto) + len(scope.SchemaUrl())
			if context > maxRequestBytes {
				return nil, 0, ErrInvalid
			}
			if err := charge(context * count); err != nil {
				return nil, 0, err
			}
			encoded := make([][]byte, count)
			for k := range count {
				encoded[k] = encodeLogRecord(records.At(k))
				if err := charge(len(encoded[k])); err != nil {
					return nil, 0, err
				}
			}
			groups = append(groups, logGroup{
				resource:       resource.Resource(),
				resourceProto:  resourceProto,
				resourceSchema: resource.SchemaUrl(),
				scopeProto:     scopeProto,
				scopeSchema:    scope.SchemaUrl(),
				records:        records,
				encoded:        encoded,
			})
		}
	}
	return groups, rows, nil
}

// serviceName is the resource's single string `service.name`, or null when it is absent,
// repeated or not a string.
func serviceName(resource pcommon.Resource) (string, bool) {
	matches := 0
	var value pcommon.Value
	resource.Attributes().Range(func(k string, v pcommon.Value) bool {
		if k == "service.name" {
			matches++
			value = v
		}
		return true
	})
	if matches != 1 || value.Type() != pcommon.ValueTypeStr {
		return "", false
	}
	return value.Str(), true
}

// addResourceColumns appends the mapped native columns. A missing or non-string attribute
// is null, an empty string is a value, and a repeated mapped key makes the request invalid.
func addResourceColumns(mem memory.Allocator, projected arrow.RecordBatch, groups []logGroup, mappings []ResourceColumn, target *arrow.Schema) (arrow.RecordBatch, error) {
	defer projected.Release()
	type selected struct {
		value   string
		present bool
	}
	values := make([][]selected, len(groups))
	bytes := 8 * len(mappings)
	for g, group := range groups {
		count := group.records.Len()
		values[g] = make([]selected, len(mappings))
		for m, mapping := range mappings {
			matches := 0
			var value pcommon.Value
			group.resource.Attributes().Range(func(k string, v pcommon.Value) bool {
				if k == mapping.Attribute {
					matches++
					value = v
				}
				return true
			})
			if matches > 1 {
				return nil, ErrInvalid
			}
			if matches == 1 && value.Type() == pcommon.ValueTypeStr {
				values[g][m] = selected{value.Str(), true}
			}
			bytes += len(values[g][m].value)*count + 9*count
			if bytes > maxPromotedBytes {
				return nil, ErrInvalid
			}
		}
	}
	fields := append([]arrow.Field(nil), projected.Schema().Fields()...)
	columns := append([]arrow.Array(nil), projected.Columns()...)
	var added []arrow.Array
	defer func() {
		for _, c := range added {
			c.Release()
		}
	}()
	for m, mapping := range mappings {
		builder := array.NewStringBuilder(mem)
		for g, group := range groups {
			for range group.records.Len() {
				appendOptionalString(builder, values[g][m].value, values[g][m].present)
			}
		}
		column := builder.NewArray()
		builder.Release()
		added = append(added, column)
		index := target.FieldIndices(mapping.Column)
		fields = append(fields, target.Field(index[0]))
		columns = append(columns, column)
	}
	schema := arrow.NewSchema(fields, nil)
	return array.NewRecordBatch(schema, columns, projected.NumRows()), nil
}
