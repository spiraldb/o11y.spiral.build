//! Golden rows for the Go o11y collector's projection, from this crate's projection.
//!
//! `collector/testdata/projection/cases.json` lists OTLP requests as a stock Collector sends
//! them and the destination schema each is written into. This test projects each one and
//! checks the stored expectation: `<case>.arrow` for rows, `<case>.empty` for a request with
//! none, `<case>.invalid` or `<case>.unavailable` for a refusal. With
//! `O11Y_UPDATE_COLLECTOR_GOLDENS=1` it rewrites them instead. The collector has no sink record,
//! so `sink_id` holds the sink's Project and `sink_revision` is null; this test sets both.
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use arrow_array::{ArrayRef, RecordBatch, StringArray, UInt64Array, new_null_array};
use arrow_ipc::reader::FileReader;
use arrow_ipc::writer::FileWriter;
use arrow_schema::{DataType, Field, Schema, SchemaRef};
use o11y_model::{
    ClientId, ContractVersion, InstallationScope, OrgId, ProcessingRevision,
    ResourceStringPromotion, Signal, SignalDestination, SinkId, SinkReference, SinkRevision,
    SinkSnapshot, TableId, logs_processor_revision,
};
use o11y_telemetry::{Logs, Metrics, Traces};
use serde::Deserialize;
use uuid::Uuid;

use crate::append_schema::align_batch;
use crate::{
    StorageError, TIMESTAMP_COLUMN, logs_schema, metrics_schema, project_logs_for_schema,
    project_metrics, project_traces, traces_schema,
};

const INGESTED_AT: u64 = 1_700_000_000_123_456_789;
const PROJECT: &str = "proj_golden";
const RESOURCE_ATTRIBUTE_KEY: &str = "o11y.resource_attribute";

#[derive(Deserialize)]
struct Case {
    name: String,
    signal: String,
    input: String,
    #[serde(default)]
    resource_columns: Vec<Mapping>,
    #[serde(default)]
    extra_columns: Vec<Extra>,
    #[serde(default)]
    drop_timestamp: bool,
}

#[derive(Deserialize)]
struct Mapping {
    column: String,
    attribute: String,
}

#[derive(Deserialize)]
struct Extra {
    name: String,
    #[serde(rename = "type")]
    dtype: String,
}

fn directory() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../collector/testdata/projection")
}

fn destination(signal: Signal, schema: u128, processor: Uuid) -> SignalDestination {
    SignalDestination {
        signal,
        table_id: TableId(Uuid::from_u128(1)),
        processing: ProcessingRevision {
            schema: Uuid::from_u128(schema),
            processor,
        },
    }
}

fn snapshot(promotions: &[ResourceStringPromotion]) -> SinkSnapshot {
    SinkSnapshot {
        version: ContractVersion::V1,
        reference: SinkReference {
            id: SinkId(Uuid::from_u128(2)),
            revision: SinkRevision(1.into()),
        },
        installation: InstallationScope {
            organization_id: OrgId::from("org_golden"),
            installation_id: ClientId::from("inst_golden"),
        },
        destinations: vec![
            destination(
                Signal::Logs,
                0x914b1e43_7696_4dbb_9b65_6137b10f753c,
                logs_processor_revision(promotions).expect("valid golden mappings"),
            ),
            destination(
                Signal::Traces,
                0x5033820e_b9a8_41f6_a061_4ee5183b1782,
                Uuid::from_u128(0x72b875f0_0d89_4340_8f86_8675d8ebc39b),
            ),
            destination(
                Signal::Metrics,
                0xad721eff_bf34_4ae2_9c0b_1d073219a0e9,
                Uuid::from_u128(0x9f20d645_588c_4fd7_81f9_d63a7cba2795),
            ),
        ],
        allowed_producer_ids: vec![],
    }
}

/// The destination schema: the canonical one, the mapped columns, then the Table's own additions.
fn target(case: &Case, canonical: SchemaRef) -> SchemaRef {
    let mut fields: Vec<Field> = canonical
        .fields()
        .iter()
        .filter(|f| !(case.drop_timestamp && f.name() == TIMESTAMP_COLUMN))
        .map(|f| f.as_ref().clone())
        .collect();
    for mapping in &case.resource_columns {
        fields.push(
            Field::new(&mapping.column, DataType::Utf8, true).with_metadata(HashMap::from([(
                RESOURCE_ATTRIBUTE_KEY.to_owned(),
                mapping.attribute.clone(),
            )])),
        );
    }
    for extra in &case.extra_columns {
        let dtype = match extra.dtype.as_str() {
            "utf8" => DataType::Utf8,
            "int64" => DataType::Int64,
            other => panic!("unknown golden column type {other}"),
        };
        fields.push(Field::new(&extra.name, dtype, true));
    }
    Arc::new(Schema::new(fields))
}

