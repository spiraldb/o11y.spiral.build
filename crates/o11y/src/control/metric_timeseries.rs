//! Metric series search and time-bucketed values through ScanDAL aggregate pushdown, with the
//! delegated user credential. Independent of the Prometheus evaluator.
use o11y_api::objects::{
    MetricNameDescriptor, MetricSpaceAggregation, MetricTag, MetricTagFilter, MetricTagRef,
    MetricTagSource, MetricTagValues, MetricTimeAggregation, MetricTimeseries,
    MetricTimeseriesPoint,
};
use o11y_storage::{
    MetricDefinitionRow, MetricFamily as NativeFamily, MetricSeriesError, SearchSeriesRequest,
    SeriesSearchResult, SeriesTag, SeriesTagFilter, SeriesTagSource, SpaceAggregation,
    SpiralMetricSeries, TimeAggregation, TimeseriesRequest, TimeseriesResult,
};
use serde::Serialize;

use super::*;

/// Largest serialized response; a larger one fails rather than truncating.
const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const DEADLINE: Duration = Duration::from_secs(20);

impl ControlPlane {
    pub(super) async fn search_metric_series_inner(
        &self,
        auth: AuthHeader,
        id: SinkId,
        request: SearchMetricSeriesRequest,
    ) -> ControlResult<SearchMetricSeriesResponse> {
        let request = search_request(request)?;
        let (series, snapshot) = self.metric_series(&auth, id).await?;
        let result = series
            .search(&snapshot, request)
            .await
            .map_err(series_error)?;
        bounded(search_response(result)?)
    }
    pub(super) async fn query_metric_timeseries_inner(
        &self,
        auth: AuthHeader,
        id: SinkId,
        request: QueryMetricTimeseriesRequest,
    ) -> ControlResult<QueryMetricTimeseriesResponse> {
        let request = timeseries_request(request)?;
        let (series, snapshot) = self.metric_series(&auth, id).await?;
        let result = series
            .timeseries(&snapshot, request)
            .await
            .map_err(series_error)?;
        bounded(timeseries_response(result)?)
    }
    async fn metric_series(
        &self,
        auth: &AuthHeader,
        id: SinkId,
    ) -> ControlResult<(SpiralMetricSeries, SinkSnapshot)> {
        let (project, source) = self.metric_source(auth, id).await?;
        let series = SpiralMetricSeries::new(
            project,
            source.branch,
            source.path,
            source.binding.installation,
            source.binding.table_id,
        )
        .map_err(domain_error)?;
        Ok((series, source.snapshot))
    }
}

pub(super) fn series_error(error: MetricSeriesError) -> O11yError {
    match error {
        MetricSeriesError::Domain(error) => domain_error(error),
        MetricSeriesError::BudgetExceeded => O11yError::QueryBudgetExceeded {},
        MetricSeriesError::Unsupported => O11yError::UnsupportedQuery {},
    }
}
pub(super) fn bounded<T: Serialize>(response: T) -> ControlResult<T> {
    let bytes = serde_json::to_vec(&response)
        .map_err(|_| unavailable())?
        .len();
    if bytes > MAX_RESPONSE_BYTES {
        return Err(O11yError::QueryBudgetExceeded {});
    }
    Ok(response)
}

