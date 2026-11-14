//! Conversation membership is derived from the retained OTLP attributes, including on historical rows.
use arrow_array::BooleanArray;
use spiral::emit::{
    Aggregate, AggregateFunction, ColumnAggregate, Emit, NamedAggregate, OTHER_COLUMN, ROWS_COLUMN,
};
use spiral::{Table, case_when, spql_call};
use vortex_array::dtype::Nullability;
use vortex_array::expr::{Expression as Expr, gt, lt_eq, not_eq};
use vortex_array::scalar::Scalar;

use super::*;

const GROUP: &str = "conversation_id";
const CLOCK: &str = "conversation_time";
const LAST: &str = "last_seen";
const MAX_ID_BYTES: usize = 1024;
const KEYS: [&str; 4] = [
    "gen_ai.conversation.id",
    "session.id",
    "conversation.id",
    "thread.id",
];

#[derive(Clone, Copy, Debug)]
pub enum ConversationSignal {
    Logs,
    Spans,
}

pub(crate) fn validate_id(id: Option<&str>) -> Result<(), DomainError> {
    if id.is_some_and(|s| s.is_empty() || s.len() > MAX_ID_BYTES) {
        return Err(DomainError::Invalid);
    }
    Ok(())
}

fn id_expr(signal: ConversationSignal) -> Result<Expr, DomainError> {
    let record = match signal {
        ConversationSignal::Logs => ("log_record_proto", "opentelemetry.proto.logs.v1.LogRecord"),
        ConversationSignal::Spans => ("span_proto", "opentelemetry.proto.trace.v1.Span"),
    };
    let descriptor = lit(Scalar::binary(
        attributes::OTLP_DESCRIPTOR.to_vec(),
        Nullability::NonNullable,
    ));
    let mut choices = Vec::new();
    for (column, message) in [
        record,
        ("resource_proto", "opentelemetry.proto.resource.v1.Resource"),
    ] {
        for key in KEYS {
            let value = spql_call(
                "spql.proto.get",
                vec![
                    col(column),
                    descriptor.clone(),
                    lit(message),
                    lit(format!("attributes[key=\"{key}\"].value.string_value")),
                ],
            )
            .map_err(|_| DomainError::Invalid)?;
            choices.push((not_eq(value.clone(), lit("")), value));
        }
    }
    case_when(choices, None).map_err(|_| DomainError::Invalid)
}

pub(crate) fn exact_conversation(
    signal: ConversationSignal,
    id: &str,
) -> Result<Expression, DomainError> {
    validate_id(Some(id))?;
    Expression::new(eq(id_expr(signal)?, lit(id.to_owned()))).map_err(|_| DomainError::Invalid)
}

#[derive(Debug, PartialEq)]
pub struct ConversationCount {
    pub id: String,
    pub rows: u64,
    pub last_seen: u64,
}

#[derive(Debug, PartialEq)]
pub struct ConversationCounts {
    pub groups: Vec<ConversationCount>,
    pub truncated: bool,
}

/// The caller supplies the exact authorized Table. The aggregate sees all matching records
/// before its group cap. An overflow group is reported rather than returned as a real ID.
pub async fn count_conversations(
    table: &Table,
    sink: &SinkId,
    signal: ConversationSignal,
    start: u64,
    end: u64,
) -> Result<ConversationCounts, DomainError> {
    let options = group_scan(sink, signal, start, end)?;
    let batch = super::summary::aggregate(table, options).await?;
    group_counts(&batch)
}

