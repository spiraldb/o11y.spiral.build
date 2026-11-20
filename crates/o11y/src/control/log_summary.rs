//! Wire mapping for exact log summaries. Filters share the search request's meaning.
use std::time::{Duration, Instant};

use o11y_api::objects::{
    LogFacet, LogFacetValue, LogHttpStatusCounts, LogHttpStatusValue, LogResourceFacet,
    LogSeverityCounts, LogVolumeBucket, SummarizeLogsRequest, SummarizeLogsResponse,
};
use o11y_model::SinkRevision;
use o11y_storage::{
    LogFacetCounts, LogSeverityCounts as DomainSeverityCounts, LogSummary, ResourceStringFilter,
};

use super::{
    ControlResult, DomainSummaryRequest, domain_error, invalid, log_attributes, parse_hex_id,
};

const DEFAULT_BUCKETS: i32 = 60;
const REQUEST_DEADLINE: Duration = Duration::from_secs(20);

pub(super) fn request(request: SummarizeLogsRequest) -> ControlResult<DomainSummaryRequest> {
    let trace_id = request
        .trace_id
        .as_deref()
        .map(parse_hex_id::<16>)
        .transpose()?;
    let span_id = request
        .span_id
        .as_deref()
        .map(parse_hex_id::<8>)
        .transpose()?;
    let request = DomainSummaryRequest {
        start_time_unix_nanos: request.start_time_unix_nano.0,
        end_time_unix_nanos: request.end_time_unix_nano.0,
        service_name: request.service_name,
        http_method: request.http_method,
        http_status_code: request.http_status_code.map(|value| value.0),
        minimum_severity: request.minimum_severity,
        exclude_own_facet_filter: request.exclude_own_facet_filter.unwrap_or(false),
        body_contains: request.body_contains,
        resource_filters: request
            .resource_filters
            .unwrap_or_default()
            .into_iter()
            .map(|filter| ResourceStringFilter {
                column_name: filter.column_name,
                value: filter.value,
            })
            .collect(),
        attribute_filters: log_attributes::filters(request.attribute_filters)?,
        trace_id,
        span_id,
        bucket_count: usize::try_from(request.bucket_count.unwrap_or(DEFAULT_BUCKETS))
            .map_err(|_| invalid())?,
        deadline: Instant::now() + REQUEST_DEADLINE,
    };
    request.validate().map_err(domain_error)?;
    Ok(request)
}

pub(super) fn response(revision: SinkRevision, summary: LogSummary) -> SummarizeLogsResponse {
    let width = summary.bucket_width_nanos;
    SummarizeLogsResponse {
        sink_revision: revision,
        table_id: summary.table_id.0,
        version_id: summary.version_id.0,
        bucket_width_nanos: width.into(),
        buckets: summary
            .buckets
            .into_iter()
            .zip(0_u64..)
            .map(|(counts, index)| LogVolumeBucket {
                // Bucket starts lie inside the validated u64 window.
                start_time_unix_nano: (summary.start_time_unix_nanos + index * width).into(),
                counts: severity_counts(counts),
            })
            .collect(),
        severities: severity_counts(summary.severities),
        services: facet(summary.services),
        http_status_codes: summary.http_status_codes.map(|counts| LogHttpStatusCounts {
            values: counts
                .values
                .into_iter()
                .map(|(status_code, count)| LogHttpStatusValue {
                    status_code: status_code.map(Into::into),
                    count: count.into(),
                })
                .collect(),
            other_count: counts.other.into(),
            complete: counts.complete,
        }),
        resource_facets: summary
            .resources
            .into_iter()
            .map(|(column_name, counts)| LogResourceFacet {
                column_name,
                facet: facet(counts),
            })
            .collect(),
        matched_rows: summary.matched_rows.into(),
    }
}

fn severity_counts(counts: DomainSeverityCounts) -> LogSeverityCounts {
    LogSeverityCounts {
        unspecified: counts.unspecified.into(),
        trace: counts.trace.into(),
        debug: counts.debug.into(),
        info: counts.info.into(),
        warn: counts.warn.into(),
        error: counts.error.into(),
        fatal: counts.fatal.into(),
    }
}

