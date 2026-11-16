use std::time::Duration;

use arrow_array::{
    ArrayRef, BinaryArray, BooleanArray, Float64Array, Int32Array, Int64Array, StringArray,
    StructArray as ArrowStructArray, UInt32Array, UInt64Array,
};
use arrow_buffer::NullBuffer;
use arrow_schema::{DataType, Field, Schema};
use o11y_model::{
    ClientId, ContractVersion, OrgId, ProcessingRevision, SignalDestination, SinkId, SinkReference,
    SinkRevision,
};
use prost::Message;
use spiral::Client;
use std::sync::Arc;
use uuid::Uuid;
use vortex_array::arrays::bool::BoolArrayExt;
use vortex_array::arrays::{BoolArray, PrimitiveArray, StructArray, VarBinArray};
use vortex_array::expr::proto::ExprSerializeProtoExt;
use vortex_array::proto::expr::Expr;
use vortex_array::{IntoArray, VortexSessionExecute};
use vortex_arrow::ArrowSessionExt;
use vortex_session::VortexSession;

use crate::expression::DecodeVortex;

use super::*;

fn sink() -> SinkId {
    SinkId(Uuid::parse_str("01900000-0000-7000-8000-000000000001").unwrap())
}

fn request() -> SearchLogsRequest {
    SearchLogsRequest {
        start_time_unix_nanos: 10,
        end_time_unix_nanos: 20,
        service_name: Some("checkout".into()),
        http_method: None,
        http_status_code: None,
        trace_id: None,
        span_id: None,
        resource_filters: vec![],
        minimum_severity: Some(9),
        body_contains: None,
        attribute_filters: vec![],
        attribute_columns: vec![],
        max_rows: 2,
        max_response_bytes: 16 * 1024,
        deadline: Instant::now() + Duration::from_secs(30),
    }
}
fn result() -> SearchLogsResult {
    SearchLogsResult {
        table_id: TableId(Uuid::new_v4()),
        version_id: VersionId(Uuid::new_v4()),
        catalog_commit_id: ProjectCommitId::new(Uuid::now_v7()).unwrap(),
        http_columns_available: true,
        rows: vec![],
        truncation: None,
    }
}
fn batch(bodies: Vec<Option<&str>>) -> RecordBatch {
    let len = bodies.len();
    let columns: Vec<ArrayRef> = vec![
        Arc::new(UInt64Array::from(vec![11; len])),
        Arc::new(UInt64Array::from(vec![12; len])),
        Arc::new(UInt64Array::from(vec![13; len])),
        Arc::new(Int32Array::from(vec![9; len])),
        Arc::new(StringArray::from(vec!["INFO"; len])),
        Arc::new(StringArray::from(vec![Some("checkout"); len])),
        Arc::new(StringArray::from(bodies)),
        Arc::new(BinaryArray::from_iter_values(vec![vec![1_u8; 16]; len])),
        Arc::new(BinaryArray::from_iter_values(vec![vec![2_u8; 8]; len])),
        Arc::new(UInt32Array::from(vec![1; len])),
        Arc::new(StringArray::from(vec!["event"; len])),
        Arc::new(UInt64Array::from(vec![1; len])),
        Arc::new(StringArray::from(vec![None::<&str>; len])),
        Arc::new(Int64Array::from(vec![None; len])),
        Arc::new(UInt64Array::from_iter_values(
            (0..len).map(|i| (1_u64 << 53) + i as u64),
        )),
    ];
    let fields = COLUMNS
        .iter()
        .chain([&ROW_ID_COLUMN])
        .zip(&columns)
        .map(|(name, array)| Field::new(*name, array.data_type().clone(), true))
        .collect::<Vec<_>>();
    RecordBatch::try_new(Arc::new(Schema::new(fields)), columns).unwrap()
}

#[test]
fn actual_public_expression_kernels_enforce_time_service_and_severity_before_limit() {
    let options = scan_options(&request(), &sink(), &[], true).unwrap();
    assert_eq!(options.limit, Some(3));
    assert_eq!(options.row_id_column.as_deref(), Some(ROW_ID_COLUMN));
    assert!(
        options
            .columns
            .unwrap()
            .iter()
            .all(|name| !name.ends_with("_proto"))
    );
    let array = StructArray::from_fields(&[
        (
            "time_unix_nano",
            PrimitiveArray::from_iter([9_u64, 10, 19, 20, 11, 11, 11]).into_array(),
        ),
        (
            "observed_time_unix_nano",
            PrimitiveArray::from_iter([0_u64; 7]).into_array(),
        ),
        (
            "ingested_at_unix_nano",
            PrimitiveArray::from_iter([0_u64; 7]).into_array(),
        ),
        (
            "severity_number",
            PrimitiveArray::from_iter([9_i32, 9, 10, 10, 8, 9, 9]).into_array(),
        ),
        (
            "service_name",
            VarBinArray::from(vec![
                "checkout", "checkout", "checkout", "checkout", "checkout", "other", "checkout",
            ])
            .into_array(),
        ),
        (
            "sink_id",
            VarBinArray::from(vec![
                sink().to_string(),
                sink().to_string(),
                sink().to_string(),
                sink().to_string(),
                sink().to_string(),
                sink().to_string(),
                "foreign-sink".into(),
            ])
            .into_array(),
        ),
    ])
    .unwrap()
    .into_array();
    let session = VortexSession::empty();
    let expression = options.filter.unwrap().to_vortex(&session).unwrap();
    let mut ctx = session.create_execution_ctx();
    let actual = array
        .apply(&expression)
        .unwrap()
        .execute::<BoolArray>(&mut ctx)
        .unwrap();
    assert_eq!(
        actual.to_bit_buffer(),
        BoolArray::from_iter([false, true, true, false, false, false, false]).to_bit_buffer()
    );
}