fn group_scan(
    sink: &SinkId,
    signal: ConversationSignal,
    start: u64,
    end: u64,
) -> Result<ScanOptions, DomainError> {
    if start >= end || end - start > 86400 * 1_000_000_000 {
        return Err(DomainError::Invalid);
    }
    let id = id_expr(signal)?;
    let (clock, window) = match signal {
        ConversationSignal::Logs => (super::effective_log_time()?, super::log_window(start, end)),
        ConversationSignal::Spans => {
            let t = col("start_time_unix_nano");
            (
                t.clone(),
                and(gt_eq(t.clone(), lit(start)), lt(t, lit(end))),
            )
        }
    };
    let length =
        spql_call("spql.str.len_bytes", vec![id.clone()]).map_err(|_| DomainError::Invalid)?;
    let filter = and(
        and(eq(col("sink_id"), lit(sink.to_string())), window),
        and(
            gt(length.clone(), lit(0u64)),
            lt_eq(length, lit(MAX_ID_BYTES as u64)),
        ),
    );
    let expr = |e| Expression::new(e).map_err(|_| DomainError::Invalid);
    Ok(ScanOptions {
        projection: Some(vec![
            NamedExpression::new(GROUP, expr(id)?),
            NamedExpression::new(CLOCK, expr(clock)?),
        ]),
        filter: Some(expr(filter)?),
        emit: Some(Emit::Aggregate(Aggregate {
            groups: vec![GROUP.into()],
            max_groups: Some(128),
            aggregates: vec![NamedAggregate {
                name: LAST.into(),
                function: AggregateFunction::Max(ColumnAggregate {
                    column: CLOCK.into(),
                }),
            }],
        })),
        ..Default::default()
    })
}

fn group_counts(batch: &RecordBatch) -> Result<ConversationCounts, DomainError> {
    let ids = super::summary::strings(batch, GROUP)?;
    let rows: &UInt64Array = column(batch, ROWS_COLUMN)?;
    let other: &BooleanArray = column(batch, OTHER_COLUMN)?;
    let last: &UInt64Array = column(batch, LAST)?;
    let mut counts = ConversationCounts {
        groups: Vec::new(),
        truncated: false,
    };
    for (i, id) in ids.into_iter().enumerate() {
        if other.is_null(i) || rows.is_null(i) {
            return Err(DomainError::Unavailable);
        }
        if other.value(i) {
            counts.truncated = true;
            continue;
        }
        let id = id.ok_or(DomainError::Unavailable)?;
        if last.is_null(i) || validate_id(Some(&id)).is_err() {
            return Err(DomainError::Unavailable);
        }
        counts.groups.push(ConversationCount {
            id,
            rows: rows.value(i),
            last_seen: last.value(i),
        });
    }
    Ok(counts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use arrow_array::{ArrayRef, StringViewArray};
    use std::sync::Arc;

    #[test]
    fn overflow_is_not_a_conversation_and_large_counts_stay_exact() {
        let rows = (1u64 << 53) + 1;
        let batch = RecordBatch::try_from_iter([
            (
                GROUP,
                Arc::new(StringViewArray::from(vec![Some("chat"), None])) as ArrayRef,
            ),
            (ROWS_COLUMN, Arc::new(UInt64Array::from(vec![rows, 7]))),
            (
                OTHER_COLUMN,
                Arc::new(BooleanArray::from(vec![false, true])),
            ),
            (LAST, Arc::new(UInt64Array::from(vec![Some(100), None]))),
        ])
        .unwrap();
        assert_eq!(
            group_counts(&batch).unwrap(),
            ConversationCounts {
                groups: vec![ConversationCount {
                    id: "chat".into(),
                    rows,
                    last_seen: 100
                }],
                truncated: true
            }
        );
    }

    #[test]
    fn detail_and_group_membership_use_the_same_identifier_for_each_signal() {
        use prost::Message;
        use vortex_array::expr::proto::ExprSerializeProtoExt;
        use vortex_array::proto::expr::Expr as WireExpr;
        let id = "literal.%_ 涙";
        let sink = SinkId(uuid::Uuid::nil());
        for signal in [ConversationSignal::Logs, ConversationSignal::Spans] {
            let options = group_scan(&sink, signal, 0, 100).unwrap();
            let projection = &options.projection.as_ref().unwrap()[0].expression;
            let group = WireExpr::decode(projection.to_bytes().unwrap().as_slice()).unwrap();
            let exact = WireExpr::decode(
                exact_conversation(signal, id)
                    .unwrap()
                    .to_bytes()
                    .unwrap()
                    .as_slice(),
            )
            .unwrap();
            assert_eq!(exact.children[0], group);
            assert_eq!(exact.children[1], lit(id).serialize_proto().unwrap());
            assert!(options.limit.is_none());
        }
        assert!(validate_id(Some(&"é".repeat(512))).is_ok());
        assert!(validate_id(Some(&"é".repeat(513))).is_err());
        assert!(validate_id(Some("")).is_err());
    }
}
