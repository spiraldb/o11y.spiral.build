use std::time::Duration;

use o11y_telemetry::otlp::trace::v1::Span;
use uuid::Uuid;
use vortex_array::{
    IntoArray, VortexSessionExecute,
    arrays::bool::BoolArrayExt,
    arrays::{BoolArray, PrimitiveArray, StructArray, VarBinArray},
};
use vortex_expr::ArrayExprExt as _;
use vortex_session::VortexSession;

use crate::expression::DecodeVortex;

use super::*;
use crate::{
    project_traces,
    traces::tests::{request as export, snapshot},
};

fn request(selection: TraceSelection) -> SearchTracesRequest {
    SearchTracesRequest {
        selection,
        max_spans: 2,
        max_response_bytes: 16 * 1024,
        deadline: Instant::now() + Duration::from_secs(30),
    }
}
fn result() -> SearchTracesResult {
    SearchTracesResult {
        table_id: TableId(Uuid::new_v4()),
        version_id: VersionId(Uuid::new_v4()),
        spans: vec![],
        truncation: None,
    }
}

#[test]
fn actual_public_binary_predicate_matches_id_and_sink_before_native_limit() {
    let sink = SinkId(Uuid::new_v4());
    let sink_text = sink.to_string();
    let request = request(TraceSelection::TraceId([1; 16]));
    let options = scan_options(&request, &sink).unwrap();
    assert_eq!(options.limit, Some(3));
    let array = StructArray::from_fields(&[
        (
            "trace_id",
            VarBinArray::from(vec![vec![1_u8; 16], vec![2; 16], vec![1; 16]]).into_array(),
        ),
        (
            "sink_id",
            VarBinArray::from(vec![sink_text.as_str(), sink_text.as_str(), "foreign"]).into_array(),
        ),
    ])
    .unwrap()
    .into_array();
    let session = VortexSession::empty();
    let mut ctx = session.create_execution_ctx();
    let expression = options.filter.unwrap().to_vortex(&session).unwrap();
    let actual = array
        .apply(&expression)
        .unwrap()
        .execute::<BoolArray>(&mut ctx)
        .unwrap();
    assert_eq!(
        actual.to_bit_buffer(),
        BoolArray::from_iter([true, false, false]).to_bit_buffer()
    );
}

#[test]
fn actual_public_window_kernels_use_start_time_half_open_and_exact_service() {
    let sink = SinkId(Uuid::new_v4());
    let sink_text = sink.to_string();
    let request = request(TraceSelection::Window {
        start_time_unix_nanos: 10,
        end_time_unix_nanos: 20,
        service_name: Some("checkout".into()),
    });
    let array = StructArray::from_fields(&[
        (
            "start_time_unix_nano",
            PrimitiveArray::from_iter([9_u64, 10, 19, 20, 11]).into_array(),
        ),
        (
            "service_name",
            VarBinArray::from(vec![
                "checkout", "checkout", "checkout", "checkout", "other",
            ])
            .into_array(),
        ),
        (
            "sink_id",
            VarBinArray::from(vec![sink_text; 5]).into_array(),
        ),
    ])
    .unwrap()
    .into_array();
    let session = VortexSession::empty();
    let mut ctx = session.create_execution_ctx();
    let expression = scan_options(&request, &sink)
        .unwrap()
        .filter
        .unwrap()
        .to_vortex(&session)
        .unwrap();
    let actual = array
        .apply(&expression)
        .unwrap()
        .execute::<BoolArray>(&mut ctx)
        .unwrap();
    assert_eq!(
        actual.to_bit_buffer(),
        BoolArray::from_iter([false, true, true, false, false]).to_bit_buffer()
    );
}

#[test]
fn span_and_byte_truncation_preserve_duplicates_and_missing_parents() {
    let original = Span {
        trace_id: vec![1; 16],
        span_id: vec![2; 8],
        parent_span_id: vec![99; 8],
        name: "duplicate".into(),
        ..Default::default()
    };
    let batch = project_traces(
        &export(
            vec![original.clone(), original.clone(), original],
            None,
            None,
        ),
        &snapshot(),
        1,
    )
    .unwrap();
    let request = request(TraceSelection::TraceId([1; 16]));
    let mut output = result();
    let mut bytes = OVERHEAD;
    assert!(consume_batch(&mut output, &batch, &request, &mut bytes).unwrap());
    assert_eq!(output.spans.len(), 2);
    assert_eq!(output.truncation, Some(TraceSearchLimit::Spans));
    assert_eq!(output.spans[0], output.spans[1]);
    assert_eq!(output.spans[0].parent_span_id, vec![99; 8]);
    let mut tight = request;
    tight.max_response_bytes = OVERHEAD + 1;
    let mut output = result();
    let mut bytes = OVERHEAD;
    assert!(consume_batch(&mut output, &batch, &tight, &mut bytes).unwrap());
    assert!(output.spans.is_empty());
    assert_eq!(output.truncation, Some(TraceSearchLimit::ResponseBytes));
}

#[test]
fn lookup_ids_windows_and_expired_deadlines_are_validated() {
    assert_eq!(
        request(TraceSelection::TraceId([0; 16])).validate(),
        Err(DomainError::Invalid)
    );
    assert_eq!(
        request(TraceSelection::Window {
            start_time_unix_nanos: 10,
            end_time_unix_nanos: 10,
            service_name: None
        })
        .validate(),
        Err(DomainError::Invalid)
    );
    let mut request = request(TraceSelection::TraceId([1; 16]));
    request.deadline = Instant::now() - Duration::from_secs(1);
    assert_eq!(request.validate(), Err(DomainError::DeadlineExceeded));
}