fn tag_source(source: MetricTagSource) -> ControlResult<SeriesTagSource> {
    match source {
        MetricTagSource::Resource => Ok(SeriesTagSource::Resource),
        MetricTagSource::Point => Ok(SeriesTagSource::Point),
        MetricTagSource::Unknown(_) => Err(invalid()),
    }
}
fn wire_source(source: SeriesTagSource) -> MetricTagSource {
    match source {
        SeriesTagSource::Resource => MetricTagSource::Resource,
        SeriesTagSource::Point => MetricTagSource::Point,
    }
}
fn tag(tag: MetricTagRef) -> ControlResult<SeriesTag> {
    Ok(SeriesTag {
        source: tag_source(tag.source)?,
        key: tag.key,
    })
}
fn wire_tag(tag: SeriesTag) -> MetricTagRef {
    MetricTagRef {
        source: wire_source(tag.source),
        key: tag.key,
    }
}
fn filters(filters: Vec<MetricTagFilter>) -> ControlResult<Vec<SeriesTagFilter>> {
    filters
        .into_iter()
        .map(|f| {
            Ok(SeriesTagFilter {
                tag: tag(f.tag)?,
                values: f.values,
                negate: f.negate.unwrap_or(false),
            })
        })
        .collect()
}
fn time_aggregation(value: MetricTimeAggregation) -> ControlResult<TimeAggregation> {
    match value {
        MetricTimeAggregation::Avg => Ok(TimeAggregation::Avg),
        MetricTimeAggregation::Min => Ok(TimeAggregation::Min),
        MetricTimeAggregation::Max => Ok(TimeAggregation::Max),
        MetricTimeAggregation::Sum => Ok(TimeAggregation::Sum),
        MetricTimeAggregation::Count => Ok(TimeAggregation::Count),
        MetricTimeAggregation::Rate => Ok(TimeAggregation::Rate),
        MetricTimeAggregation::Increase => Ok(TimeAggregation::Increase),
        MetricTimeAggregation::Unknown(_) => Err(invalid()),
    }
}
fn wire_time_aggregation(value: TimeAggregation) -> MetricTimeAggregation {
    match value {
        TimeAggregation::Avg => MetricTimeAggregation::Avg,
        TimeAggregation::Min => MetricTimeAggregation::Min,
        TimeAggregation::Max => MetricTimeAggregation::Max,
        TimeAggregation::Sum => MetricTimeAggregation::Sum,
        TimeAggregation::Count => MetricTimeAggregation::Count,
        TimeAggregation::Rate => MetricTimeAggregation::Rate,
        TimeAggregation::Increase => MetricTimeAggregation::Increase,
    }
}
fn space_aggregation(value: MetricSpaceAggregation) -> ControlResult<SpaceAggregation> {
    match value {
        MetricSpaceAggregation::Avg => Ok(SpaceAggregation::Avg),
        MetricSpaceAggregation::Min => Ok(SpaceAggregation::Min),
        MetricSpaceAggregation::Max => Ok(SpaceAggregation::Max),
        MetricSpaceAggregation::Sum => Ok(SpaceAggregation::Sum),
        MetricSpaceAggregation::Unknown(_) => Err(invalid()),
    }
}
fn wire_space_aggregation(value: SpaceAggregation) -> MetricSpaceAggregation {
    match value {
        SpaceAggregation::Avg => MetricSpaceAggregation::Avg,
        SpaceAggregation::Min => MetricSpaceAggregation::Min,
        SpaceAggregation::Max => MetricSpaceAggregation::Max,
        SpaceAggregation::Sum => MetricSpaceAggregation::Sum,
    }
}
fn descriptor(definition: MetricDefinitionRow) -> MetricNameDescriptor {
    MetricNameDescriptor {
        metric_name: definition.name,
        unit: definition.unit,
        family: match definition.family {
            NativeFamily::Gauge => MetricFamily::Gauge,
            NativeFamily::Sum => MetricFamily::Sum,
            NativeFamily::Histogram => MetricFamily::Histogram,
            NativeFamily::ExponentialHistogram => MetricFamily::ExponentialHistogram,
            NativeFamily::Summary => MetricFamily::Summary,
        },
        aggregation_temporality: definition.aggregation_temporality,
        is_monotonic: definition.is_monotonic,
    }
}

fn search_request(request: SearchMetricSeriesRequest) -> ControlResult<SearchSeriesRequest> {
    let request = SearchSeriesRequest {
        metric_name: request.metric_name,
        start_time_unix_nanos: request.start_time_unix_nano.0,
        end_time_unix_nanos: request.end_time_unix_nano.0,
        service_name: request.service_name,
        filters: filters(request.filters)?,
        deadline: Instant::now() + DEADLINE,
    };
    request.validate().map_err(domain_error)?;
    Ok(request)
}
fn search_response(result: SeriesSearchResult) -> ControlResult<SearchMetricSeriesResponse> {
    Ok(SearchMetricSeriesResponse {
        table_id: result.table_id.0,
        version_id: result.version_id.0,
        definitions: result.definitions.into_iter().map(descriptor).collect(),
        total_series: u32::try_from(result.total_series).map_err(|_| unavailable())?,
        matched_series: u32::try_from(result.matched_series).map_err(|_| unavailable())?,
        tags: result
            .tags
            .into_iter()
            .map(|t| MetricTagValues {
                tag: wire_tag(t.tag),
                values: t.values,
                values_truncated: t.values_truncated,
            })
            .collect(),
    })
}

