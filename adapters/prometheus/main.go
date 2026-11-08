// o11y-prometheus is a credentialless, one-request query execution worker.
package main

import (
	"bytes"
	"context"
	"encoding/json"
	"flag"
	"fmt"
	"io"
	"os"
	"os/signal"
	"syscall"
	"time"
)

const engineVersion = "prometheus-v0.316.0"
const protocolVersion = 1
const translationVersion = "otlp-underscore-suffix-v1"
const maxInputBytes = 8 << 20
const maxOutputBytes = 4 << 20
const maxPoints = 20000
const maxSeries = 1000
const maxConvertedSamples = 100000
const maxQuerySamples = 100000
const maxQueryBytes = 16384
const maxTimeMS = int64(9223372036853)
const maxSourceWindowMS = int64(31 * 24 * 60 * 60 * 1000)

type failure string

func (f failure) Error() string { return string(f) }

const (
	invalidOptions       failure = "invalid_options"
	invalidQuery         failure = "invalid_query"
	invalidInput         failure = "invalid_input"
	unsupportedMetric    failure = "unsupported_metric"
	unsupportedSelector  failure = "unsupported_selector"
	missingDescriptor    failure = "missing_descriptor"
	ambiguousSeries      failure = "ambiguous_series"
	conflictingDuplicate failure = "conflicting_duplicate"
	timestampCollision   failure = "timestamp_collision"
	inputLimit           failure = "input_limit"
	outputLimit          failure = "output_limit"
	conversionFailed     failure = "conversion_failed"
	evaluationFailed     failure = "evaluation_failed"
	deadlineExceeded     failure = "deadline_exceeded"
	incompleteInput      failure = "incomplete_input"
)

type options struct {
	mode, query, rawName           string
	timeMS, startMS, endMS, stepMS int64
	isRange, complete              bool
	timeout                        time.Duration
}

func parseOptions(args []string) (options, error) {
	o := options{timeout: 20 * time.Second}
	if len(args) == 0 {
		return o, invalidOptions
	}
	o.mode = args[0]
	f := flag.NewFlagSet("o11y-prometheus", flag.ContinueOnError)
	f.SetOutput(io.Discard)
	f.StringVar(&o.query, "query", "", "")
	f.StringVar(&o.rawName, "raw-metric-name", "", "")
	f.Int64Var(&o.timeMS, "time-ms", 0, "")
	f.Int64Var(&o.startMS, "start-ms", 0, "")
	f.Int64Var(&o.endMS, "end-ms", 0, "")
	f.Int64Var(&o.stepMS, "step-ms", 0, "")
	f.BoolVar(&o.complete, "complete-input", false, "")
	f.DurationVar(&o.timeout, "timeout", 20*time.Second, "")
	if f.Parse(args[1:]) != nil || f.NArg() != 0 {
		return o, invalidOptions
	}
	seen := map[string]bool{}
	f.Visit(func(v *flag.Flag) { seen[v.Name] = true })
	o.isRange = seen["start-ms"] || seen["end-ms"] || seen["step-ms"]
	if o.timeout <= 0 || o.timeout > 20*time.Second {
		return o, invalidOptions
	}
	if o.mode == "describe" {
		if seen["query"] || seen["time-ms"] || o.isRange {
			return o, invalidOptions
		}
		if !o.complete {
			return o, incompleteInput
		}
		if o.rawName == "" || len(o.rawName) > 1024 {
			return o, invalidOptions
		}
		return o, nil
	}
	if o.mode != "plan" && o.mode != "eval" || o.query == "" || len(o.query) > maxQueryBytes {
		return o, invalidOptions
	}
	if o.isRange {
		if seen["time-ms"] || !seen["start-ms"] || !seen["end-ms"] || !seen["step-ms"] || o.startMS < 0 || o.endMS < o.startMS || o.endMS > maxTimeMS || o.stepMS < 1 || o.stepMS > 7*24*60*60*1000 || o.endMS-o.startMS > 7*24*60*60*1000 || (o.endMS-o.startMS)/o.stepMS+1 > 10000 {
			return o, invalidOptions
		}
	} else if !seen["time-ms"] || o.timeMS < 0 || o.timeMS > maxTimeMS {
		return o, invalidOptions
	}
	if o.mode == "eval" {
		if !o.complete {
			return o, incompleteInput
		}
		if o.rawName == "" || len(o.rawName) > 1024 {
			return o, invalidOptions
		}
	}
	return o, nil
}
func clockMS(ms int64) time.Time { return time.UnixMilli(ms) }
func contextFailure(ctx context.Context) error {
	if ctx.Err() != nil {
		return deadlineExceeded
	}
	return nil
}
func readInput(ctx context.Context, r io.Reader) ([]byte, error) {
	type result struct {
		data []byte
		err  error
	}
	ch := make(chan result, 1)
	go func() { data, err := io.ReadAll(io.LimitReader(r, maxInputBytes+1)); ch <- result{data, err} }()
	select {
	case <-ctx.Done():
		return nil, deadlineExceeded
	case result := <-ch:
		if result.err != nil {
			return nil, invalidInput
		}
		if len(result.data) > maxInputBytes {
			return nil, inputLimit
		}
		return result.data, nil
	}
}

