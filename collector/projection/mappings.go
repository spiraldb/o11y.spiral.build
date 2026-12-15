package projection

import (
	"crypto/sha256"
	"encoding/binary"
	"sort"
	"strings"

	"github.com/apache/arrow-go/v18/arrow"
	"github.com/google/uuid"
)

// ResourceAttributeKey is the field metadata key that makes a logs column a resource-column
// mapping. Its value is the resource attribute the column copies, matched exactly.
const ResourceAttributeKey = "o11y.resource_attribute"

const maxResourceColumns = 16

// ResourceColumn copies one resource attribute, when it is a string, into a nullable native
// logs column.
type ResourceColumn struct {
	Column, Attribute string
}

// ResourceColumns reads the mappings a logs Table schema declares in its field metadata.
// A mapping the Rust intake would not accept makes the schema unusable rather than ignored.
func ResourceColumns(schema *arrow.Schema) ([]ResourceColumn, error) {
	var mappings []ResourceColumn
	for _, field := range schema.Fields() {
		key, ok := field.Metadata.GetValue(ResourceAttributeKey)
		if !ok {
			continue
		}
		if field.Type.ID() != arrow.STRING || !field.Nullable {
			return nil, ErrUnavailable
		}
		mappings = append(mappings, ResourceColumn{Column: field.Name, Attribute: key})
	}
	if err := validateResourceColumns(mappings); err != nil {
		return nil, err
	}
	return mappings, nil
}

func validateResourceColumns(mappings []ResourceColumn) error {
	if len(mappings) > maxResourceColumns {
		return ErrUnavailable
	}
	columns := map[string]bool{}
	keys := map[string]bool{}
	for _, m := range mappings {
		suffix, ok := strings.CutPrefix(m.Column, "attr_")
		if !ok || len(m.Column) > 64 || suffix == "" || suffix[0] < 'a' || suffix[0] > 'z' ||
			strings.IndexFunc(suffix, func(r rune) bool {
				return !(r >= 'a' && r <= 'z' || r >= '0' && r <= '9' || r == '_')
			}) >= 0 ||
			m.Attribute == "" || len(m.Attribute) > 1024 || columns[m.Column] || keys[m.Attribute] {
			return ErrUnavailable
		}
		columns[m.Column] = true
		keys[m.Attribute] = true
	}
	return nil
}

// LogsProcessorRevision is the content-stable identity of the logs processor with these
// mappings: [LogsProcessorV1] with none, otherwise a UUIDv8 over their sorted definitions.
func LogsProcessorRevision(mappings []ResourceColumn) string {
	if len(mappings) == 0 {
		return LogsProcessorV1
	}
	sorted := append([]ResourceColumn(nil), mappings...)
	sort.Slice(sorted, func(i, j int) bool {
		if sorted[i].Column != sorted[j].Column {
			return sorted[i].Column < sorted[j].Column
		}
		return sorted[i].Attribute < sorted[j].Attribute
	})
	hash := sha256.New()
	hash.Write([]byte("o11y.logs.resource-string-promotions.v1\x00"))
	hash.Write(binary.BigEndian.AppendUint64(nil, uint64(len(sorted))))
	for _, m := range sorted {
		for _, part := range []string{m.Column, m.Attribute} {
			hash.Write(binary.BigEndian.AppendUint64(nil, uint64(len(part))))
			hash.Write([]byte(part))
		}
	}
	var id uuid.UUID
	copy(id[:], hash.Sum(nil)[:16])
	id[6] = id[6]&0x0f | 0x80
	id[8] = id[8]&0x3f | 0x80
	return id.String()
}
