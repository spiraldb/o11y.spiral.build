package main

import (
	"context"
	"crypto/sha256"
	"fmt"
	"time"

	"github.com/prometheus/prometheus/model/labels"
	"github.com/prometheus/prometheus/promql"
	"github.com/prometheus/prometheus/promql/parser"
	"github.com/prometheus/prometheus/storage"
)

const lookback = 5 * time.Minute

type matcher struct {
	Name  string `json:"name"`
	Type  string `json:"type"`
	Value string `json:"value"`
}
type plan struct {
	Version     int         `json:"version"`
	Engine      string      `json:"engine"`
	Translation string      `json:"translation"`
	QuerySHA256 string      `json:"query_sha256"`
	Kind        string      `json:"kind"`
	TimeMS      int64       `json:"time_ms,omitempty"`
	StartMS     int64       `json:"start_ms,omitempty"`
	EndMS       int64       `json:"end_ms,omitempty"`
	StepMS      int64       `json:"step_ms,omitempty"`
	MinMS       int64       `json:"source_min_ms"`
	MaxMS       int64       `json:"source_max_ms"`
	Selectors   [][]matcher `json:"selectors"`
}

func newQuery(ctx context.Context, o options, source storage.Queryable) (promql.Query, error) {
	engine := promql.NewEngine(promql.EngineOpts{MaxSamples: maxQuerySamples, Timeout: o.timeout, LookbackDelta: lookback, EnableAtModifier: true, EnableNegativeOffset: true, UseStartTimestamps: true, NoStepSubqueryIntervalFn: func(int64) int64 { return 60000 }})
	useStart := true
	queryOptions := promql.NewPrometheusQueryOpts(false, lookback, &useStart)
	if o.isRange {
		return engine.NewRangeQuery(ctx, source, queryOptions, o.query, clockMS(o.startMS), clockMS(o.endMS), time.Duration(o.stepMS)*time.Millisecond)
	}
	return engine.NewInstantQuery(ctx, source, queryOptions, o.query, clockMS(o.timeMS))
}
func prepare(ctx context.Context, o options) (plan, promql.Query, error) {
	q, err := newQuery(ctx, o, &memoryStore{})
	if err != nil {
		return plan{}, nil, invalidQuery
	}
	statement, ok := q.Statement().(*parser.EvalStmt)
	if !ok {
		q.Close()
		return plan{}, nil, invalidQuery
	}
	min, max := promql.FindMinMaxTime(statement)
	if min > max || min < -maxSourceWindowMS || max > maxTimeMS || max-min > maxSourceWindowMS {
		q.Close()
		return plan{}, nil, inputLimit
	}
	p := plan{Version: protocolVersion, Engine: engineVersion, Translation: "otlp-underscore-suffix-v1", QuerySHA256: fmt.Sprintf("%x", sha256.Sum256([]byte(o.query))), Kind: "instant", TimeMS: o.timeMS, MinMS: min, MaxMS: max, Selectors: [][]matcher{}}
	if o.isRange {
		p.Kind = "range"
		p.TimeMS = 0
		p.StartMS = o.startMS
		p.EndMS = o.endMS
		p.StepMS = o.stepMS
	}
	for _, selector := range parser.ExtractSelectors(statement.Expr) {
		current := []matcher{}
		exactName := ""
		for _, m := range selector {
			if m.Name == labels.MetricName && m.Type == labels.MatchEqual {
				if exactName != "" && exactName != m.Value {
					q.Close()
					return plan{}, nil, unsupportedSelector
				}
				exactName = m.Value
			}
			current = append(current, matcher{m.Name, m.Type.String(), m.Value})
		}
		if exactName == "" {
			q.Close()
			return plan{}, nil, unsupportedSelector
		}
		p.Selectors = append(p.Selectors, current)
	}
	// info() may select implicit target_info independently of explicit vector selectors.
	parser.Inspect(statement.Expr, func(node parser.Node, _ []parser.Node) error {
		if call, ok := node.(*parser.Call); ok && call.Func.Name == "info" {
			err = unsupportedSelector
			return err
		}
		return nil
	})
	if err != nil {
		q.Close()
		return plan{}, nil, unsupportedSelector
	}
	return p, q, nil
}
func validateAliases(p plan, aliases map[string]bool) error {
	for _, selector := range p.Selectors {
		for _, m := range selector {
			if m.Name == labels.MetricName && m.Type == "=" && !aliases[m.Value] {
				return unsupportedSelector
			}
		}
	}
	return nil
}
