use super::*;

fn request() -> SearchMetricPointsRequest {
    SearchMetricPointsRequest {
        metric_name: Some("requests".into()),
        series_key: None,
        start_time_unix_nano: 1_u64.into(),
        end_time_unix_nano: 100_u64.into(),
        service_name: None,
        limit: Some(10),
    }
}
pub(super) async fn completed_metrics(fixture: &Fixture) -> NamedSink {
    let mut named = fixture.named[1].clone();
    let target = fixture.named[2].sink.snapshot.destinations[0].clone();
    named.metrics_binding = fixture.named[2].logs_binding.clone();
    named.sink.snapshot.destinations.push(SignalDestination {
        signal: Signal::Metrics,
        table_id: target.table_id,
        processing: ProcessingRevision {
            schema: METRICS_SCHEMA_V1,
            processor: METRICS_PROCESSOR_V1,
        },
    });
    fixture
        .db
        .installation(scope())
        .replace(named)
        .await
        .unwrap()
}
#[tokio::test]
async fn metrics_enable_retries_and_mutations_recheck_all_destinations() {
    let fixture = Fixture::new().await;
    let original = fixture.named[1].clone();
    let id = original.sink.snapshot.reference.id.clone();
    let enabled = completed_metrics(&fixture).await;
    for revision in [1, 2] {
        let result = fixture
            .client
            .enable_metrics(
                auth("delegate-a"),
                id.clone(),
                EnableMetricsRequest {
                    expected_revision: SinkRevision(revision.into()),
                },
            )
            .await
            .unwrap();
        assert_eq!(result.revision, SinkRevision(2.into()));
        assert_eq!(
            result.logs_table_id,
            original.sink.snapshot.destinations[0].table_id.0
        );
        assert_eq!(
            result.metrics.unwrap().table_id,
            fixture.named[2].sink.snapshot.destinations[0].table_id.0
        );
    }
    assert_eq!(
        fixture
            .db
            .directory()
            .retained_named(original.sink.snapshot.reference.clone())
            .await
            .unwrap(),
        original
    );
    let mut edited = enabled.clone();
    edited.name = "edited after metrics enable".into();
    let edited = fixture
        .db
        .installation(scope())
        .replace(edited)
        .await
        .unwrap();
    assert_eq!(
        error_status(
            fixture
                .client
                .enable_metrics(
                    auth("delegate-a"),
                    id.clone(),
                    EnableMetricsRequest {
                        expected_revision: SinkRevision(1.into())
                    }
                )
                .await
        ),
        409
    );
    assert_eq!(
        error_status(
            fixture
                .client
                .enable_metrics(
                    auth("delegate-b"),
                    id.clone(),
                    EnableMetricsRequest {
                        expected_revision: edited.sink.snapshot.reference.revision.clone()
                    }
                )
                .await
        ),
        404
    );
    let metric_table = &fixture.named[2].sink.snapshot.destinations[0].table_id;
    Mock::given(method("GET"))
        .and(path(format!(
            "/api/tables/{metric_table}/versions/{}",
            fixture.versions[2]
        )))
        .and(header("authorization", "Bearer delegate-a"))
        .respond_with(ResponseTemplate::new(404))
        .with_priority(1)
        .mount(&fixture.platform)
        .await;
    assert_eq!(
        error_status(
            fixture
                .client
                .get_sink(auth("delegate-a"), id.clone())
                .await
        ),
        404
    );
    assert_eq!(
        error_status(
            fixture
                .client
                .enable_metrics(
                    auth("delegate-a"),
                    id.clone(),
                    EnableMetricsRequest {
                        expected_revision: edited.sink.snapshot.reference.revision.clone()
                    }
                )
                .await
        ),
        404
    );
    assert_eq!(
        error_status(
            fixture
                .client
                .update_sink(
                    auth("delegate-a"),
                    id.clone(),
                    UpdateSinkRequest {
                        expected_revision: edited.sink.snapshot.reference.revision,
                        name: "cannot edit hidden metrics".into(),
                        allowed_producer_ids: vec![],
                        lifecycle: EditableSinkLifecycle::Active
                    }
                )
                .await
        ),
        404
    );
    assert_eq!(
        error_status(
            fixture
                .client
                .search_metric_points(auth("delegate-a"), id, request())
                .await
        ),
        404
    );
}
#[tokio::test]
async fn metrics_configuration_cas_uses_real_pg_and_generated_clients() {
    let fixture = Fixture::new().await;
    let enabled = completed_metrics(&fixture).await;
    let id = enabled.sink.snapshot.reference.id.clone();
    let request = UpdateSinkRequest {
        expected_revision: enabled.sink.snapshot.reference.revision.clone(),
        name: "metrics CAS".into(),
        allowed_producer_ids: vec![],
        lifecycle: EditableSinkLifecycle::Suspended,
    };
    let (first, second) = tokio::join!(
        fixture
            .client
            .update_sink(auth("delegate-a"), id.clone(), request.clone()),
        fixture
            .client
            .update_sink(auth("delegate-a"), id.clone(), request)
    );
    assert_eq!(usize::from(first.is_ok()) + usize::from(second.is_ok()), 1);
    assert_eq!(
        error_status(if first.is_err() { first } else { second }),
        409
    );
    let current = fixture.db.installation(scope()).named(id).await.unwrap();
    assert_eq!(
        current.sink.snapshot.reference.revision,
        SinkRevision(3.into())
    );
    assert_eq!(current.metrics_binding, enabled.metrics_binding);
    assert_eq!(
        fixture
            .db
            .directory()
            .retained_named(enabled.sink.snapshot.reference.clone())
            .await
            .unwrap(),
        enabled
    );
}
#[tokio::test]
async fn adding_another_signal_does_not_make_a_prior_enable_retry_exact() {
    let fixture = Fixture::new().await;
    let mut named = fixture.named[1].clone();
    let id = named.sink.snapshot.reference.id.clone();
    named.traces_binding = fixture.named[2].logs_binding.clone();
    let target = fixture.named[2].sink.snapshot.destinations[0].clone();
    named.sink.snapshot.destinations.push(SignalDestination {
        signal: Signal::Traces,
        table_id: target.table_id.clone(),
        processing: ProcessingRevision {
            schema: TRACES_SCHEMA_V1,
            processor: TRACES_PROCESSOR_V1,
        },
    });
    let traces = fixture
        .db
        .installation(scope())
        .replace(named)
        .await
        .unwrap();
    let mut metrics = traces.clone();
    metrics.metrics_binding = fixture.named[0].logs_binding.clone();
    metrics.sink.snapshot.destinations.push(SignalDestination {
        signal: Signal::Metrics,
        table_id: fixture.named[0].sink.snapshot.destinations[0]
            .table_id
            .clone(),
        processing: ProcessingRevision {
            schema: METRICS_SCHEMA_V1,
            processor: METRICS_PROCESSOR_V1,
        },
    });
    let metric_target = &fixture.named[0].sink.snapshot.destinations[0].table_id;
    Mock::given(method("GET"))
        .and(path(format!(
            "/api/tables/{metric_target}/versions/{}",
            fixture.versions[0]
        )))
        .and(header("authorization", "Bearer delegate-a"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(ReadVersionResponse {
                parent_version_id: None,
                project_id: PROJECT.into(),
                root_uri: "s3://fixture/root".into(),
                seq_no: 1_u64.into(),
                state: None,
            }),
        )
        .with_priority(1)
        .mount(&fixture.platform)
        .await;
    let metrics = fixture
        .db
        .installation(scope())
        .replace(metrics)
        .await
        .unwrap();
    let result = fixture
        .client
        .enable_metrics(
            auth("delegate-a"),
            id.clone(),
            EnableMetricsRequest {
                expected_revision: SinkRevision(2.into()),
            },
        )
        .await
        .unwrap();
    assert_eq!(result.revision, SinkRevision(3.into()));
    assert!(result.traces.is_some() && result.metrics.is_some());
    assert_eq!(
        error_status(
            fixture
                .client
                .enable_traces(
                    auth("delegate-a"),
                    id,
                    EnableTracesRequest {
                        expected_revision: SinkRevision(2.into())
                    }
                )
                .await
        ),
        409
    );
    assert_eq!(
        fixture
            .db
            .directory()
            .retained_named(traces.sink.snapshot.reference.clone())
            .await
            .unwrap(),
        traces
    );
    assert_eq!(
        fixture
            .db
            .directory()
            .retained_named(metrics.sink.snapshot.reference.clone())
            .await
            .unwrap(),
        metrics
    );
}
#[tokio::test]
async fn metric_request_validation_precedes_platform_queries() {
    let fixture = Fixture::new().await;
    let id = fixture.named[1].sink.snapshot.reference.id.clone();
    let mut invalid_requests = Vec::new();
    let mut bad = request();
    bad.metric_name = None;
    invalid_requests.push(bad);
    let mut bad = request();
    bad.series_key = Some(hex_id(b"o11y/otel-series/v1\0"));
    invalid_requests.push(bad);
    for name in ["".into(), "x".repeat(1025)] {
        let mut bad = request();
        bad.metric_name = Some(name);
        invalid_requests.push(bad);
    }
    for key in [
        "a".into(),
        "00".into(),
        hex_id(b"o11y/otel-series/v1\0").to_uppercase(),
        "00".repeat(65537),
    ] {
        let mut bad = request();
        bad.metric_name = None;
        bad.series_key = Some(key);
        invalid_requests.push(bad);
    }
    for limit in [0, -1, 1001] {
        let mut bad = request();
        bad.limit = Some(limit);
        invalid_requests.push(bad);
    }
    let mut bad = request();
    bad.end_time_unix_nano = bad.start_time_unix_nano;
    invalid_requests.push(bad);
    let mut bad = request();
    bad.service_name = Some(String::new());
    invalid_requests.push(bad);
    for request in invalid_requests {
        assert_eq!(
            error_status(
                fixture
                    .client
                    .search_metric_points(auth("delegate-a"), id.clone(), request)
                    .await
            ),
            400
        );
    }
    let stray: Vec<String> = fixture
        .platform
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|request| format!("{} {}", request.method, request.url.path()))
        .collect();
    assert!(
        stray.is_empty(),
        "invalid selectors/bounds must not reach platform query or resource APIs: {stray:?}"
    );
    let mut exact = request();
    exact.metric_name = None;
    exact.series_key = Some(hex_id(b"o11y/otel-series/v1\0"));
    assert!(matches!(
        metric_request(exact).unwrap().selection,
        MetricSelection::SeriesKey(_)
    ));
}
fn row() -> MetricPointRow {
    MetricPointRow {
        metric_name: "wire".into(),
        unit: String::new(),
        description: String::new(),
        family: 0,
        aggregation_temporality: None,
        is_monotonic: None,
        start_time_unix_nano: 1,
        time_unix_nano: 2,
        ingested_at_unix_nano: 3,
        flags: 0,
        value_int: None,
        value_double: None,
        count: None,
        sum: None,
        min: None,
        max: None,
        series_key: b"o11y/otel-series/v1\0".to_vec(),
        descriptor_key: Vec::new(),
        point_proto: Vec::new(),
        metric_descriptor_proto: Vec::new(),
        resource_proto: None,
        scope_proto: None,
        resource_schema_url: String::new(),
        scope_schema_url: String::new(),
        service_name: None,
    }
}
#[test]
fn generated_metric_wire_preserves_i64_extremes_float_bits_and_stale_absence() {
    for value in [i64::MIN, i64::MAX] {
        let mut row = row();
        row.value_int = Some(value);
        let wire = metric_point(row).unwrap();
        let json = serde_json::to_value(&wire).unwrap();
        assert_eq!(json["valueInt"], value.to_string());
        let decoded: MetricPoint = serde_json::from_value(json).unwrap();
        assert_eq!(decoded.value_int.unwrap().0, value);
    }
    for bits in [
        0x7ff8_0000_0000_0042,
        f64::INFINITY.to_bits(),
        f64::NEG_INFINITY.to_bits(),
        (-0.0_f64).to_bits(),
    ] {
        let mut row = row();
        row.value_double = Some(f64::from_bits(bits));
        row.sum = Some(f64::from_bits(bits));
        row.min = Some(f64::from_bits(bits));
        row.max = Some(f64::from_bits(bits));
        let wire = metric_point(row).unwrap();
        let json = serde_json::to_value(&wire).unwrap();
        for field in ["valueDoubleBits", "sumBits", "minBits", "maxBits"] {
            assert_eq!(json[field], bits.to_string());
        }
        let decoded: MetricPoint = serde_json::from_value(json).unwrap();
        assert_eq!(decoded.value_double_bits.unwrap().0.0, bits);
        assert_eq!(decoded.sum_bits.unwrap().0.0, bits);
        assert_eq!(decoded.min_bits.unwrap().0.0, bits);
        assert_eq!(decoded.max_bits.unwrap().0.0, bits);
    }
    let mut stale = row();
    stale.flags = 1;
    let wire = metric_point(stale).unwrap();
    let json = serde_json::to_value(&wire).unwrap();
    assert_eq!(json["flags"], 1);
    assert!(json.get("valueInt").is_none() && json.get("valueDoubleBits").is_none());
    let mut unknown = row();
    unknown.family = 99;
    assert!(matches!(
        metric_point(unknown),
        Err(O11yError::Unavailable {})
    ));
}
#[test]
fn final_metric_json_budget_accounts_for_escaping_and_generated_metadata() {
    let mut large = row();
    large.description = "\"\\\n".repeat(MAX_SEARCH_BYTES / 6);
    let result = SearchMetricsResult {
        table_id: TableId(Uuid::new_v4()),
        version_id: VersionId(Uuid::new_v4()),
        points: vec![row(), large],
        truncation: None,
    };
    let response = metric_response(result).unwrap();
    assert_eq!(response.points.len(), 1);
    assert_eq!(response.truncation, Some(MetricTruncation::ResponseBytes));
    assert!(serde_json::to_vec(&response).unwrap().len() <= MAX_SEARCH_BYTES);
}

