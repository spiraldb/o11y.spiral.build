package projection

import (
	"errors"
	"strings"
	"testing"

	"github.com/apache/arrow-go/v18/arrow"
)

// The vector is the Rust intake's (`o11y-model` promotions tests).
func TestLogsProcessorRevisionMatchesTheIntake(t *testing.T) {
	got := LogsProcessorRevision([]ResourceColumn{{Column: "attr_a", Attribute: "ab"}, {Column: "attr_b", Attribute: "c"}})
	if got != "df527e87-8013-8bd2-a40b-37b50136ad2e" {
		t.Fatalf("got %s", got)
	}
}

func TestResourceColumnsAreNamedByAttribute(t *testing.T) {
	field := func(name string, dtype arrow.DataType, nullable bool) arrow.Field {
		return arrow.Field{Name: name, Type: dtype, Nullable: nullable}
	}
	str := arrow.BinaryTypes.String
	got, err := ResourceColumns(arrow.NewSchema([]arrow.Field{
		field("body", str, true),
		field("resource.service.name", str, true),
		field("resource. spaced key ", str, true),
	}, nil))
	want := []ResourceColumn{{"resource.service.name", "service.name"}, {"resource. spaced key ", " spaced key "}}
	if err != nil || len(got) != 2 || got[0] != want[0] || got[1] != want[1] {
		t.Fatalf("got %v, %v", got, err)
	}
	for name, schema := range map[string]*arrow.Schema{
		"not utf8":     arrow.NewSchema([]arrow.Field{field("resource.a", arrow.PrimitiveTypes.Int64, true)}, nil),
		"not nullable": arrow.NewSchema([]arrow.Field{field("resource.a", str, false)}, nil),
		"no key":       arrow.NewSchema([]arrow.Field{field("resource.", str, true)}, nil),
		"control":      arrow.NewSchema([]arrow.Field{field("resource.a\nb", str, true)}, nil),
		"overlong":     arrow.NewSchema([]arrow.Field{field("resource."+strings.Repeat("k", 1025), str, true)}, nil),
		"duplicate":    arrow.NewSchema([]arrow.Field{field("resource.a", str, true), field("resource.a", str, true)}, nil),
	} {
		if _, err := ResourceColumns(schema); !errors.Is(err, ErrUnavailable) {
			t.Errorf("%s: %v", name, err)
		}
	}
}