#[test]
fn body_contains_is_explicitly_literal_and_parameters_never_become_syntax() {
    let mut request = request();
    request.body_contains = Some(".*' OR true --".into());
    let expression = scan_options(&request, &sink(), &[], true)
        .unwrap()
        .filter
        .unwrap();
    let proto = Expr::decode(expression.to_bytes().unwrap().as_slice()).unwrap();
    let contains = &proto.children[1];
    assert_eq!(contains.id, "spql.str.contains");
    assert_eq!(contains.children.len(), 2);
    assert_eq!(
        contains.children[1],
        lit(".*' OR true --").serialize_proto().unwrap()
    );
}

#[test]
fn rows_and_byte_limits_are_honest_and_do_not_allocate_oversized_output() {
    let request = SearchLogsRequest {
        max_rows: 2_000,
        max_response_bytes: MAX_RESPONSE_BYTES,
        ..request()
    };
    request.validate().unwrap();
    let mut output = result();
    let mut bytes = RESPONSE_OVERHEAD;
    let mut bodies = vec![Some("short body"); 2_000];
    bodies[1] = None;
    assert!(!consume_batch(&mut output, &batch(bodies), &request, &mut bytes, &[]).unwrap());
    assert_eq!(output.rows.len(), 2_000);
    assert_eq!(output.truncation, None);
    assert_eq!(output.rows[1].body_text, None);
    assert_eq!(output.rows[1].row_id, (1_u64 << 53) + 1);
    assert!(
        consume_batch(
            &mut output,
            &batch(vec![Some("extra")]),
            &request,
            &mut bytes,
            &[]
        )
        .unwrap()
    );
    assert_eq!(output.truncation, Some(LogSearchLimit::Rows));
    assert_eq!(output.rows.len(), 2_000);
    let mut output = result();
    let mut bytes = RESPONSE_OVERHEAD;
    let mut tight = request.clone();
    tight.max_response_bytes = RESPONSE_OVERHEAD + 1;
    assert!(
        consume_batch(
            &mut output,
            &batch(vec![Some("\\\"\nlarge")]),
            &tight,
            &mut bytes,
            &[]
        )
        .unwrap()
    );
    assert!(output.rows.is_empty());
    assert_eq!(output.truncation, Some(LogSearchLimit::ResponseBytes));
}

#[test]
fn invalid_bounds_filters_and_expired_deadlines_fail_closed() {
    let good = request();
    good.validate().unwrap();
    let mut exact_empty_service = good.clone();
    exact_empty_service.service_name = Some(String::new());
    exact_empty_service.validate().unwrap();
    exact_empty_service.body_contains = Some(String::new());
    assert_eq!(exact_empty_service.validate(), Err(DomainError::Invalid));
    let mut oversized_service = good.clone();
    oversized_service.service_name = Some("é".repeat(513));
    assert_eq!(oversized_service.validate(), Err(DomainError::Invalid));
    let mut bad = good.clone();
    bad.end_time_unix_nanos = bad.start_time_unix_nanos;
    assert_eq!(bad.validate(), Err(DomainError::Invalid));
    let mut bad = good.clone();
    bad.max_rows = 0;
    assert_eq!(bad.validate(), Err(DomainError::Invalid));
    bad.max_rows = 2_001;
    assert_eq!(bad.validate(), Err(DomainError::Invalid));
    let mut bad = good.clone();
    bad.body_contains = Some(String::new());
    assert_eq!(bad.validate(), Err(DomainError::Invalid));
    let mut bad = good.clone();
    bad.minimum_severity = Some(25);
    assert_eq!(bad.validate(), Err(DomainError::Invalid));
    let mut bad = good;
    bad.deadline = Instant::now() - Duration::from_secs(1);
    assert_eq!(bad.validate(), Err(DomainError::DeadlineExceeded));
}

#[test]
fn null_required_fields_fail_instead_of_inventing_defaults() {
    let original = batch(vec![Some("body")]);
    let mut columns = original.columns().to_vec();
    columns[0] = Arc::new(UInt64Array::from(vec![None::<u64>]));
    let corrupt = RecordBatch::try_new(original.schema(), columns).unwrap();
    let view = LogBatch::new(&corrupt, &[], true).unwrap();
    assert_eq!(view.response_bytes(0), Err(DomainError::Unavailable));
}

