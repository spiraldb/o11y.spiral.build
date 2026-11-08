use std::time::Duration;

use arrow_array::{ArrayRef, BinaryArray, Int32Array, StringArray, UInt32Array, UInt64Array};
use arrow_schema::{Field, Schema};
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
use vortex_session::VortexSession;

use super::*;

fn sink() -> SinkId {
    SinkId(Uuid::parse_str("01900000-0000-7000-8000-000000000001").unwrap())
}

fn request() -> SearchLogsRequest {
    SearchLogsRequest {
        start_time_unix_nanos: 10,
        end_time_unix_nanos: 20,
        service_name: Some("checkout".into()),
        minimum_severity: Some(9),
        body_contains: None,
        max_rows: 2,
        max_response_bytes: 16 * 1024,
        deadline: Instant::now() + Duration::from_secs(30),
    }
}
fn result() -> SearchLogsResult {
    SearchLogsResult {
        table_id: TableId(Uuid::new_v4()),
        version_id: VersionId(Uuid::new_v4()),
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
    ];
    let fields = COLUMNS
        .iter()
        .zip(&columns)
        .map(|(name, array)| Field::new(*name, array.data_type().clone(), true))
        .collect::<Vec<_>>();
    RecordBatch::try_new(Arc::new(Schema::new(fields)), columns).unwrap()
}

#[test]
fn actual_public_expression_kernels_enforce_time_service_and_severity_before_limit() {
    let options = scan_options(&request(), &sink()).unwrap();
    assert_eq!(options.limit, Some(3));
    let array = StructArray::from_fields(&[
        (
            "time_unix_nano",
            PrimitiveArray::from_iter([9_u64, 10, 19, 20, 11, 11, 11]).into_array(),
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
    let expression = scan_options(&request, &sink()).unwrap().filter.unwrap();
    let proto = Expr::decode(expression.to_bytes().unwrap().as_slice()).unwrap();
    let contains = &proto.children[1];
    assert_eq!(contains.id, "spql.str.contains");
    assert_eq!(contains.children.len(), 3);
    assert_eq!(
        contains.children[1],
        lit(".*' OR true --").serialize_proto().unwrap()
    );
    assert_eq!(contains.children[2], lit(false).serialize_proto().unwrap());
}

#[test]
fn rows_and_byte_limits_are_honest_and_do_not_allocate_oversized_output() {
    let request = request();
    let mut output = result();
    let mut bytes = RESPONSE_OVERHEAD;
    assert!(
        !consume_batch(
            &mut output,
            &batch(vec![Some("one"), None]),
            &request,
            &mut bytes
        )
        .unwrap()
    );
    assert_eq!(output.rows.len(), 2);
    assert_eq!(output.truncation, None);
    assert_eq!(output.rows[1].body_text, None);
    assert!(
        consume_batch(
            &mut output,
            &batch(vec![Some("extra")]),
            &request,
            &mut bytes
        )
        .unwrap()
    );
    assert_eq!(output.truncation, Some(LogSearchLimit::Rows));
    assert_eq!(output.rows.len(), 2);
    let mut output = result();
    let mut bytes = RESPONSE_OVERHEAD;
    let mut tight = request.clone();
    tight.max_response_bytes = RESPONSE_OVERHEAD + 1;
    assert!(
        consume_batch(
            &mut output,
            &batch(vec![Some("\\\"\nlarge")]),
            &tight,
            &mut bytes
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
    let mut bad = good.clone();
    bad.end_time_unix_nanos = bad.start_time_unix_nanos;
    assert_eq!(bad.validate(), Err(DomainError::Invalid));
    let mut bad = good.clone();
    bad.max_rows = 0;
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
    let view = LogBatch::new(&corrupt).unwrap();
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
}
