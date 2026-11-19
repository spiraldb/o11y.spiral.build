//! Unknown customer expressions must not block unrelated app projections.
use std::collections::HashMap;

use super::*;
use arrow_array::{ArrayRef, BooleanArray, RecordBatch, StringArray, UInt8Array, UInt64Array};
use futures::{StreamExt, TryStreamExt, stream};
use spiral::api::scandal::{
    MergeAggregateRequest, PlanScanRequest, PlannedSplit, ReadScanRequest, RowRange, Split,
    TableDescription,
};
use spiral::emit::{OTHER_COLUMN, ROWS_COLUMN};
use spiral::scandal::{
    SplitBatch,
    wire::{ARROW_STREAM, attach_progress, encode_ipc, read_scan_schema},
};
use spiral_contract::header::decode_header_request;

fn description(required: bool) -> TableDescription {
    let mut fields = logs_schema().fields().to_vec();
    if required {
        let index = fields
            .iter()
            .position(|field| field.name() == "service_name")
            .unwrap();
        fields[index] = Arc::new(Field::new("service_name", DataType::Int64, true));
    }
    let tensor = DataType::Struct(
        vec![
            Field::new(
                "data",
                DataType::List(Arc::new(Field::new("item", DataType::Float32, false))),
                false,
            ),
            Field::new(
                "shape",
                DataType::FixedSizeList(Arc::new(Field::new("item", DataType::Int32, false)), 2),
                false,
            ),
        ]
        .into(),
    );
    fields.push(Arc::new(
        Field::new("customer_tensor", tensor, true).with_metadata(HashMap::from([
            (
                "ARROW:extension:name".into(),
                "arrow.variable_shape_tensor".into(),
            ),
            ("ARROW:extension:metadata".into(), "{}".into()),
        ])),
    ));
    crate::schema_fixture::table_description(&Schema::new(fields), &["customer_tensor"])
}