#[tokio::test]
async fn foreign_target_and_scope_fail_before_network_access() {
    let installation = InstallationScope {
        organization_id: OrgId::from("org_query"),
        installation_id: ClientId::from("inst_query"),
    };
    let id = TableId(Uuid::new_v4());
    let mut snapshot = SinkSnapshot {
        version: ContractVersion::V1,
        reference: SinkReference {
            id: SinkId(Uuid::new_v4()),
            revision: SinkRevision(1.into()),
        },
        installation: installation.clone(),
        destinations: vec![SignalDestination {
            signal: Signal::Logs,
            table_id: id.clone(),
            processing: ProcessingRevision {
                schema: Uuid::new_v4(),
                processor: Uuid::new_v4(),
            },
        }],
        allowed_producer_ids: vec![],
    };
    let delegated_client = Client::builder()
        .api_url("https://api.example")
        .scandal_url("https://scandal.example")
        .build()
        .unwrap();
    let searcher = SpiralLogsSearcher::new(
        delegated_client.project("project_query").unwrap(),
        "main".into(),
        "logs".into(),
        installation,
        id,
    )
    .unwrap();
    snapshot.destinations[0].table_id = TableId(Uuid::new_v4());
    assert_eq!(
        searcher.search(&snapshot, request()).await,
        Err(DomainError::NotFound)
    );
    snapshot.destinations[0].table_id = searcher.table_id.clone();
    snapshot.installation.installation_id = ClientId::from("inst_foreign");
    assert_eq!(
        searcher.search(&snapshot, request()).await,
        Err(DomainError::NotFound)
    );
    snapshot.installation = searcher.installation.clone();
    for (trace_id, span_id) in [
        (Some([0; 16]), None),
        (None, Some([2; 8])),
        (Some([1; 16]), Some([0; 8])),
    ] {
        let mut invalid = request();
        invalid.trace_id = trace_id;
        invalid.span_id = span_id;
        assert_eq!(
            searcher.search(&snapshot, invalid).await,
            Err(DomainError::Invalid)
        );
    }
}

// Full projection plus filter columns, with sparse targets after more than one SDK batch.
fn correlation_batch() -> RecordBatch {
    let len = 145;
    let base = batch(vec![Some("needle"); len]);
    let mut columns = base.columns().to_vec();
    let mut time = vec![11_u64; len];
    time[130] = 10;
    time[131] = 19;
    time[135] = 9;
    time[136] = 20;
    columns[0] = Arc::new(UInt64Array::from(time));
    columns[1] = Arc::new(UInt64Array::from_iter_values((0..len).map(|i| i as u64)));
    let mut severity = vec![9_i32; len];
    severity[131] = 10;
    severity[137] = 8;
    columns[3] = Arc::new(Int32Array::from(severity));
    let mut services = vec![Some("checkout"); len];
    services[131] = Some("inventory");
    services[143] = None;
    services[144] = Some("");
    columns[5] = Arc::new(StringArray::from(services));
    let mut traces = vec![Some(vec![9_u8; 16]); len];
    for value in &mut traces[130..] {
        *value = Some(vec![1; 16]);
    }
    traces[133] = Some(vec![9; 16]);
    traces[139] = None;
    traces[140] = Some(vec![]);
    traces[141] = Some(vec![0; 16]);
    columns[7] = Arc::new(BinaryArray::from_iter(traces));
    let mut spans = vec![vec![8_u8; 8]; len];
    for value in &mut spans[130..] {
        *value = vec![2; 8];
    }
    spans[131] = vec![3; 8];
    spans[138] = vec![4; 8];
    spans[142] = vec![];
    columns[8] = Arc::new(BinaryArray::from_iter_values(spans));
    let mut sinks = vec![sink().to_string(); len];
    sinks[134] = "foreign".into();
    columns.push(Arc::new(StringArray::from(sinks)));
    let mut fields = base.schema().fields().to_vec();
    fields.push(Arc::new(Field::new("sink_id", DataType::Utf8, true)));
    RecordBatch::try_new(Arc::new(Schema::new(fields)), columns).unwrap()
}

