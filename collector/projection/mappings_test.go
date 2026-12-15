package projection

import "testing"

// The vector is the Rust intake's (`o11y-model` promotions tests).
func TestLogsProcessorRevisionMatchesTheIntake(t *testing.T) {
	got := LogsProcessorRevision([]ResourceColumn{{Column: "attr_a", Attribute: "ab"}, {Column: "attr_b", Attribute: "c"}})
	if got != "df527e87-8013-8bd2-a40b-37b50136ad2e" {
		t.Fatalf("got %s", got)
	}
}
