package projection

import (
	"github.com/apache/arrow-go/v18/arrow"
	"github.com/apache/arrow-go/v18/arrow/memory"
	"go.opentelemetry.io/collector/pdata/pcommon"
	"go.opentelemetry.io/collector/pdata/ptrace"
)

type spanRow struct {
	span                         ptrace.Span
	resource                     pcommon.Resource
	resourceProto, scopeProto    []byte
	resourceSchema, scopeSchema  string
	spanProto                    []byte
}

// Traces projects one OTLP traces request into the destination Table's input schema: one row
// per received span, duplicates and parent links kept. It returns nil for a request with no spans.
func Traces(mem memory.Allocator, traces ptrace.Traces, target *arrow.Schema, provenance Provenance, ingestedAt uint64) (arrow.RecordBatch, error) {
	if (&ptrace.ProtoMarshaler{}).TracesSize(traces) > maxRequestBytes {
		return nil, ErrInvalid
	}
	var spans []spanRow
	projected := 0
	resources := traces.ResourceSpans()
	for i := range resources.Len() {
		resource := resources.At(i)
		resourceProto := encodeResource(resource.Resource())
		scopes := resource.ScopeSpans()
		for j := range scopes.Len() {
			scope := scopes.At(j)
			scopeProto := encodeScope(scope.Scope())
			list := scope.Spans()
			for k := range list.Len() {
				if len(spans) == maxRows {
					return nil, ErrInvalid
				}
				row := spanRow{
					span:           list.At(k),
					resource:       resource.Resource(),
					resourceProto:  resourceProto,
					scopeProto:     scopeProto,
					resourceSchema: resource.SchemaUrl(),
					scopeSchema:    scope.SchemaUrl(),
					spanProto:      encodeSpan(list.At(k)),
				}
				projected += len(row.spanProto) + len(resourceProto) + len(scopeProto) + len(row.resourceSchema) + len(row.scopeSchema)
				if projected > maxRequestBytes {
					return nil, ErrInvalid
				}
				spans = append(spans, row)
			}
		}
	}
	if len(spans) == 0 {
		return nil, nil
	}
	b := newBatch(mem, TracesSchema(), len(spans))
	traceIDs, spanIDs, parents := b.binaries(), b.binaries(), b.binaries()
	starts, ends, ingested := b.uint64s(), b.uint64s(), b.uint64s()
	names, kinds, services := b.strings(), b.int32s(), b.strings()
	statusCodes, statusMessages, flags := b.int32s(), b.strings(), b.uint32s()
	resourceSchemas, scopeSchemas := b.strings(), b.strings()
	spanProtos, resourceProtos, scopeProtos := b.binaries(), b.binaries(), b.binaries()
	for _, row := range spans {
		s := row.span
		traceIDs.Append(traceID(s.TraceID()))
		spanIDs.Append(spanID(s.SpanID()))
		parents.Append(spanID(s.ParentSpanID()))
		starts.Append(uint64(s.StartTimestamp()))
		ends.Append(uint64(s.EndTimestamp()))
		ingested.Append(ingestedAt)
		names.Append(s.Name())
		kinds.Append(int32(s.Kind()))
		name, ok := serviceName(row.resource)
		appendOptionalString(services, name, ok)
		// pdata always sends a status, so Rust always decodes one.
		statusCodes.Append(int32(s.Status().Code()))
		statusMessages.Append(s.Status().Message())
		flags.Append(s.Flags())
		resourceSchemas.Append(row.resourceSchema)
		scopeSchemas.Append(row.scopeSchema)
		spanProtos.Append(row.spanProto)
		resourceProtos.Append(row.resourceProto)
		scopeProtos.Append(row.scopeProto)
	}
	appendProvenance(b, provenance, TracesSchemaV1, TracesProcessorV1, len(spans))
	stamps := b.timestamps()
	for _, row := range spans {
		appendTimestamp(stamps, uint64(row.span.StartTimestamp()))
	}
	return align(mem, b.finish(), target)
}