// Apply the actual public expression, then its native N+1 limit. No residual Rust filter.
fn correlated_selection(batch: &RecordBatch, request: &SearchLogsRequest) -> RecordBatch {
    let options = scan_options(request, &sink(), &[], true).unwrap();
    assert_eq!(options.batch_rows, Some(128));
    let session = VortexSession::empty();
    let mut context = session.create_execution_ctx();
    let schema = batch.schema();
    let native = session
        .arrow()
        .from_arrow_record_batch(batch.clone(), schema.as_ref())
        .unwrap();
    let filter = options.filter.unwrap().to_vortex(&session).unwrap();
    let matches = native
        .clone()
        .apply(&filter)
        .unwrap()
        .execute::<BoolArray>(&mut context)
        .unwrap();
    let filtered = native
        .filter(matches.to_mask_fill_null_false(&mut context))
        .unwrap();
    let limited = filtered
        .slice(0..filtered.len().min(options.limit.unwrap() as usize))
        .unwrap();
    let target = Field::new("rows", DataType::Struct(schema.fields().clone()), false);
    let arrow = session
        .arrow()
        .execute_arrow(limited, Some(&target), &mut context)
        .unwrap();
    let columns = arrow
        .as_any()
        .downcast_ref::<ArrowStructArray>()
        .unwrap()
        .columns()
        .to_vec();
    RecordBatch::try_new(schema, columns).unwrap()
}
fn selected_indices(batch: &RecordBatch) -> Vec<u64> {
    let indices = batch
        .column_by_name("observed_time_unix_nano")
        .unwrap()
        .as_any()
        .downcast_ref::<UInt64Array>()
        .unwrap();
    indices.values().to_vec()
}
#[test]
fn public_binary_trace_and_span_filters_precede_limit_and_keep_all_native_scopes() {
    let batch = correlation_batch();
    let mut request = request();
    request.trace_id = Some([1; 16]);
    request.service_name = None;
    request.max_rows = 100;
    assert_eq!(
        selected_indices(&correlated_selection(&batch, &request)),
        [130, 131, 132, 138, 142, 143, 144]
    );
    request.span_id = Some([2; 8]);
    assert_eq!(
        selected_indices(&correlated_selection(&batch, &request)),
        [130, 132, 143, 144]
    );
    request.service_name = Some("checkout".into());
    assert_eq!(
        selected_indices(&correlated_selection(&batch, &request)),
        [130, 132]
    );
    request.service_name = Some("inventory".into());
    assert!(selected_indices(&correlated_selection(&batch, &request)).is_empty());
    request.service_name = Some(String::new());
    assert_eq!(
        selected_indices(&correlated_selection(&batch, &request)),
        [144]
    );
    request.service_name = None;
    request.span_id = Some([3; 8]);
    request.max_rows = 1;
    let selected = correlated_selection(&batch, &request);
    assert_eq!(selected_indices(&selected), [131]); // Match beyond 130 preceding noise rows.
    let mut result = result();
    let mut bytes = RESPONSE_OVERHEAD;
    assert!(!consume_batch(&mut result, &selected, &request, &mut bytes, &[]).unwrap());
    assert_eq!(result.rows.len(), 1);
    assert_eq!(result.truncation, None);
    assert_eq!(result.rows[0].service_name.as_deref(), Some("inventory"));
    assert_eq!(result.rows[0].trace_id, [1; 16]);
    assert_eq!(result.rows[0].span_id, [3; 8]);
    request.trace_id = Some([4; 16]);
    assert!(selected_indices(&correlated_selection(&batch, &request)).is_empty());
}
#[test]
fn correlation_preserves_unfiltered_defaults_and_reports_row_and_byte_truncation() {
    let batch = correlation_batch();
    let mut request = request();
    request.service_name = None;
    assert_eq!(
        selected_indices(&correlated_selection(&batch, &request)),
        [0, 1, 2]
    );
    request.trace_id = Some([1; 16]);
    request.span_id = Some([2; 8]);
    request.max_rows = 1;
    let selected = correlated_selection(&batch, &request);
    assert_eq!(selected_indices(&selected), [130, 132]); // Native limit is N+1 after correlation.
    let mut rows = result();
    let mut bytes = RESPONSE_OVERHEAD;
    assert!(consume_batch(&mut rows, &selected, &request, &mut bytes, &[]).unwrap());
    assert_eq!(rows.rows.len(), 1);
    assert_eq!(rows.truncation, Some(LogSearchLimit::Rows));
    let mut bounded = result();
    let mut bytes = RESPONSE_OVERHEAD;
    request.max_response_bytes = RESPONSE_OVERHEAD + 1;
    assert!(consume_batch(&mut bounded, &selected, &request, &mut bytes, &[]).unwrap());
    assert!(bounded.rows.is_empty());
    assert_eq!(bounded.truncation, Some(LogSearchLimit::ResponseBytes));
}
#[test]
fn invalid_zero_and_unscoped_span_ids_are_rejected() {
    for (trace, span) in [
        (Some([0; 16]), None),
        (None, Some([2; 8])),
        (Some([1; 16]), Some([0; 8])),
    ] {
        let mut request = request();
        request.trace_id = trace;
        request.span_id = span;
        assert_eq!(request.validate(), Err(DomainError::Invalid));
    }
    let mut request = request();
    request.trace_id = Some([0xff; 16]);
    request.span_id = Some([0xff; 8]);
    request.validate().unwrap();
    let mut trace = [0; 16];
    trace[15] = 1;
    let mut span = [0; 8];
    span[7] = 2;
    request.trace_id = Some(trace);
    request.span_id = Some(span);
    request.validate().unwrap();
}

#[test]
fn body_and_binary_correlation_are_one_native_conjunction() {
    let mut request = request();
    request.body_contains = Some("literal.*[]".into());
    request.trace_id = Some([1; 16]);
    request.span_id = Some([2; 8]);
    let options = scan_options(&request, &sink(), &[], true).unwrap();
    let proto = Expr::decode(options.filter.unwrap().to_bytes().unwrap().as_slice()).unwrap();
    fn contains<'a>(node: &'a Expr, id: &str, found: &mut Vec<&'a Expr>) {
        if node.id == id {
            found.push(node);
        }
        for child in &node.children {
            contains(child, id, found);
        }
    }
    let mut calls = vec![];
    contains(&proto, "spql.str.contains", &mut calls);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].children.len(), 2);
    assert_eq!(
        calls[0].children[1],
        lit("literal.*[]").serialize_proto().unwrap()
    );
    // Both fixed binary literals survive serialization; neither becomes a hex/string predicate.
    let trace_literal = lit([1_u8; 16].as_slice()).serialize_proto().unwrap();
    let span_literal = lit([2_u8; 8].as_slice()).serialize_proto().unwrap();
    let mut literals = vec![];
    contains(&proto, &trace_literal.id, &mut literals);
    assert!(literals.contains(&&trace_literal));
    assert!(literals.contains(&&span_literal));
    assert_eq!(options.limit, Some(3));
}

