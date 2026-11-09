//! Interactive evaluation retains the same delegated client through the pinned source read.
use o11y_api::objects::{
    MetricInstantSample, MetricLabel, MetricRangeSample, MetricRangeSeries,
    QueryMetricInstantRequest, QueryMetricInstantResponse,
};
use o11y_query::{
    InstantQuery, InstantResult, MetricFamily as QueryMetricFamily, MetricQuerySelection,
    QueryError, QuerySource, RangeQuery, RangeResult,
};
use o11y_storage::MetricsInputBinding;
use spiral::Project;

use super::*;

impl ControlPlane {
    pub(super) async fn metric_source(
        &self,
        auth: &AuthHeader,
        id: SinkId,
    ) -> ControlResult<(AdmittedContext, Project, QuerySource)> {
        let mut context = self.context(auth).await?;
        let (named, _) = self.load(&context, id).await?;
        context.admit_sink(&named.sink.snapshot.reference.id)?;
        let (binding, destination) = configuration(&named, Signal::Metrics)?;
        let project = context
            .client()
            .map_err(auth_error)?
            .project(&binding.project_id)
            .map_err(|_| unavailable())?;
        let source = QuerySource {
            branch: binding.branch.clone(),
            path: binding.path.clone(),
            binding: MetricsInputBinding {
                installation: context.require_installation().map_err(auth_error)?.clone(),
                sink_id: named.sink.snapshot.reference.id.clone(),
                table_id: destination.table_id.clone(),
            },
            snapshot: named.sink.snapshot,
        };
        Ok((context, project, source))
    }
    pub(super) async fn describe_metric_inner(
        &self,
        auth: AuthHeader,
        id: SinkId,
        request: DescribeMetricRequest,
    ) -> ControlResult<MetricDefinitionResponse> {
        // Resolve authority before exposing operator feature configuration or metric metadata.
        let (_context, project, source) = self.metric_source(&auth, id).await?;
        let host = self.query_host.as_ref().ok_or_else(unavailable)?;
        let result = host
            .describe_selection(
                project,
                source,
                MetricQuerySelection {
                    raw_metric_name: request.metric_name,
                    service_name: request.service_name,
                },
                Instant::now() + Duration::from_secs(20),
            )
            .await
            .map_err(query_error)?;
        let descriptor = result.descriptor;
        let response = MetricDefinitionResponse {
            table_id: result.table_id.0,
            version_id: result.version_id.0,
            protocol_version: result.protocol_version,
            engine: result.engine.into(),
            mapping: result.mapping.into(),
            metric_name: descriptor.raw_metric_name,
            unit: descriptor.unit,
            family: match descriptor.family {
                QueryMetricFamily::Gauge => MetricFamily::Gauge,
                QueryMetricFamily::Sum => MetricFamily::Sum,
                QueryMetricFamily::Histogram => MetricFamily::Histogram,
            },
            aggregation_temporality: descriptor.aggregation_temporality,
            is_monotonic: descriptor.is_monotonic,
            aliases: descriptor.aliases,
        };
        wire_budget(&response)?;
        Ok(response)
    }
    pub(super) async fn query_metric_instant_inner(
        &self,
        auth: AuthHeader,
        id: SinkId,
        request: QueryMetricInstantRequest,
    ) -> ControlResult<QueryMetricInstantResponse> {
        let (_context, project, source) = self.metric_source(&auth, id).await?;
        let host = self.query_host.as_ref().ok_or_else(unavailable)?;
        let result = host
            .execute_instant(
                project,
                source,
                InstantQuery {
                    raw_metric_name: request.metric_name,
                    service_name: request.service_name,
                    query: request.query,
                    time_ms: request.time_unix_millis.0,
                    deadline: Instant::now() + Duration::from_secs(20),
                },
            )
            .await
            .map_err(query_error)?;
        instant_response(result)
    }
    pub(super) async fn query_metric_range_inner(
        &self,
        auth: AuthHeader,
        id: SinkId,
        request: QueryMetricRangeRequest,
    ) -> ControlResult<QueryMetricRangeResponse> {
        let (_context, project, source) = self.metric_source(&auth, id).await?;
        let host = self.query_host.as_ref().ok_or_else(unavailable)?;
        let result = host
            .execute_range(
                project,
                source,
                RangeQuery {
                    raw_metric_name: request.metric_name,
                    service_name: request.service_name,
                    query: request.query,
                    start_ms: request.start_time_unix_millis.0,
                    end_ms: request.end_time_unix_millis.0,
                    step_ms: request.step_millis.0,
                    deadline: Instant::now() + Duration::from_secs(20),
                },
            )
            .await
            .map_err(query_error)?;
        range_response(result)
    }
}