#[tokio::test]
async fn evaluated_routes_conceal_resources_before_exposing_missing_worker_configuration() {
    let fixture = Fixture::new().await;
    let before = fixture.named[1].sink.snapshot.reference.id.clone();
    let definition = || DescribeMetricRequest {
        metric_name: "requests".into(),
        service_name: None,
    };
    assert_eq!(
        error_status(
            fixture
                .client
                .describe_metric(auth("delegate-a"), before.clone(), definition())
                .await
        ),
        404
    );
    let named = completed_metrics(&fixture).await;
    let id = named.sink.snapshot.reference.id;
    assert_eq!(
        error_status(
            fixture
                .client
                .describe_metric(auth("delegate-a"), id.clone(), definition())
                .await
        ),
        503
    );
    for hidden in [id.clone(), SinkId(Uuid::new_v4())] {
        assert_eq!(
            error_status(
                fixture
                    .client
                    .describe_metric(auth("delegate-b"), hidden.clone(), definition())
                    .await
            ),
            404
        );
        assert_eq!(
            error_status(
                fixture
                    .client
                    .query_metric_range(
                        auth("delegate-b"),
                        hidden,
                        QueryMetricRangeRequest {
                            service_name: None,
                            metric_name: "requests".into(),
                            query: "rate(requests_total[5m])".into(),
                            start_time_unix_millis: 1_i64.into(),
                            end_time_unix_millis: 100_i64.into(),
                            step_millis: 1_i64.into(),
                        }
                    )
                    .await
            ),
            404
        );
    }
    let metric_table = &fixture.named[2].sink.snapshot.destinations[0].table_id;
    Mock::given(method("GET"))
        .and(path(format!(
            "/api/tables/{metric_table}/versions/{}",
            fixture.versions[2]
        )))
        .and(header("authorization", "Bearer delegate-a"))
        .respond_with(ResponseTemplate::new(404))
        .with_priority(1)
        .mount(&fixture.platform)
        .await;
    assert_eq!(
        error_status(
            fixture
                .client
                .describe_metric(auth("delegate-a"), id, definition())
                .await
        ),
        404
    );
}