// Clock triples are a test fixture only; production evaluates typed columns in one native
// expression. Null is deliberate stored corruption, distinct from OTLP's zero sentinel.
fn time_batch(clocks: &[(Option<u64>, Option<u64>, Option<u64>)]) -> RecordBatch {
    let base = batch(vec![Some("body"); clocks.len()]);
    let mut columns = base.columns().to_vec();
    columns[0] = Arc::new(UInt64Array::from_iter(clocks.iter().map(|row| row.0)));
    columns[1] = Arc::new(UInt64Array::from_iter(clocks.iter().map(|row| row.1)));
    columns[2] = Arc::new(UInt64Array::from_iter(clocks.iter().map(|row| row.2)));
    columns[10] = Arc::new(StringArray::from_iter_values(
        (0..clocks.len()).map(|row| format!("row_{row}")),
    ));
    columns.push(Arc::new(StringArray::from(vec![
        sink().to_string();
        clocks.len()
    ])));
    let mut fields = base.schema().fields().to_vec();
    fields.push(Arc::new(Field::new("sink_id", DataType::Utf8, true)));
    RecordBatch::try_new(Arc::new(Schema::new(fields)), columns).unwrap()
}
fn selected_events(batch: &RecordBatch) -> Vec<&str> {
    batch
        .column_by_name("event_name")
        .unwrap()
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap()
        .iter()
        .map(Option::unwrap)
        .collect()
}
#[test]
fn native_best_available_time_obeys_precedence_and_preserves_raw_clocks() {
    let clocks = [
        (Some(15), Some(99), Some(100)),
        (Some(9), Some(15), Some(16)),
        (Some(20), Some(15), Some(16)),
        (Some(0), Some(10), Some(99)),
        (Some(0), Some(19), Some(99)),
        (Some(0), Some(20), Some(15)),
        (Some(0), Some(9), Some(15)),
        (Some(0), Some(0), Some(10)),
        (Some(0), Some(0), Some(19)),
        (Some(0), Some(0), Some(20)),
        (Some(0), Some(0), Some(9)),
        (Some(0), Some(0), Some(0)),
    ];
    let mut request = request();
    request.max_rows = 100;
    let selected = correlated_selection(&time_batch(&clocks), &request);
    assert_eq!(
        selected_events(&selected),
        ["row_0", "row_3", "row_4", "row_7", "row_8"]
    );
    let mut result = result();
    let mut bytes = RESPONSE_OVERHEAD;
    assert!(!consume_batch(&mut result, &selected, &request, &mut bytes, &[]).unwrap());
    let observed = &result.rows[1];
    assert_eq!(
        (
            observed.time_unix_nanos,
            observed.observed_time_unix_nanos,
            observed.ingested_at_unix_nanos
        ),
        (0, 10, 99)
    );
    let ingested = &result.rows[3];
    assert_eq!(
        (
            ingested.time_unix_nanos,
            ingested.observed_time_unix_nanos,
            ingested.ingested_at_unix_nanos
        ),
        (0, 0, 10)
    );
    assert!(result.truncation.is_none());
}
#[test]
fn unknown_clocks_and_uint64_upper_bound_do_not_become_false_matches() {
    let mut request = request();
    request.max_rows = 100;
    request.start_time_unix_nanos = 0;
    request.end_time_unix_nanos = 1;
    let epoch = time_batch(&[
        (Some(0), Some(0), Some(0)),
        (Some(0), Some(0), Some(1)),
        (Some(0), Some(1), Some(0)),
        (Some(1), Some(0), Some(0)),
    ]);
    assert!(selected_events(&correlated_selection(&epoch, &request)).is_empty());
    request.end_time_unix_nanos = 2;
    assert_eq!(
        selected_events(&correlated_selection(&epoch, &request)),
        ["row_1", "row_2", "row_3"]
    );
    let upper = time_batch(&[
        (Some(u64::MAX - 1), Some(1), Some(1)),
        (Some(u64::MAX), Some(u64::MAX - 1), Some(u64::MAX - 1)),
        (Some(0), Some(u64::MAX - 1), Some(0)),
        (Some(0), Some(u64::MAX), Some(u64::MAX - 1)),
        (Some(0), Some(0), Some(u64::MAX - 1)),
        (Some(0), Some(0), Some(u64::MAX)),
    ]);
    request.start_time_unix_nanos = u64::MAX - 1;
    request.end_time_unix_nanos = u64::MAX;
    assert_eq!(
        selected_events(&correlated_selection(&upper, &request)),
        ["row_0", "row_2", "row_4"]
    );
}
#[test]
fn native_time_fallback_precedes_sparse_trace_span_limit() {
    let mut clocks = vec![(Some(1), Some(15), Some(16)); 130]; // Known event time defeats lower-priority clocks.
    clocks.extend([
        (Some(0), Some(15), Some(500)),
        (Some(0), Some(0), Some(16)),
        (Some(0), Some(0), Some(17)),
    ]);
    let base = time_batch(&clocks);
    let mut columns = base.columns().to_vec();
    let mut traces = vec![vec![1_u8; 16]; clocks.len()];
    traces[132] = vec![2; 16];
    columns[7] = Arc::new(BinaryArray::from_iter_values(traces));
    let batch = RecordBatch::try_new(base.schema(), columns).unwrap();
    let mut request = request();
    request.trace_id = Some([1; 16]);
    request.span_id = Some([2; 8]);
    request.max_rows = 1;
    let selected = correlated_selection(&batch, &request);
    assert_eq!(selected_events(&selected), ["row_130", "row_131"]); // Both qualifying rows are after >128 noise.
    let mut truncated = result();
    let mut bytes = RESPONSE_OVERHEAD;
    assert!(consume_batch(&mut truncated, &selected, &request, &mut bytes, &[]).unwrap());
    assert_eq!(truncated.rows[0].event_name, "row_130");
    assert_eq!(truncated.rows[0].time_unix_nanos, 0);
    assert_eq!(truncated.truncation, Some(LogSearchLimit::Rows));
    request.max_rows = 2;
    let selected = correlated_selection(&batch, &request);
    let mut complete = result();
    let mut bytes = RESPONSE_OVERHEAD;
    assert!(!consume_batch(&mut complete, &selected, &request, &mut bytes, &[]).unwrap());
    assert_eq!(complete.rows.len(), 2);
    assert!(complete.truncation.is_none());
}
#[test]
fn stored_null_clocks_are_not_zero_sentinels_and_selected_corruption_fails_closed() {
    let batch = time_batch(&[
        (None, Some(15), Some(16)),
        (Some(0), None, Some(15)),
        (Some(0), Some(0), None),
        (Some(15), None, Some(16)),
        (Some(0), Some(15), None),
        (Some(15), Some(16), None),
        (Some(15), Some(16), Some(17)),
    ]);
    let mut request = request();
    request.max_rows = 100;
    let selected = correlated_selection(&batch, &request);
    assert_eq!(
        selected_events(&selected),
        ["row_3", "row_4", "row_5", "row_6"]
    );
    let view = LogBatch::new(&selected, &[], true).unwrap();
    for row in 0..3 {
        assert_eq!(view.response_bytes(row), Err(DomainError::Unavailable));
    }
    assert!(view.response_bytes(3).is_ok());
}