pub(super) fn timeseries_request(
    request: QueryMetricTimeseriesRequest,
) -> ControlResult<TimeseriesRequest> {
    let request = TimeseriesRequest {
        metric_name: request.metric_name,
        start_time_unix_nanos: request.start_time_unix_nano.0,
        end_time_unix_nanos: request.end_time_unix_nano.0,
        interval_nanos: request.interval_nanos.map(|v| v.0),
        service_name: request.service_name,
        filters: filters(request.filters)?,
        group_by: request
            .group_by
            .into_iter()
            .map(tag)
            .collect::<ControlResult<_>>()?,
        time_aggregation: request.time_aggregation.map(time_aggregation).transpose()?,
        space_aggregation: request
            .space_aggregation
            .map(space_aggregation)
            .transpose()?,
        deadline: Instant::now() + DEADLINE,
    };
    request.validate().map_err(domain_error)?;
    Ok(request)
}
pub(super) fn timeseries_response(
    result: TimeseriesResult,
) -> ControlResult<QueryMetricTimeseriesResponse> {
    let count = |n: usize| u32::try_from(n).map_err(|_| unavailable());
    Ok(QueryMetricTimeseriesResponse {
        table_id: result.table_id.0,
        version_id: result.version_id.0,
        start_time_unix_nano: result.plan.start.into(),
        interval_nanos: result.plan.interval.into(),
        bucket_count: u32::try_from(result.plan.buckets).map_err(|_| unavailable())?,
        definition: result
            .resolved
            .as_ref()
            .map(|r| descriptor(r.definition.clone())),
        time_aggregation: result
            .resolved
            .as_ref()
            .map(|r| wire_time_aggregation(r.time_aggregation)),
        space_aggregation: result
            .resolved
            .as_ref()
            .map(|r| wire_space_aggregation(r.space_aggregation)),
        matched_series: count(result.matched_series)?,
        series: result
            .lines
            .into_iter()
            .map(|line| {
                Ok(MetricTimeseries {
                    group: line
                        .group
                        .into_iter()
                        .map(|(tag, value)| MetricTag {
                            source: wire_source(tag.source),
                            key: tag.key,
                            value,
                        })
                        .collect(),
                    series_count: count(line.series_count)?,
                    points: line
                        .points
                        .into_iter()
                        .map(|(bucket, value)| MetricTimeseriesPoint { bucket, value })
                        .collect(),
                })
            })
            .collect::<ControlResult<_>>()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> QueryMetricTimeseriesRequest {
        QueryMetricTimeseriesRequest {
            metric_name: "http.server.requests".into(),
            start_time_unix_nano: 0_u64.into(),
            end_time_unix_nano: 3_600_000_000_000_u64.into(),
            interval_nanos: None,
            service_name: None,
            filters: vec![MetricTagFilter {
                tag: MetricTagRef {
                    source: MetricTagSource::Point,
                    key: "route".into(),
                },
                values: vec!["/pay".into()],
                negate: None,
            }],
            group_by: Vec::new(),
            time_aggregation: Some(MetricTimeAggregation::Rate),
            space_aggregation: None,
        }
    }
    #[test]
    fn wire_requests_map_to_domain_and_reject_unknown_enums() {
        let value = timeseries_request(request()).unwrap();
        assert_eq!(value.time_aggregation, Some(TimeAggregation::Rate));
        assert!(!value.filters[0].negate);
        for change in [
            (|r: &mut QueryMetricTimeseriesRequest| {
                r.time_aggregation = Some(MetricTimeAggregation::Unknown("p99".into()))
            }) as fn(&mut QueryMetricTimeseriesRequest),
            |r| r.space_aggregation = Some(MetricSpaceAggregation::Unknown("median".into())),
            |r| r.filters[0].tag.source = MetricTagSource::Unknown("scope".into()),
            |r| r.interval_nanos = Some(1_u64.into()),
        ] {
            let mut r = request();
            change(&mut r);
            assert!(matches!(
                timeseries_request(r),
                Err(O11yError::InvalidArgument {})
            ));
        }
    }
    #[test]
    fn storage_errors_keep_budget_and_unsupported_distinct() {
        assert!(matches!(
            series_error(MetricSeriesError::BudgetExceeded),
            O11yError::QueryBudgetExceeded {}
        ));
        assert!(matches!(
            series_error(MetricSeriesError::Unsupported),
            O11yError::UnsupportedQuery {}
        ));
        assert!(matches!(
            series_error(DomainError::NotFound.into()),
            O11yError::NotFound {}
        ));
    }
}