fn summary_request() -> SummarizeLogsRequest {
    SummarizeLogsRequest {
        start_time_unix_nano: 1_u64.into(),
        end_time_unix_nano: 10_u64.into(),
        service_name: None,
        http_method: None,
        http_status_code: None,
        minimum_severity: None,
        body_contains: None,
        resource_filters: None,
        attribute_filters: None,
        trace_id: None,
        span_id: None,
        bucket_count: None,
        exclude_own_facet_filter: None,
    }
}
fn aggregate_batch(volume: bool) -> RecordBatch {
    let groups = if volume {
        vec![
            (
                "summary_bucket",
                Arc::new(UInt64Array::from(vec![0])) as ArrayRef,
            ),
            (
                "summary_band",
                Arc::new(UInt8Array::from(vec![0])) as ArrayRef,
            ),
        ]
    } else {
        vec![(
            "service_name",
            Arc::new(StringArray::from(vec!["checkout"])) as ArrayRef,
        )]
    };
    RecordBatch::try_from_iter(groups.into_iter().chain([
        (
            ROWS_COLUMN,
            Arc::new(UInt64Array::from(vec![1])) as ArrayRef,
        ),
        (
            OTHER_COLUMN,
            Arc::new(BooleanArray::from(vec![false])) as ArrayRef,
        ),
    ]))
    .unwrap()
}
async fn response_bytes(batch: RecordBatch) -> Vec<u8> {
    let schema = read_scan_schema(batch.schema_ref());
    let framed = attach_progress(
        SplitBatch {
            batch,
            offset: 1,
            metrics: None,
        },
        &schema,
    )
    .unwrap();
    encode_ipc(schema, stream::iter([Ok(framed)]).boxed())
        .map_ok(|chunk| chunk.to_vec())
        .try_concat()
        .await
        .unwrap()
}
#[tokio::test]
async fn unrelated_opaque_derived_column_allows_search_and_summary_but_required_type_fails_before_scan()
 {
    for required in [false, true] {
        let fixture = Fixture::new_with_remote_scandal().await;
        log_columns_tests::schemas(&fixture, logs_schema(), None).await;
        Mock::given(method("POST"))
            .and(path("/tables/describe"))
            .respond_with(ResponseTemplate::new(200).set_body_json(description(required)))
            .with_priority(1)
            .mount(&fixture.platform)
            .await;
        let volume = aggregate_batch(true);
        let facet = aggregate_batch(false);
        let volume_schema = volume.schema();
        let facet_schema = facet.schema();
        Mock::given(method("POST"))
            .and(path("/scans/plan"))
            .respond_with(move |request: &MockRequest| {
                let request: PlanScanRequest = serde_json::from_slice(&request.body).unwrap();
                let aggregate = request.scan.emit.is_some();
                let is_volume = request
                    .scan
                    .projection
                    .as_ref()
                    .is_some_and(|projection| projection[0].name == "summary_bucket");
                let schema = if aggregate {
                    if is_volume {
                        &volume_schema
                    } else {
                        &facet_schema
                    }
                } else {
                    &logs_schema()
                };
                ResponseTemplate::new(200).set_body_json(ScanPlan {
                    scan_id: None,
                    info: ScanInfo {
                        schema: ArrowSchema::from_schema(schema).unwrap(),
                        filter_clauses: vec![],
                        final_schema: None,
                        source_fields: None,
                        statistics: None,
                        write_layout: None,
                    },
                    splits: if aggregate {
                        vec![PlannedSplit {
                            estimated_bytes: None,
                            estimated_rows: Some(1_u64.into()),
                            fragment_id: None,
                            ordering: None,
                            split: Split {
                                fragment: 0_u64.into(),
                                rows: RowRange {
                                    start: 0_u64.into(),
                                    end: 1_u64.into(),
                                },
                            },
                        }]
                    } else {
                        vec![]
                    },
                    metrics: None,
                })
            })
            .with_priority(1)
            .mount(&fixture.platform)
            .await;
        let volume_result = encode_ipc(volume.schema(), stream::iter([Ok(volume.clone())]).boxed())
            .map_ok(|chunk| chunk.to_vec())
            .try_concat()
            .await
            .unwrap();
        let facet_result = encode_ipc(facet.schema(), stream::iter([Ok(facet.clone())]).boxed())
            .map_ok(|chunk| chunk.to_vec())
            .try_concat()
            .await
            .unwrap();
        Mock::given(method("POST"))
            .and(path("/scans/merge-agg"))
            .respond_with(move |request: &MockRequest| {
                let request: MergeAggregateRequest = decode_header_request(
                    request
                        .headers
                        .get("scandal-request")
                        .unwrap()
                        .to_str()
                        .unwrap(),
                )
                .unwrap();
                let is_volume = request.aggregate.groups[0] == "summary_bucket";
                ResponseTemplate::new(200).set_body_raw(
                    if is_volume {
                        volume_result.clone()
                    } else {
                        facet_result.clone()
                    },
                    ARROW_STREAM,
                )
            })
            .mount(&fixture.platform)
            .await;
        let volume_bytes = response_bytes(volume).await;
        let facet_bytes = response_bytes(facet).await;
        Mock::given(method("POST"))
            .and(path("/scans/read"))
            .respond_with(move |request: &MockRequest| {
                let request: ReadScanRequest = serde_json::from_slice(&request.body).unwrap();
                let is_volume = request
                    .scan
                    .projection
                    .as_ref()
                    .is_some_and(|projection| projection[0].name == "summary_bucket");
                ResponseTemplate::new(200).set_body_raw(
                    if is_volume {
                        volume_bytes.clone()
                    } else {
                        facet_bytes.clone()
                    },
                    ARROW_STREAM,
                )
            })
            .mount(&fixture.platform)
            .await;
        let sink = fixture.named[1].sink.snapshot.reference.id.clone();
        let search = fixture
            .client
            .search_logs(auth("delegate-a"), sink.clone(), log_search())
            .await;
        let summary = fixture
            .client
            .summarize_logs(auth("delegate-a"), sink, summary_request())
            .await;
        if required {
            assert_eq!(error_status(search), 503);
            assert_eq!(error_status(summary), 503);
        } else {
            assert!(search.unwrap().rows.is_empty());
            assert_eq!(u64::from(summary.unwrap().matched_rows), 1);
        }
        let requests = fixture.platform.received_requests().await.unwrap();
        assert_eq!(
            requests
                .iter()
                .filter(|request| request.url.path() == "/scans/plan")
                .count(),
            if required { 0 } else { 3 }
        );
    }
}
