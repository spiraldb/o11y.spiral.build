package projection

import (
	"crypto/sha256"
	"encoding/binary"
	"sort"
	"strings"
	"unicode"

	"github.com/apache/arrow-go/v18/arrow"
	"github.com/google/uuid"
)

// ResourceColumnPrefix names a logs column as a resource-column mapping: a top-level nullable
// UTF-8 column named `resource.<attribute key>` holds that resource attribute's string value.
// The name is the whole mapping, because Spiral stores no Arrow field metadata.
const ResourceColumnPrefix = "resource."

const (
	maxResourceColumns   = 16
	maxResourceKeyLength = 1024
)

// ResourceColumn copies one resource attribute, when it is a string, into a nullable native
// logs column.
type ResourceColumn struct {
	Column, Attribute string
}

// ResourceColumns reads the mappings a logs Table schema declares by column name. A mapping
// column the projection cannot fill makes the schema unusable rather than ignored.
func ResourceColumns(schema *arrow.Schema) ([]ResourceColumn, error) {
	var mappings []ResourceColumn
	columns := map[string]bool{}
	for _, field := range schema.Fields() {
		key, ok := strings.CutPrefix(field.Name, ResourceColumnPrefix)
		if !ok {
			continue
		}
		if field.Type.ID() != arrow.STRING || !field.Nullable || key == "" ||
			len(key) > maxResourceKeyLength || strings.IndexFunc(key, unicode.IsControl) >= 0 ||
			columns[field.Name] {
			return nil, ErrUnavailable
		}
		columns[field.Name] = true
		mappings = append(mappings, ResourceColumn{Column: field.Name, Attribute: key})
	}
	if len(mappings) > maxResourceColumns {
		return nil, ErrUnavailable
	}
	return mappings, nil
}

// LogsProcessorRevision is the content-stable identity of the logs processor with these
// mappings: [LogsProcessorV1] with none, otherwise a UUIDv8 over their sorted (column,
// attribute) definitions, hashed as the app's intake hashes its own.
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
