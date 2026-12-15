package spiralsdk

import (
	"context"
	"errors"
	"fmt"
	"testing"
	"time"

	spiral "github.com/spiraldb/spiraldb/lang/go/spiral-sdk"

	"github.com/spiraldb/o11y.spiral.build/collector/internal/sink"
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
