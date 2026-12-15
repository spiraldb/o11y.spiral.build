package projection

import (
	"encoding/json"
	"errors"
	"fmt"
	"math"
	"os"
	"path/filepath"
	"testing"

	"github.com/apache/arrow-go/v18/arrow"
	"github.com/apache/arrow-go/v18/arrow/array"
	"github.com/apache/arrow-go/v18/arrow/ipc"
	"github.com/apache/arrow-go/v18/arrow/memory"
	"go.opentelemetry.io/collector/pdata/plog"
	"go.opentelemetry.io/collector/pdata/pmetric"
	"go.opentelemetry.io/collector/pdata/ptrace"
)

func TestProjectionMatchesRustGoldens(t *testing.T) {
	manifest, err := os.ReadFile(filepath.Join(goldenDir, "cases.json"))
	if err != nil {
		t.Fatal(err)
	}
	var cases []goldenCase
	if err := json.Unmarshal(manifest, &cases); err != nil {
		t.Fatal(err)
	}
	for _, c := range cases {
		t.Run(c.Name, func(t *testing.T) {
			mem := memory.NewCheckedAllocator(memory.DefaultAllocator)
			defer mem.AssertSize(t, 0)
			got, err := projectCase(mem, c)
			stem := filepath.Join(goldenDir, c.Name)
			for kind, want := range map[string]error{"invalid": ErrInvalid, "unavailable": ErrUnavailable} {
				if _, statErr := os.Stat(stem + "." + kind); statErr == nil {
					if !errors.Is(err, want) {
						t.Fatalf("Rust reports %s; Go returned %v", kind, err)
					}
					return
				}
			}
			if err != nil {
				t.Fatal(err)
			}
			if _, statErr := os.Stat(stem + ".empty"); statErr == nil {
				if got != nil {
					t.Fatalf("Rust writes no rows; Go projected %d", got.NumRows())
				}
				return
			}
			defer got.Release()
			want := readGolden(t, stem+".arrow")
			defer want.Release()
			compareBatches(t, got, want)
		})
	}
}

func goldenTarget(c goldenCase, canonical *arrow.Schema) *arrow.Schema {
	var fields []arrow.Field
	for _, f := range canonical.Fields() {
		if !(c.DropTimestamp && f.Name == TimestampColumn) {
			fields = append(fields, f)
		}
	}
	for _, m := range c.ResourceColumns {
		fields = append(fields, arrow.Field{
			Name: m.Column, Type: arrow.BinaryTypes.String, Nullable: true,
			Metadata: arrow.NewMetadata([]string{ResourceAttributeKey}, []string{m.Attribute}),
		})
	}
	for _, e := range c.ExtraColumns {
		dtype := map[string]arrow.DataType{"utf8": arrow.BinaryTypes.String, "int64": arrow.PrimitiveTypes.Int64}[e.Type]
		fields = append(fields, arrow.Field{Name: e.Name, Type: dtype, Nullable: true})
	}
	return arrow.NewSchema(fields, nil)
}

// projectCase decodes the input as the hosted collector does, through pdata.
func projectCase(mem memory.Allocator, c goldenCase) (arrow.RecordBatch, error) {
	raw, err := os.ReadFile(filepath.Join(goldenDir, c.Input))
	if err != nil {
		return nil, err
	}
	provenance := Provenance{SinkID: goldenProject}
	switch c.Signal {
	case "logs":
		logs, err := (&plog.ProtoUnmarshaler{}).UnmarshalLogs(raw)
		if err != nil {
			return nil, err
		}
		return Logs(mem, logs, goldenTarget(c, LogsSchema()), provenance, goldenIngestedAt)
	case "traces":
		traces, err := (&ptrace.ProtoUnmarshaler{}).UnmarshalTraces(raw)
		if err != nil {
			return nil, err
		}
		return Traces(mem, traces, goldenTarget(c, TracesSchema()), provenance, goldenIngestedAt)
	case "metrics":
		metrics, err := (&pmetric.ProtoUnmarshaler{}).UnmarshalMetrics(raw)
		if err != nil {
			return nil, err
		}
		return Metrics(mem, metrics, goldenTarget(c, MetricsSchema()), provenance, goldenIngestedAt)
	}
	return nil, fmt.Errorf("unknown signal %q", c.Signal)
}

func readGolden(t *testing.T, path string) arrow.RecordBatch {
	t.Helper()
	f, err := os.Open(path)
	if err != nil {
		t.Fatal(err)
	}
	defer f.Close()
	reader, err := ipc.NewFileReader(f)
	if err != nil {
		t.Fatal(err)
	}
	defer reader.Close()
	if reader.NumRecords() != 1 {
		t.Fatalf("%s holds %d batches", path, reader.NumRecords())
	}
	batch, err := reader.RecordBatch(0)
	if err != nil {
		t.Fatal(err)
	}
	batch.Retain()
	return batch
}

// compareBatches checks schema (names, types, nullability, metadata) and every value. Doubles
// compare by bit pattern, so NaN and negative zero are checked exactly.
func compareBatches(t *testing.T, got, want arrow.RecordBatch) {
	t.Helper()
	if !got.Schema().Equal(want.Schema()) {
		t.Fatalf("schema differs\n got: %v\nwant: %v", got.Schema(), want.Schema())
	}
	for i, field := range want.Schema().Fields() {
		g, w := got.Column(i), want.Column(i)
		same := array.Equal(g, w)
		if !same {
			same = array.ApproxEqual(g, w, array.WithNaNsEqual(true), array.WithAbsTolerance(0)) && sameFloatBits(g, w)
		}
		if !same {
			t.Errorf("%s differs\n got: %v\nwant: %v", field.Name, g, w)
		}
	}
}

func sameFloatBits(g, w arrow.Array) bool {
	gf, ok1 := g.(*array.Float64)
	wf, ok2 := w.(*array.Float64)
	if !ok1 || !ok2 {
		return ok1 == ok2
	}
	for i := range gf.Len() {
		if gf.IsValid(i) && math.Float64bits(gf.Value(i)) != math.Float64bits(wf.Value(i)) {
			return false
		}
	}
	return true
}
