package spiralexporter

import (
	"errors"
	"testing"

	"go.opentelemetry.io/collector/consumer/consumererror"

	"github.com/spiraldb/o11y.spiral.build/collector/internal/sink"
	"github.com/spiraldb/o11y.spiral.build/collector/projection"
)

func TestOnlyUnfixableFailuresArePermanent(t *testing.T) {
	for _, c := range []struct {
		err       error
		permanent bool
	}{
		{projection.ErrInvalid, true},
		{&sink.Failure{Kind: sink.Denied, Err: errors.New("invalid_grant")}, true},
		{projection.ErrUnavailable, false},
		{&sink.Failure{Kind: sink.Throttled, Err: errors.New("429")}, false},
		{errors.New("connection reset"), false},
	} {
		if got := consumererror.IsPermanent(consumerError(c.err)); got != c.permanent {
			t.Errorf("%v: permanent = %v", c.err, got)
		}
	}
}

func TestConfigRequiresSinkAndCredential(t *testing.T) {
	cfg := createDefaultConfig().(*Config)
	if cfg.Validate() == nil {
		t.Fatal("an empty config validates")
	}
	cfg.APIURL, cfg.AuthURL, cfg.ScandalURL, cfg.Project, cfg.TokenFile = "a", "b", "c", "proj", "/token"
	if err := cfg.Validate(); err != nil {
		t.Fatal(err)
	}
}
