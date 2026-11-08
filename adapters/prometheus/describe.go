package main

import (
	"context"
	"sort"

	collectorpb "go.opentelemetry.io/proto/otlp/collector/metrics/v1"
	metricpb "go.opentelemetry.io/proto/otlp/metrics/v1"
	"google.golang.org/protobuf/proto"
)

type description struct {
	Version                int      `json:"version"`
	Engine                 string   `json:"engine"`
	Translation            string   `json:"translation"`
	RawMetricName          string   `json:"raw_metric_name"`
	Unit                   string   `json:"unit"`
	Family                 string   `json:"family"`
	AggregationTemporality *string  `json:"aggregation_temporality,omitempty"`
	IsMonotonic            *bool    `json:"is_monotonic,omitempty"`
	Aliases                []string `json:"aliases"`
}

// Describe accepts metadata only. The existing converter path remains authoritative for
// descriptor agreement, typed context validity, naming and repeated-context budgets.
func describe(ctx context.Context, data []byte, name string) (description, error) {
	request := &collectorpb.ExportMetricsServiceRequest{}
	if proto.Unmarshal(data, request) != nil {
		return description{}, invalidInput
	}
	var selected *metricpb.Metric
	for _, resource := range request.ResourceMetrics {
		if resource == nil {
			return description{}, invalidInput
		}
		for _, scope := range resource.ScopeMetrics {
			if scope == nil {
				return description{}, invalidInput
			}
			for _, metric := range scope.Metrics {
				if err := contextFailure(ctx); err != nil {
					return description{}, err
				}
				d, err := descriptor(metric)
				if err != nil {
					return description{}, err
				}
				if len(metric.GetGauge().GetDataPoints()) != 0 || len(metric.GetSum().GetDataPoints()) != 0 || len(metric.GetHistogram().GetDataPoints()) != 0 {
					return description{}, invalidInput
				}
				if selected == nil {
					selected = d
				}
			}
		}
	}
	_, aliases, err := convertRequest(ctx, request, name)
	if err != nil {
		return description{}, err
	}
	// convert rejects the missing descriptor case before this dereference.
	output := description{Version: protocolVersion, Engine: engineVersion, Translation: translationVersion, RawMetricName: selected.Name, Unit: selected.Unit, Aliases: []string{}}
	for alias := range aliases {
		output.Aliases = append(output.Aliases, alias)
	}
	sort.Strings(output.Aliases)
	switch selected.Data.(type) {
	case *metricpb.Metric_Gauge:
		output.Family = "gauge"
	case *metricpb.Metric_Sum:
		output.Family = "sum"
		temporality := "cumulative"
		output.AggregationTemporality = &temporality
		monotonic := selected.GetSum().IsMonotonic
		output.IsMonotonic = &monotonic
	case *metricpb.Metric_Histogram:
		output.Family = "histogram"
		temporality := "cumulative"
		output.AggregationTemporality = &temporality
	}
	return output, nil
}
