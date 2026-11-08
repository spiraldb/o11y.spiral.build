package main

import (
	"context"
	"math"
	"sort"

	"github.com/prometheus/prometheus/model/histogram"
	"github.com/prometheus/prometheus/model/labels"
	"github.com/prometheus/prometheus/model/value"
	"github.com/prometheus/prometheus/storage"
	"github.com/prometheus/prometheus/tsdb/chunkenc"
	"github.com/prometheus/prometheus/tsdb/chunks"
	"github.com/prometheus/prometheus/util/annotations"
)

type sample struct {
	t, st int64
	f     float64
}

func (s sample) T() int64                    { return s.t }
func (s sample) ST() int64                   { return s.st }
func (s sample) F() float64                  { return s.f }
func (sample) H() *histogram.Histogram       { return nil }
func (sample) FH() *histogram.FloatHistogram { return nil }
func (s sample) Copy() chunks.Sample         { return s }
func (sample) Type() chunkenc.ValueType      { return chunkenc.ValFloat }

type series struct {
	labels labels.Labels
	points []chunks.Sample
	source string
}
type memoryStore struct {
	series        map[string]*series
	currentSource string
	count         int
	stale         map[string]map[int64]int64
}

func (s *memoryStore) Append(_ storage.SeriesRef, ls labels.Labels, st, t int64, v float64, h *histogram.Histogram, fh *histogram.FloatHistogram, _ storage.AOptions) (storage.SeriesRef, error) {
	if h != nil || fh != nil {
		return 0, unsupportedMetric
	}
	if ls.Len() > 128 {
		return 0, inputLimit
	}
	valid := true
	ls.Range(func(l labels.Label) {
		if len(l.Name) > 1024 || len(l.Value) > 4096 {
			valid = false
		}
	})
	if !valid {
		return 0, inputLimit
	}
	key := ls.String()
	existing := s.series[key]
	if existing == nil {
		if len(s.series) >= maxSeries {
			return 0, inputLimit
		}
		existing = &series{labels: ls.Copy(), source: s.currentSource}
		s.series[key] = existing
	} else if existing.source != s.currentSource {
		return 0, ambiguousSeries
	}
	if s.count >= maxConvertedSamples {
		return 0, inputLimit
	}
	if math.Float64bits(v) == value.StaleNaN {
		if s.stale == nil {
			s.stale = map[string]map[int64]int64{}
		}
		if s.stale[s.currentSource] == nil {
			s.stale[s.currentSource] = map[int64]int64{}
		}
		s.stale[s.currentSource][t] = st
	}
	s.count++
	existing.points = append(existing.points, sample{t, st, v})
	return storage.SeriesRef(len(s.series)), nil
}
func (*memoryStore) Commit() error   { return nil }
func (*memoryStore) Rollback() error { return nil }
func (s *memoryStore) Querier(min, max int64) (storage.Querier, error) {
	return &memoryQuerier{s, min, max}, nil
}

// A no-recorded-value marker ends every classic family component, including finite
// bucket series whose bounds are absent from the stale OTLP point. No values are accumulated.
func (s *memoryStore) finish() error {
	for _, series := range s.series {
		times := map[int64]bool{}
		for _, point := range series.points {
			times[point.T()] = true
		}
		for t, st := range s.stale[series.source] {
			if !times[t] {
				if s.count >= maxConvertedSamples {
					return inputLimit
				}
				s.count++
				series.points = append(series.points, sample{t, st, math.Float64frombits(value.StaleNaN)})
			}
		}
	}
	s.sort()
	return nil
}
func (s *memoryStore) sort() {
	for _, series := range s.series {
		sort.Slice(series.points, func(i, j int) bool { return series.points[i].T() < series.points[j].T() })
	}
}

type memoryQuerier struct {
	source   *memoryStore
	min, max int64
}

func (*memoryQuerier) Close() error { return nil }

// Label discovery is intentionally outside this worker's query protocol.
func (*memoryQuerier) LabelNames(context.Context, *storage.LabelHints, ...*labels.Matcher) ([]string, annotations.Annotations, error) {
	return nil, nil, unsupportedSelector
}
func (*memoryQuerier) LabelValues(context.Context, string, *storage.LabelHints, ...*labels.Matcher) ([]string, annotations.Annotations, error) {
	return nil, nil, unsupportedSelector
}
func (q *memoryQuerier) Select(ctx context.Context, ordered bool, _ *storage.SelectHints, matchers ...*labels.Matcher) storage.SeriesSet {
	out := []storage.Series{}
	for _, series := range q.source.series {
		if contextFailure(ctx) != nil {
			return storage.ErrSeriesSet(deadlineExceeded)
		}
		matches := true
		for _, m := range matchers {
			if !m.Matches(series.labels.Get(m.Name)) {
				matches = false
				break
			}
		}
		if !matches {
			continue
		}
		// Every iterator is time-bounded and increasing. Reuse upstream list iterators, not a TSDB.
		start := sort.Search(len(series.points), func(i int) bool { return series.points[i].T() >= q.min })
		end := sort.Search(len(series.points), func(i int) bool { return series.points[i].T() > q.max })
		out = append(out, storage.NewListSeries(series.labels, series.points[start:end]))
	}
	if ordered {
		sort.Slice(out, func(i, j int) bool { return labels.Compare(out[i].Labels(), out[j].Labels()) < 0 })
	}
	return &seriesSet{series: out, index: -1}
}

type seriesSet struct {
	series []storage.Series
	index  int
}

func (s *seriesSet) Next() bool                      { s.index++; return s.index < len(s.series) }
func (s *seriesSet) At() storage.Series              { return s.series[s.index] }
func (*seriesSet) Err() error                        { return nil }
func (*seriesSet) Warnings() annotations.Annotations { return nil }
