package spiralsdk

import (
	"context"
	"errors"
	"fmt"
	"testing"
	"time"

	"github.com/apache/arrow-go/v18/arrow"
	"github.com/apache/arrow-go/v18/arrow/array"
	"github.com/apache/arrow-go/v18/arrow/memory"
	spiral "github.com/spiraldb/spiraldb/lang/go/spiral-sdk"
	"go.opentelemetry.io/collector/pdata/plog"

	"github.com/spiraldb/o11y.spiral.build/collector/internal/sink"
	"github.com/spiraldb/o11y.spiral.build/collector/projection"
)

func TestClassify(t *testing.T) {
	cases := []struct {
		err      error
		fallback sink.FailureKind
		want     sink.FailureKind
	}{
		{&spiral.TokenError{Status: 400, Code: "invalid_grant"}, sink.Retryable, sink.Denied},
		{&spiral.TokenError{Status: 400, Code: "invalid_client"}, sink.Retryable, sink.Denied},
		{&spiral.TokenError{Status: 503, Code: "temporarily_unavailable"}, sink.Denied, sink.Retryable},
		{&spiral.TokenError{Status: 429}, sink.Denied, sink.Throttled},
		{&spiral.APIError{Status: 429, RetryAfter: time.Second}, sink.Denied, sink.Throttled},
		{&spiral.APIError{Status: 503}, sink.Denied, sink.Retryable},
		{&spiral.APIError{Status: 403}, sink.Retryable, sink.Denied},
		{&spiral.APIError{Status: 404}, sink.Retryable, sink.Denied},
		{&spiral.APIError{Status: 400}, sink.Retryable, sink.Retryable},
		{fmt.Errorf("write: %w", spiral.ErrRetryWindowClosed), sink.Denied, sink.Retryable},
		{context.DeadlineExceeded, sink.Denied, sink.Retryable},
		{errors.New("catalog path not found"), sink.Denied, sink.Denied},
	}
	for _, c := range cases {
		var f *sink.Failure
		if !errors.As(classify(c.err, c.fallback), &f) || f.Kind != c.want {
			t.Errorf("%v: got %+v, want kind %d", c.err, f, c.want)
		}
	}
}

// A described Table carries a host field identity on every field, at every depth, and may carry
// schema metadata; the projection must write into it unchanged otherwise.
func TestProjectionWritesIntoADescribedTable(t *testing.T) {
	var id int
	var described func(arrow.Field) arrow.Field
	described = func(field arrow.Field) arrow.Field {
		id++
		keys := append([]string{fieldIDKey}, field.Metadata.Keys()...)
		values := append([]string{fmt.Sprintf("00000000-0000-0000-0000-%012d", id)}, field.Metadata.Values()...)
		field.Metadata = arrow.NewMetadata(keys, values)
		if list, ok := field.Type.(*arrow.ListType); ok {
			field.Type = arrow.ListOfField(described(list.ElemField()))
		}
		return field
	}
	canonical := projection.LogsSchema()
	fields := make([]arrow.Field, 0, canonical.NumFields()+1)
	for _, field := range canonical.Fields() {
		fields = append(fields, described(field))
	}
	fields = append(fields, described(arrow.Field{
		Name: "attr_service", Type: arrow.BinaryTypes.String, Nullable: true,
		Metadata: arrow.NewMetadata([]string{projection.ResourceAttributeKey}, []string{"service.name"}),
	}))
	tableMetadata := arrow.NewMetadata([]string{"spiral:table"}, []string{"logs"})
	schema := inputSchema(arrow.NewSchema(fields, &tableMetadata))

	logs := plog.NewLogs()
	resource := logs.ResourceLogs().AppendEmpty()
	resource.Resource().Attributes().PutStr("service.name", "checkout")
	resource.ScopeLogs().AppendEmpty().LogRecords().AppendEmpty().Body().SetStr("hello")
	rows, err := projection.Logs(memory.DefaultAllocator, logs, schema, projection.Provenance{SinkID: "proj"}, 1)
	if err != nil {
		t.Fatal(err)
	}
	defer rows.Release()
	if !rows.Schema().Equal(schema) || rows.Schema().Metadata().FindKey("spiral:table") < 0 {
		t.Fatalf("rows schema %v", rows.Schema())
	}
	for _, field := range rows.Schema().Fields() {
		if field.Metadata.FindKey(fieldIDKey) >= 0 {
			t.Fatalf("%s keeps its field identity", field.Name)
		}
	}
	service := rows.Column(rows.Schema().FieldIndices("attr_service")[0]).(*array.String)
	if service.Value(0) != "checkout" {
		t.Fatalf("attr_service = %q", service.Value(0))
	}
}