fn project(case: &Case, raw: Vec<u8>) -> Result<RecordBatch, StorageError> {
    let promotions = case
        .resource_columns
        .iter()
        .map(|m| ResourceStringPromotion {
            column_name: m.column.clone(),
            attribute_key: m.attribute.clone(),
        })
        .collect::<Vec<_>>();
    let snapshot = snapshot(&promotions);
    let batch = match case.signal.as_str() {
        "logs" => {
            let logs = Logs::decode(raw).expect("golden logs input decodes");
            let schema = target(case, logs_schema());
            project_logs_for_schema(&logs, &snapshot, INGESTED_AT, &schema, &promotions)?
        }
        "traces" => {
            let traces = Traces::decode(raw).expect("golden traces input decodes");
            let batch = project_traces(&traces, &snapshot, INGESTED_AT)?;
            align_batch(batch, target(case, traces_schema()))?
        }
        "metrics" => {
            let metrics = Metrics::decode(raw).expect("golden metrics input decodes");
            let batch = project_metrics(&metrics, &snapshot, INGESTED_AT)?;
            align_batch(batch, target(case, metrics_schema()))?
        }
        other => panic!("unknown golden signal {other}"),
    };
    Ok(with_collector_provenance(batch))
}

fn with_collector_provenance(batch: RecordBatch) -> RecordBatch {
    let rows = batch.num_rows();
    let schema = batch.schema();
    let columns = schema
        .fields()
        .iter()
        .zip(batch.columns())
        .map(|(field, column)| -> ArrayRef {
            match field.name().as_str() {
                "sink_id" => Arc::new(StringArray::from(vec![PROJECT; rows])),
                "sink_revision" => new_null_array(&DataType::UInt64, rows),
                _ => Arc::clone(column),
            }
        })
        .collect();
    let batch = RecordBatch::try_new(schema, columns).expect("same schema");
    debug_assert!(
        batch
            .column_by_name("sink_revision")
            .is_none_or(|c| c.as_any().downcast_ref::<UInt64Array>().is_some())
    );
    batch
}

fn write_ipc(path: &Path, batch: &RecordBatch) {
    let mut out = Vec::new();
    let mut writer = FileWriter::try_new(&mut out, &batch.schema()).expect("IPC writer");
    writer.write(batch).expect("IPC batch");
    writer.finish().expect("IPC footer");
    drop(writer);
    fs::write(path, out).expect("write golden");
}

fn read_ipc(path: &Path) -> RecordBatch {
    let reader = FileReader::try_new(fs::File::open(path).expect("golden exists"), None)
        .expect("golden IPC");
    let batches = reader
        .collect::<Result<Vec<_>, _>>()
        .expect("golden batches");
    assert_eq!(batches.len(), 1, "{}", path.display());
    batches.into_iter().next().expect("one batch")
}

#[test]
fn collector_projection_goldens_match_the_intake() {
    let dir = directory();
    let update = std::env::var_os("O11Y_UPDATE_COLLECTOR_GOLDENS").is_some();
    let cases: Vec<Case> =
        serde_json::from_slice(&fs::read(dir.join("cases.json")).expect("golden case manifest"))
            .expect("golden case manifest parses");
    assert!(!cases.is_empty());
    for case in &cases {
        let raw = fs::read(dir.join(&case.input)).expect("golden input");
        let outcome = match project(case, raw) {
            Ok(batch) if batch.num_rows() == 0 => Err("empty"),
            Ok(batch) => Ok(batch),
            Err(StorageError::Invalid) => Err("invalid"),
            Err(StorageError::Unavailable) => Err("unavailable"),
            Err(error) => panic!("{}: unexpected {error:?}", case.name),
        };
        let stem = dir.join(&case.name);
        if update {
            for suffix in ["arrow", "empty", "invalid", "unavailable"] {
                let _ = fs::remove_file(stem.with_extension(suffix));
            }
            match &outcome {
                Ok(batch) => write_ipc(&stem.with_extension("arrow"), batch),
                Err(kind) => fs::write(stem.with_extension(kind), b"").expect("write marker"),
            }
            continue;
        }
        match outcome {
            Ok(batch) => assert_eq!(
                batch,
                read_ipc(&stem.with_extension("arrow")),
                "{}: the intake's rows differ from the golden",
                case.name
            ),
            Err(kind) => assert!(
                stem.with_extension(kind).exists(),
                "{}: the intake reports {kind}, which the golden does not",
                case.name
            ),
        }
    }
}
