//! Native metadata discovery is resource-scoped and independent of evaluator availability.
use o11y_api::objects::MetricDiscoveryTruncation;
use o11y_storage::{
    DiscoverMetricsRequest, DiscoverMetricsResult, MetricDiscoveryLimit, SpiralMetricsDiscovery,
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
        let (project, source) = self.metric_source(&auth, id).await?;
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
        max_names: usize::try_from(request.limit.unwrap_or(50)).map_err(|_| invalid())?,
        max_response_bytes: MAX_DISCOVERY_BYTES,
        deadline: Instant::now() + Duration::from_secs(20),
    };
    request.validate().map_err(domain_error)?;
    Ok(request)
}
fn discovery_response(result: DiscoverMetricsResult) -> ControlResult<DiscoverMetricNamesResponse> {
    let mut response = DiscoverMetricNamesResponse {
        table_id: result.table_id.0,
        version_id: result.version_id.0,
        names: Vec::new(),
        truncation: result.truncation.map(|value| match value {
            MetricDiscoveryLimit::Names => MetricDiscoveryTruncation::Names,
            MetricDiscoveryLimit::ResponseBytes => MetricDiscoveryTruncation::ResponseBytes,
        }),
    };
    let mut bytes = serde_json::to_vec(&response)
        .map_err(|_| unavailable())?
        .len();
    for name in result.names {
        // The escaped name and its separator.
        bytes =
            bytes.saturating_add(serde_json::to_vec(&name).map_err(|_| unavailable())?.len() + 1);
        if bytes > MAX_DISCOVERY_BYTES - 256 {
            response.truncation = Some(MetricDiscoveryTruncation::ResponseBytes);
            break;
        }
        response.names.push(name);
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(value.max_names, 50);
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
    fn discovery_response_keeps_truncation_and_the_final_byte_bound() {
        let mut result = DiscoverMetricsResult {
            table_id: TableId(Uuid::from_u128(1)),
            version_id: VersionId(Uuid::from_u128(2)),
            names: vec!["latency".into()],
            truncation: Some(MetricDiscoveryLimit::Names),
        };
        let response = discovery_response(result.clone()).unwrap();
        assert_eq!(response.names, ["latency"]);
        assert_eq!(response.truncation, Some(MetricDiscoveryTruncation::Names));
        result
            .names
            .push("\u{0001}".repeat(MAX_DISCOVERY_BYTES / 6));
        result.truncation = None;
        let response = discovery_response(result).unwrap();
        assert_eq!(response.names, ["latency"]);
        assert_eq!(
            response.truncation,
            Some(MetricDiscoveryTruncation::ResponseBytes)
        );
        assert!(serde_json::to_vec(&response).unwrap().len() < MAX_DISCOVERY_BYTES);
    }
}