#[tokio::test]
async fn discovery_routes_recheck_delegated_visibility_before_reading_native_columns() {
    let fixture = Fixture::new().await;
    let named = completed_metrics(&fixture).await;
    let id = named.sink.snapshot.reference.id;
    let request = || DiscoverMetricNamesRequest {
        start_time_unix_nano: 1_u64.into(),
        end_time_unix_nano: 100_u64.into(),
        name_prefix: Some("cpu".into()),
        service_name: Some(" checkout ".into()),
        limit: Some(100),
    };
    let series = || SearchMetricSeriesRequest {
        metric_name: "cpu".into(),
        start_time_unix_nano: 1_u64.into(),
        end_time_unix_nano: 100_u64.into(),
        service_name: None,
        filters: Vec::new(),
    };
    let timeseries = || QueryMetricTimeseriesRequest {
        metric_name: "cpu".into(),
        start_time_unix_nano: 1_u64.into(),
        end_time_unix_nano: 100_000_000_000_u64.into(),
        interval_nanos: None,
        service_name: None,
        filters: Vec::new(),
        group_by: Vec::new(),
        time_aggregation: None,
        space_aggregation: None,
    };
    for hidden in [id.clone(), SinkId(Uuid::new_v4())] {
        let client = &fixture.client;
        let statuses = [
            error_status(
                client
                    .discover_metric_names(auth("delegate-b"), hidden.clone(), request())
                    .await,
            ),
            error_status(
                client
                    .search_metric_series(auth("delegate-b"), hidden.clone(), series())
                    .await,
            ),
            error_status(
                client
                    .query_metric_timeseries(auth("delegate-b"), hidden, timeseries())
                    .await,
            ),
        ];
        assert_eq!(statuses, [404; 3]);
    }
    assert_eq!(
        error_status(
            fixture
                .client
                .discover_metric_names(
                    auth("delegate-a"),
                    fixture.named[2].sink.snapshot.reference.id.clone(),
                    request()
                )
                .await
        ),
        404
    );
    let metric_table = &fixture.named[2].sink.snapshot.destinations[0].table_id;
    Mock::given(method("GET"))
        .and(path(format!(
            "/api/tables/{metric_table}/versions/{}",
            fixture.versions[2]
        )))
        .and(header("authorization", "Bearer delegate-a"))
        .respond_with(ResponseTemplate::new(404))
        .with_priority(1)
        .mount(&fixture.platform)
        .await;
    assert_eq!(
        error_status(
            fixture
                .client
                .discover_metric_names(auth("delegate-a"), id, request())
                .await
        ),
        404
    );
}
