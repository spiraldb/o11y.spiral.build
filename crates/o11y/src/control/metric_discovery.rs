//! Native metadata discovery is resource-scoped and independent of evaluator availability.
use o11y_api::objects::{MetricDiscoveryTruncation, MetricNameDescriptor};
use o11y_storage::{
    DiscoverMetricsRequest, DiscoverMetricsResult, MetricDiscoveryLimit,
    MetricFamily as NativeFamily, SpiralMetricsDiscovery,
};

use super::*;

const MAX_DISCOVERY_BYTES: usize = 1024 * 1024;
impl ControlPlane {
    pub(super) async fn discover_metric_names_inner(
        &self,
        auth: AuthHeader,
        id: SinkId,
        request: DiscoverMetricNamesRequest,
    ) -> ControlResult<DiscoverMetricNamesResponse> {
        let request = discovery_request(request)?;
        let (_context, project, source) = self.metric_source(&auth, id).await?;
        let discovery = SpiralMetricsDiscovery::new(
            project,
            source.branch,
            source.path,
            source.binding.installation,
            source.binding.table_id,
        )
        .map_err(domain_error)?;
        discovery_response(
            discovery
                .discover(&source.snapshot, request)
                .await
                .map_err(domain_error)?,
        )
    }
}
fn discovery_request(request: DiscoverMetricNamesRequest) -> ControlResult<DiscoverMetricsRequest> {
    let request = DiscoverMetricsRequest {
        start_time_unix_nanos: request.start_time_unix_nano.0,
        end_time_unix_nanos: request.end_time_unix_nano.0,
        service_name: request.service_name,
        name_prefix: request.name_prefix,
        max_definitions: usize::try_from(request.limit.unwrap_or(50)).map_err(|_| invalid())?,
        max_rows: 100_000,
        max_response_bytes: MAX_DISCOVERY_BYTES,
        deadline: Instant::now() + Duration::from_secs(20),
    };
    request.validate().map_err(domain_error)?;
    Ok(request)
}
fn native_family(family: NativeFamily) -> MetricFamily {
    match family {
        NativeFamily::Gauge => MetricFamily::Gauge,
        NativeFamily::Sum => MetricFamily::Sum,
        NativeFamily::Histogram => MetricFamily::Histogram,
        NativeFamily::ExponentialHistogram => MetricFamily::ExponentialHistogram,
        NativeFamily::Summary => MetricFamily::Summary,
    }
}
fn discovery_response(result: DiscoverMetricsResult) -> ControlResult<DiscoverMetricNamesResponse> {
    let mut response = DiscoverMetricNamesResponse {
        table_id: result.table_id.0,
        version_id: result.version_id.0,
        definitions: Vec::new(),
        inspected_rows: u32::try_from(result.inspected_rows).map_err(|_| unavailable())?,
        truncation: result.truncation.map(|value| match value {
            MetricDiscoveryLimit::Rows => MetricDiscoveryTruncation::Rows,
            MetricDiscoveryLimit::Definitions => MetricDiscoveryTruncation::Definitions,
            MetricDiscoveryLimit::ResponseBytes => MetricDiscoveryTruncation::ResponseBytes,
        }),
    };
    let mut bytes = serde_json::to_vec(&response)
        .map_err(|_| unavailable())?
        .len();
    for definition in result.definitions {
        let definition = MetricNameDescriptor {
            metric_name: definition.name,
            unit: definition.unit,
            family: native_family(definition.family),
            aggregation_temporality: definition.aggregation_temporality,
            is_monotonic: definition.is_monotonic,
        };
        bytes = bytes.saturating_add(
            serde_json::to_vec(&definition)
                .map_err(|_| unavailable())?
                .len()
                + 1,
        );
        if bytes > MAX_DISCOVERY_BYTES - 256 {
            response.truncation = Some(MetricDiscoveryTruncation::ResponseBytes);
            break;
        }
        response.definitions.push(definition);
    }
    if serde_json::to_vec(&response)
        .map_err(|_| unavailable())?
        .len()
        > MAX_DISCOVERY_BYTES
    {
        return Err(unavailable());
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use o11y_storage::MetricDefinitionRow;

    fn request() -> DiscoverMetricNamesRequest {
        DiscoverMetricNamesRequest {
            start_time_unix_nano: 1_u64.into(),
            end_time_unix_nano: 100_u64.into(),
            name_prefix: Some("r%_\\雪".into()),
            service_name: Some(" checkout ".into()),
            limit: None,
        }
    }
    #[test]
    fn wire_request_preserves_literal_filters_and_rejects_invalid_bounds() {
        let value = discovery_request(request()).unwrap();
        assert_eq!(value.name_prefix.as_deref(), Some("r%_\\雪"));
        assert_eq!(value.service_name.as_deref(), Some(" checkout "));
        assert_eq!(value.max_definitions, 50);
        for limit in [-1, 0, 201] {
            let mut value = request();
            value.limit = Some(limit);
            assert!(matches!(
                discovery_request(value),
                Err(O11yError::InvalidArgument {})
            ));
        }
        for (start, end) in [(1, 1), (2, 1), (0, 7 * 24 * 3600 * 1_000_000_000 + 1)] {
            let mut value = request();
            value.start_time_unix_nano = start.into();
            value.end_time_unix_nano = end.into();
            assert!(matches!(
                discovery_request(value),
                Err(O11yError::InvalidArgument {})
            ));
        }
    }
    #[test]
    fn generated_discovery_response_preserves_variants_and_final_escaped_byte_limit() {
        let mut result = DiscoverMetricsResult {
            table_id: TableId(Uuid::from_u128(1)),
            version_id: VersionId(Uuid::from_u128(2)),
            definitions: vec![MetricDefinitionRow {
                name: "latency".into(),
                unit: "ms".into(),
                family: NativeFamily::Histogram,
                aggregation_temporality: Some(2),
                is_monotonic: None,
            }],
            inspected_rows: 3,
            truncation: Some(MetricDiscoveryLimit::Rows),
        };
        let response = discovery_response(result.clone()).unwrap();
        assert_eq!(response.definitions[0].family, MetricFamily::Histogram);
        assert_eq!(response.definitions[0].aggregation_temporality, Some(2));
        assert_eq!(response.inspected_rows, 3);
        assert_eq!(response.truncation, Some(MetricDiscoveryTruncation::Rows));
        result.definitions.push(MetricDefinitionRow {
            name: "large".into(),
            unit: "\u{0001}".repeat(MAX_DISCOVERY_BYTES),
            family: NativeFamily::Gauge,
            aggregation_temporality: None,
            is_monotonic: None,
        });
        let response = discovery_response(result).unwrap();
        assert_eq!(response.definitions.len(), 1);
        assert_eq!(
            response.truncation,
            Some(MetricDiscoveryTruncation::ResponseBytes)
        );
        assert!(serde_json::to_vec(&response).unwrap().len() < MAX_DISCOVERY_BYTES);
    }
}