fn promotions() -> Vec<ResourceStringPromotion> {
    vec![
        ResourceStringPromotion {
            column_name: "attr_customer".into(),
            attribute_key: "customer".into(),
        },
        ResourceStringPromotion {
            column_name: "attr_zone".into(),
            attribute_key: "zone".into(),
        },
    ]
}
fn promoted_batch(values: Vec<Option<&str>>) -> RecordBatch {
    let base = time_batch(&vec![(Some(11), Some(12), Some(13)); values.len()]);
    let mut fields = base.schema().fields().to_vec();
    let mut columns = base.columns().to_vec();
    fields.extend(
        promotions()
            .iter()
            .map(|v| Arc::new(Field::new(&v.column_name, DataType::Utf8, true))),
    );
    columns.push(Arc::new(StringArray::from(values)));
    columns.push(Arc::new(StringArray::from(vec![
        None::<&str>;
        base.num_rows()
    ])));
    RecordBatch::try_new(Arc::new(Schema::new(fields)), columns).unwrap()
}
#[test]
fn resource_filters_are_native_before_sparse_limit_and_empty_excludes_null() {
    let mut values = vec![Some("noise"); 130];
    values.extend([None, Some(""), Some(""), Some("other")]);
    let source = promoted_batch(values);
    let mut request = request();
    request.max_rows = 1;
    request.resource_filters = vec![ResourceStringFilter {
        column_name: "attr_customer".into(),
        value: "".into(),
    }];
    let selected = correlated_selection(&source, &request);
    assert_eq!(selected_events(&selected), ["row_131", "row_132"]);
    let options = scan_options(&request, &sink(), &promotions(), true).unwrap();
    assert!(options.columns.unwrap().contains(&"attr_zone".into()));
    let mut output = result();
    let mut bytes = RESPONSE_OVERHEAD;
    assert!(consume_batch(&mut output, &selected, &request, &mut bytes, &promotions()).unwrap());
    assert_eq!(output.truncation, Some(LogSearchLimit::Rows));
    assert_eq!(
        output.rows[0].resource_values,
        BTreeMap::from([
            ("attr_customer".into(), Some("".into())),
            ("attr_zone".into(), None)
        ])
    );
}
#[test]
fn projected_resource_schema_is_required_even_for_empty_results() {
    let definitions = promotions();
    let empty = promoted_batch(vec![]);
    validate_resource_schema(empty.schema().as_ref(), &definitions).unwrap();
    assert_eq!(
        validate_resource_schema(batch(vec![]).schema().as_ref(), &definitions),
        Err(DomainError::Unavailable)
    );
    for (dtype, nullable) in [
        (DataType::UInt64, true),
        (DataType::Utf8, false),
        (DataType::LargeUtf8, true),
    ] {
        let schema = Schema::new(vec![
            Field::new("attr_customer", dtype, nullable),
            Field::new("attr_zone", DataType::Utf8, true),
        ]);
        assert_eq!(
            validate_resource_schema(&schema, &definitions),
            Err(DomainError::Unavailable)
        );
    }
}
#[test]
fn resource_request_validation_and_visible_membership_are_distinct() {
    let mut request = request();
    request.resource_filters = vec![ResourceStringFilter {
        column_name: "attr_unknown".into(),
        value: "".into(),
    }];
    request.validate().unwrap();
    assert_eq!(
        validate_filter_membership(&request.resource_filters, &promotions()),
        Err(DomainError::Invalid)
    );
    request
        .resource_filters
        .push(request.resource_filters[0].clone());
    assert_eq!(request.validate(), Err(DomainError::Invalid));
    request.resource_filters.truncate(1);
    request.resource_filters[0].value = "é".repeat(513);
    assert_eq!(request.validate(), Err(DomainError::Invalid));
    request.resource_filters[0].value.clear();
    request.resource_filters[0].column_name = "body_text".into();
    assert_eq!(request.validate(), Err(DomainError::Invalid));
    request.resource_filters = (0..17)
        .map(|i| ResourceStringFilter {
            column_name: format!("attr_field_{i}"),
            value: String::new(),
        })
        .collect();
    assert_eq!(request.validate(), Err(DomainError::Invalid));
}
#[test]
fn resource_names_values_and_nulls_are_budgeted_before_clone() {
    let definitions = promotions();
    let source = promoted_batch(vec![Some("\"\\\n")]);
    let baseline = LogBatch::new(&source, &[], true)
        .unwrap()
        .response_bytes(0)
        .unwrap();
    let view = LogBatch::new(&source, &definitions, true).unwrap();
    let cost = view.response_bytes(0).unwrap();
    assert_eq!(
        cost - baseline,
        32 + 6 * ("attr_customer".len() + "attr_zone".len() + 3)
    );
    let mut request = request();
    request.max_response_bytes = RESPONSE_OVERHEAD + cost - 1;
    let mut output = result();
    let mut bytes = RESPONSE_OVERHEAD;
    assert!(consume_batch(&mut output, &source, &request, &mut bytes, &definitions).unwrap());
    assert!(output.rows.is_empty());
    assert_eq!(output.truncation, Some(LogSearchLimit::ResponseBytes));
    assert_eq!(bytes, RESPONSE_OVERHEAD);
}