pub(super) fn instant_response(result: InstantResult) -> ControlResult<QueryMetricInstantResponse> {
    let response = QueryMetricInstantResponse {
        table_id: result.table_id.0,
        version_id: result.version_id.0,
        protocol_version: result.protocol_version,
        engine: result.engine.into(),
        mapping: result.mapping.into(),
        vector: result
            .vector
            .into_iter()
            .map(|sample| MetricInstantSample {
                labels: sample
                    .metric
                    .into_iter()
                    .map(|(name, value)| MetricLabel { name, value })
                    .collect(),
                time_unix_millis: sample.timestamp_ms.into(),
                value: sample.value,
            })
            .collect(),
        warnings: result.warnings,
        infos: result.infos,
    };
    wire_budget(&response)?;
    Ok(response)
}

pub(super) fn query_error(error: QueryError) -> O11yError {
    match error {
        QueryError::Invalid => invalid(),
        QueryError::NotFound => not_found(),
        QueryError::Unsupported => O11yError::UnsupportedQuery {},
        QueryError::BudgetExceeded => O11yError::QueryBudgetExceeded {},
        QueryError::DeadlineExceeded => O11yError::DeadlineExceeded {},
        QueryError::Unavailable | QueryError::Corrupt => unavailable(),
    }
}
pub(super) fn wire_budget(value: &impl serde::Serialize) -> ControlResult<()> {
    if serde_json::to_vec(value).map_err(|_| unavailable())?.len() > MAX_SEARCH_BYTES {
        return Err(O11yError::QueryBudgetExceeded {});
    }
    Ok(())
}
fn evaluated_bits(value: &str) -> ControlResult<Float64Bits> {
    let value = match value {
        "NaN" => f64::NAN,
        "+Inf" => f64::INFINITY,
        "-Inf" => f64::NEG_INFINITY,
        value => value.parse::<f64>().map_err(|_| unavailable())?,
    };
    Ok(Float64Bits(value.to_bits().into()))
}
fn range_response(result: RangeResult) -> ControlResult<QueryMetricRangeResponse> {
    let mut response = QueryMetricRangeResponse {
        table_id: result.table_id.0,
        version_id: result.version_id.0,
        protocol_version: result.protocol_version,
        engine: result.engine.into(),
        mapping: result.mapping.into(),
        series: Vec::new(),
        warnings: result.warnings,
        infos: result.infos,
    };
    let mut bytes = serde_json::to_vec(&response)
        .map_err(|_| unavailable())?
        .len();
    for series in result.matrix {
        let mut projected = MetricRangeSeries {
            labels: series
                .metric
                .into_iter()
                .map(|(name, value)| MetricLabel { name, value })
                .collect(),
            samples: Vec::new(),
        };
        bytes = bytes.saturating_add(
            serde_json::to_vec(&projected)
                .map_err(|_| unavailable())?
                .len()
                + 1,
        );
        if bytes > MAX_SEARCH_BYTES {
            return Err(O11yError::QueryBudgetExceeded {});
        }
        for value in series.values {
            let sample = MetricRangeSample {
                time_unix_millis: value.timestamp_ms.into(),
                value_bits: evaluated_bits(&value.value)?,
            };
            bytes = bytes.saturating_add(
                serde_json::to_vec(&sample)
                    .map_err(|_| unavailable())?
                    .len()
                    + 1,
            );
            if bytes > MAX_SEARCH_BYTES {
                return Err(O11yError::QueryBudgetExceeded {});
            }
            projected.samples.push(sample);
        }
        response.series.push(projected);
    }
    wire_budget(&response)?;
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use o11y_query::{ENGINE, MAPPING, MatrixSeries, MatrixValue, PROTOCOL_VERSION};
    use std::collections::BTreeMap;

    fn result() -> RangeResult {
        RangeResult {
            table_id: TableId(Uuid::from_u128(1)),
            version_id: VersionId(Uuid::from_u128(2)),
            protocol_version: PROTOCOL_VERSION,
            engine: ENGINE,
            mapping: MAPPING,
            warnings: vec!["reference warning".into()],
            infos: vec!["reference info".into()],
            matrix: vec![MatrixSeries {
                metric: BTreeMap::from([
                    ("__name__".into(), "counter_total".into()),
                    ("service".into(), "api".into()),
                ]),
                values: ["-0", "NaN", "+Inf", "-Inf", "9007199254740992"]
                    .into_iter()
                    .enumerate()
                    .map(|(i, value)| MatrixValue {
                        timestamp_ms: 1_700_000_000_001 + i as i64,
                        value: value.into(),
                    })
                    .collect(),
            }],
        }
    }
    #[test]
    fn evaluated_wire_retains_milliseconds_float_bits_labels_and_annotations() {
        let response = range_response(result()).unwrap();
        assert_eq!(response.warnings, ["reference warning"]);
        assert_eq!(response.infos, ["reference info"]);
        assert_eq!(response.series[0].labels[0].name, "__name__");
        let values = &response.series[0].samples;
        assert_eq!(values[0].time_unix_millis.0, 1_700_000_000_001);
        assert_eq!(values[0].value_bits.0.0, (-0_f64).to_bits());
        assert!(f64::from_bits(values[1].value_bits.0.0).is_nan());
        assert_eq!(values[2].value_bits.0.0, f64::INFINITY.to_bits());
        assert_eq!(values[3].value_bits.0.0, f64::NEG_INFINITY.to_bits());
        let json = serde_json::to_value(&response).unwrap();
        assert_eq!(
            json["series"][0]["samples"][0]["timeUnixMillis"],
            "1700000000001"
        );
        assert_eq!(
            json["series"][0]["samples"][0]["valueBits"],
            "9223372036854775808"
        );
        let decoded: QueryMetricRangeResponse = serde_json::from_value(json).unwrap();
        assert_eq!(decoded, response);
    }
    #[test]
    fn evaluated_math_is_never_returned_as_truncated_success() {
        let mut large = result();
        large.matrix[0]
            .metric
            .insert("large".into(), "x".repeat(MAX_SEARCH_BYTES));
        assert!(matches!(
            range_response(large),
            Err(O11yError::QueryBudgetExceeded {})
        ));
        let mut corrupt = result();
        corrupt.matrix[0].values[0].value = "not-a-reference-value".into();
        assert!(matches!(
            range_response(corrupt),
            Err(O11yError::Unavailable {})
        ));
        let mut empty = result();
        empty.matrix.clear();
        assert!(range_response(empty).unwrap().series.is_empty());
    }
    #[test]
    fn query_failures_keep_distinct_typed_public_meaning() {
        assert!(matches!(
            query_error(QueryError::BudgetExceeded),
            O11yError::QueryBudgetExceeded {}
        ));
        assert!(matches!(
            query_error(QueryError::Unsupported),
            O11yError::UnsupportedQuery {}
        ));
        assert!(matches!(
            query_error(QueryError::NotFound),
            O11yError::NotFound {}
        ));
        assert!(matches!(
            query_error(QueryError::DeadlineExceeded),
            O11yError::DeadlineExceeded {}
        ));
        for value in [QueryError::Corrupt, QueryError::Unavailable] {
            assert!(matches!(query_error(value), O11yError::Unavailable {}));
        }
    }
}