type boundedBuffer struct{ bytes.Buffer }

func (b *boundedBuffer) Write(p []byte) (int, error) {
	if len(p) > maxOutputBytes-b.Len() {
		return 0, outputLimit
	}
	return b.Buffer.Write(p)
}
func encodeOutput(value any) ([]byte, error) {
	var b boundedBuffer
	if err := json.NewEncoder(&b).Encode(value); err != nil {
		return nil, outputLimit
	}
	return b.Bytes(), nil
}
func run(ctx context.Context, args []string, input io.Reader) ([]byte, error) {
	o, err := parseOptions(args)
	if err != nil {
		return nil, err
	}
	ctx, cancel := context.WithTimeout(ctx, o.timeout)
	defer cancel()
	if o.mode == "describe" {
		data, err := readInput(ctx, input)
		if err != nil {
			return nil, err
		}
		description, err := describe(ctx, data, o.rawName)
		if err != nil {
			return nil, err
		}
		output, err := encodeOutput(description)
		if err != nil {
			return nil, err
		}
		if err = contextFailure(ctx); err != nil {
			return nil, err
		}
		return output, nil
	}
	p, q, err := prepare(ctx, o)
	if err != nil {
		return nil, err
	}
	defer q.Close()
	if o.mode == "plan" {
		if err = contextFailure(ctx); err != nil {
			return nil, err
		}
		return encodeOutput(p)
	}
	data, err := readInput(ctx, input)
	if err != nil {
		return nil, err
	}
	source, aliases, err := convert(ctx, data, o.rawName)
	if err != nil {
		return nil, err
	}
	if err = validateAliases(p, aliases); err != nil {
		return nil, err
	}
	evaluation, err := newQuery(ctx, o, source)
	if err != nil {
		return nil, invalidQuery
	}
	defer evaluation.Close()
	result := evaluation.Exec(ctx)
	if contextFailure(ctx) != nil {
		return nil, deadlineExceeded
	}
	if result.Err != nil {
		return nil, evaluationFailed
	}
	warnings, infos := result.Warnings.AsStrings("", 100, 100)
	response := struct {
		Status   string   `json:"status"`
		Data     any      `json:"data"`
		Warnings []string `json:"warnings,omitempty"`
		Infos    []string `json:"infos,omitempty"`
	}{Status: "success", Data: struct {
		ResultType any `json:"resultType"`
		Result     any `json:"result"`
	}{result.Value.Type(), result.Value}, Warnings: warnings, Infos: infos}
	output, err := encodeOutput(response)
	if err != nil {
		return nil, err
	}
	if err = contextFailure(ctx); err != nil {
		return nil, err
	}
	return output, nil
}
func main() {
	// Keep unexpected third-party failures opaque at the process boundary. Tests call run
	// directly so programming defects still fail the suite with their original diagnostics.
	defer func() {
		if recover() != nil {
			fmt.Fprintln(os.Stderr, "internal_error")
			os.Exit(1)
		}
	}()
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()
	output, err := run(ctx, os.Args[1:], os.Stdin)
	if err != nil {
		fmt.Fprintln(os.Stderr, err.Error())
		os.Exit(1)
	}
	if _, err = os.Stdout.Write(output); err != nil {
		os.Exit(1)
	}
}