#[test]
fn resource_byte_arithmetic_overflow_fails_closed() {
    assert_eq!(
        checked_response_bytes(16, [usize::MAX]),
        Err(DomainError::Unavailable)
    );
    assert_eq!(
        checked_response_bytes(usize::MAX, [1]),
        Err(DomainError::Unavailable)
    );
}

fn attribute(source: AttributeSource, key: &str) -> AttributeRef {
    AttributeRef {
        source,
        key: key.into(),
    }
}

#[test]
fn attribute_columns_project_one_decode_per_payload_and_filters_precede_the_limit() {
    let mut request = request();
    request.attribute_columns = vec![
        attribute(AttributeSource::Record, "http.request.method"),
        attribute(AttributeSource::Resource, "host.name"),
    ];
    request.attribute_filters = vec![AttributeFilter {
        attribute: attribute(AttributeSource::Record, "server.duration_ms"),
        operator: AttributeOperator::Gte,
        value: AttributeLiteral::Double(250.5),
    }];
    request.validate().unwrap();
    let options = scan_options(&request, &sink(), &[], true).unwrap();
    assert_eq!(options.columns, None);
    assert_eq!(options.limit, Some(3));
    let projection = options.projection.unwrap();
    let names: Vec<_> = projection.iter().map(|v| v.name.as_str()).collect();
    assert_eq!(names[..COLUMNS.len()], COLUMNS);
    assert_eq!(
        names[COLUMNS.len()..],
        ["__o11y_record_attributes", "__o11y_resource_attributes"]
    );
    let decode = Expr::decode(
        projection[COLUMNS.len()]
            .expression
            .to_bytes()
            .unwrap()
            .as_slice(),
    )
    .unwrap();
    assert_eq!(decode.id, "spql.proto.decode");
    assert_eq!(
        decode.children[0],
        col("log_record_proto").serialize_proto().unwrap()
    );
    assert_eq!(
        decode.children[2],
        lit("opentelemetry.proto.logs.v1.LogRecord")
            .serialize_proto()
            .unwrap()
    );

    let filter = Expr::decode(options.filter.unwrap().to_bytes().unwrap().as_slice()).unwrap();
    let comparison = filter.children.last().unwrap();
    assert_eq!(comparison.id, "spql.gte");
    let extracted = &comparison.children[0];
    assert_eq!(extracted.id, "spql.proto.get");
    assert_eq!(
        extracted.children[3],
        lit(r#"attributes[key="server.duration_ms"].value.double_value"#)
            .serialize_proto()
            .unwrap()
    );
    assert_eq!(
        comparison.children[1],
        lit(250.5_f64).serialize_proto().unwrap()
    );
}

#[test]
fn attribute_values_keep_type_and_distinguish_absent_from_non_scalar() {
    let mut request = request();
    request.attribute_columns = vec![attribute(AttributeSource::Record, "k")];
    request.max_rows = 10;
    let base = batch(vec![Some("a"); 5]);
    let arms: Vec<(&str, ArrayRef)> = vec![
        (
            "c0_key",
            Arc::new(StringArray::from(vec![
                Some("k"),
                Some("k"),
                None,
                Some("k"),
                Some("k"),
            ])),
        ),
        (
            "c0_string",
            Arc::new(StringArray::from(vec![Some("200"), None, None, None, None])),
        ),
        (
            "c0_int",
            Arc::new(Int64Array::from(vec![
                None,
                Some(i64::MIN),
                None,
                None,
                None,
            ])),
        ),
        (
            "c0_double",
            Arc::new(Float64Array::from(vec![None::<f64>; 5])),
        ),
        (
            "c0_bool",
            Arc::new(BooleanArray::from(vec![None::<bool>; 5])),
        ),
        (
            "c0_bytes",
            Arc::new(BinaryArray::from(vec![None::<&[u8]>; 5])),
        ),
    ];
    let decoded = ArrowStructArray::try_new(
        arms.iter()
            .map(|(name, array)| Arc::new(Field::new(*name, array.data_type().clone(), true)))
            .collect(),
        arms.iter().map(|(_, array)| array.clone()).collect(),
        // The last row has no Resource-style payload at all.
        Some(NullBuffer::from(vec![true, true, true, true, false])),
    )
    .unwrap();
    let mut fields: Vec<_> = base.schema().fields().iter().cloned().collect();
    fields.push(Arc::new(Field::new(
        "__o11y_record_attributes",
        decoded.data_type().clone(),
        true,
    )));
    let mut columns = base.columns().to_vec();
    columns.push(Arc::new(decoded));
    let batch = RecordBatch::try_new(Arc::new(Schema::new(fields)), columns).unwrap();

    let mut output = result();
    let mut bytes = RESPONSE_OVERHEAD;
    consume_batch(&mut output, &batch, &request, &mut bytes, &[]).unwrap();
    let values: Vec<_> = output
        .rows
        .iter()
        .map(|row| row.attribute_values.clone())
        .collect();
    assert_eq!(
        values,
        [
            vec![AttributeValue::String("200".into())],
            vec![AttributeValue::Int(i64::MIN)],
            vec![AttributeValue::Absent],
            vec![AttributeValue::Other],
            vec![AttributeValue::Absent],
        ]
    );
}

#[test]
fn http_predicates_use_native_columns_before_the_scan_limit() {
    let mut request = request();
    request.http_method = Some("GET".into());
    request.http_status_code = Some(200);
    request.max_rows = 1;
    let options = scan_options(&request, &sink(), &[], true).unwrap();
    assert_eq!(options.limit, Some(2));
    let array = StructArray::from_fields(&[
        (
            "time_unix_nano",
            PrimitiveArray::from_iter([11_u64; 4]).into_array(),
        ),
        (
            "observed_time_unix_nano",
            PrimitiveArray::from_iter([0_u64; 4]).into_array(),
        ),
        (
            "ingested_at_unix_nano",
            PrimitiveArray::from_iter([0_u64; 4]).into_array(),
        ),
        (
            "sink_id",
            VarBinArray::from(vec![sink().to_string(); 4]).into_array(),
        ),
        (
            "service_name",
            VarBinArray::from(vec!["checkout"; 4]).into_array(),
        ),
        (
            "severity_number",
            PrimitiveArray::from_iter([9_i32; 4]).into_array(),
        ),
        (
            HTTP_METHOD_COLUMN,
            VarBinArray::from(vec!["POST", "GET", "GET", "GET"]).into_array(),
        ),
        (
            HTTP_STATUS_COLUMN,
            PrimitiveArray::from_iter([200_i64, 500, 200, 200]).into_array(),
        ),
    ])
    .unwrap()
    .into_array();
    let session = VortexSession::empty();
    let matched = array
        .apply(&options.filter.unwrap().to_vortex(&session).unwrap())
        .unwrap()
        .execute::<BoolArray>(&mut session.create_execution_ctx())
        .unwrap();
    assert_eq!(
        matched.to_bit_buffer(),
        BoolArray::from_iter([false, false, true, true]).to_bit_buffer()
    );
}

#[test]
fn missing_http_columns_keep_baseline_queries_and_present_columns_need_no_configuration() {
    let source = batch(vec![Some("legacy")]);
    let legacy = source
        .project(
            &(0..source.num_columns())
                .filter(|i| ![12, 13].contains(i))
                .collect::<Vec<_>>(),
        )
        .unwrap();
    let description = TableSchema::from_description(crate::schema_fixture::table_description(
        legacy.schema().as_ref(),
        &[],
    ))
    .unwrap();
    assert!(!http_columns_available(&description).unwrap());
    let options = scan_options(&request(), &sink(), &[], false).unwrap();
    assert!(
        !options
            .columns
            .unwrap()
            .iter()
            .any(|name| [HTTP_METHOD_COLUMN, HTTP_STATUS_COLUMN].contains(&name.as_str()))
    );
    let mut output = result();
    output.http_columns_available = false;
    let mut bytes = RESPONSE_OVERHEAD;
    assert!(!consume_batch(&mut output, &legacy, &request(), &mut bytes, &[]).unwrap());
    assert_eq!(output.rows[0].body_text.as_deref(), Some("legacy"));
    assert!(!output.http_columns_available);
    let mut filtered = request();
    filtered.http_status_code = Some(200);
    assert_eq!(
        validate_http_filters(&filtered, false),
        Err(DomainError::Invalid)
    );
    let declared = TableSchema::from_description(crate::schema_fixture::table_description(
        source.schema().as_ref(),
        &[HTTP_METHOD_COLUMN, HTTP_STATUS_COLUMN],
    ))
    .unwrap();
    assert!(http_columns_available(&declared).unwrap());
    let replacement = TableSchema::from_description(crate::schema_fixture::table_description(
        source.schema().as_ref(),
        &[],
    ))
    .unwrap();
    assert!(http_columns_available(&replacement).unwrap());
    let nonnullable = Schema::new(
        source
            .schema()
            .fields()
            .iter()
            .map(|field| {
                if [HTTP_METHOD_COLUMN, HTTP_STATUS_COLUMN].contains(&field.name().as_str()) {
                    Arc::new(field.as_ref().clone().with_nullable(false))
                } else {
                    Arc::clone(field)
                }
            })
            .collect::<Vec<_>>(),
    );
    let nonnullable =
        TableSchema::from_description(crate::schema_fixture::table_description(&nonnullable, &[]))
            .unwrap();
    assert!(http_columns_available(&nonnullable).unwrap());
    let mut fields = source.schema().fields().to_vec();
    fields.retain(|field| field.name() != HTTP_STATUS_COLUMN);
    let partial = TableSchema::from_description(crate::schema_fixture::table_description(
        &Schema::new(fields.clone()),
        &[],
    ))
    .unwrap();
    assert_eq!(
        http_columns_available(&partial),
        Err(DomainError::Unavailable)
    );
    fields.push(Arc::new(Field::new(
        HTTP_STATUS_COLUMN,
        DataType::Utf8,
        true,
    )));
    let incompatible = TableSchema::from_description(crate::schema_fixture::table_description(
        &Schema::new(fields),
        &[],
    ))
    .unwrap();
    assert_eq!(
        http_columns_available(&incompatible),
        Err(DomainError::Unavailable)
    );
}