fn facet(counts: LogFacetCounts) -> LogFacet {
    LogFacet {
        values: counts
            .values
            .into_iter()
            .map(|(value, count)| LogFacetValue {
                value,
                count: count.into(),
            })
            .collect(),
        other_count: counts.other.into(),
        complete: counts.complete,
    }
}

#[cfg(test)]
mod tests {
    use o11y_api::objects::O11yError;
    use o11y_model::{TableId, VersionId};
    use o11y_storage::LogHttpStatusCounts as DomainHttpStatusCounts;
    use uuid::Uuid;

    use super::*;

    fn wire() -> SummarizeLogsRequest {
        SummarizeLogsRequest {
            start_time_unix_nano: 1_000_u64.into(),
            end_time_unix_nano: 2_000_u64.into(),
            service_name: Some("".into()),
            http_method: None,
            http_status_code: None,
            minimum_severity: None,
            body_contains: None,
            resource_filters: None,
            attribute_filters: None,
            trace_id: Some("0af7651916cd43dd8448eb211c80319c".into()),
            span_id: None,
            bucket_count: None,
            exclude_own_facet_filter: None,
        }
    }

    #[test]
    fn requests_default_to_sixty_buckets_and_the_shared_filter_bounds() {
        let parsed = request(wire()).unwrap();
        assert_eq!(parsed.bucket_count, 60);
        assert!(!parsed.exclude_own_facet_filter);
        let mut explorer = wire();
        explorer.exclude_own_facet_filter = Some(true);
        assert!(request(explorer).unwrap().exclude_own_facet_filter);
        assert_eq!(parsed.service_name.as_deref(), Some(""));
        assert_eq!(parsed.trace_id.unwrap()[0], 0x0a);

        for change in [
            (|r: &mut SummarizeLogsRequest| r.bucket_count = Some(0))
                as fn(&mut SummarizeLogsRequest),
            |r| r.bucket_count = Some(241),
            |r| r.bucket_count = Some(-1),
            |r| r.trace_id = Some("00000000000000000000000000000000".into()),
            |r| r.span_id = Some("not hex".into()),
            |r| r.end_time_unix_nano = 1_000_u64.into(),
        ] {
            let mut value = wire();
            change(&mut value);
            assert!(matches!(
                request(value),
                Err(O11yError::InvalidArgument { .. })
            ));
        }
    }

    #[test]
    fn responses_place_buckets_on_the_window() {
        let summary = LogSummary {
            table_id: TableId(Uuid::nil()),
            version_id: VersionId(Uuid::nil()),
            start_time_unix_nanos: 1_000,
            bucket_width_nanos: 400,
            buckets: vec![DomainSeverityCounts::default(); 3],
            severities: DomainSeverityCounts {
                error: 2,
                ..Default::default()
            },
            services: LogFacetCounts {
                values: vec![(None, 2)],
                other: 0,
                complete: true,
            },
            http_status_codes: Some(DomainHttpStatusCounts {
                values: vec![(Some(i64::MAX), 1), (None, 1)],
                other: 0,
                complete: true,
            }),
            resources: vec![("resource_env".into(), LogFacetCounts::default())],
            matched_rows: 2,
        };
        let response = response(SinkRevision(7_u64.into()), summary);
        let starts = response
            .buckets
            .iter()
            .map(|bucket| bucket.start_time_unix_nano.0)
            .collect::<Vec<_>>();
        assert_eq!(starts, [1_000, 1_400, 1_800]);
        assert_eq!(response.severities.error.0, 2);
        assert_eq!(
            response.http_status_codes.as_ref().unwrap().values[0]
                .status_code
                .unwrap()
                .0,
            i64::MAX
        );
        assert_eq!(
            response.http_status_codes.as_ref().unwrap().values[1].status_code,
            None
        );
        assert_eq!(response.services.values[0].value, None);
        assert_eq!(response.resource_facets[0].column_name, "resource_env");
    }
}
