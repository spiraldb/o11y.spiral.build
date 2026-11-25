//! Bounded operator qualification on unique temporary Tables, through public SDK APIs.
//! This proves segment acceptance, folding and exact signal values, not installation authority.
//! Requires explicit operator credentials, Project and ScanDAL. Drops only its own Tables.
use std::sync::Arc;
use std::time::{Duration, Instant};

use arrow_array::RecordBatch;
use o11y_model::{
    ClientId, ContractVersion, InstallationScope, OrgId, ProcessingRevision, Signal,
    SignalDestination, SinkId, SinkReference, SinkRevision, SinkSnapshot, TableId,
};
use o11y_storage::{
    IngestTable, SpiralLogsWriter, SpiralMetricsWriter, SpiralTracesWriter, logs_schema,
    metrics_schema, project_logs, project_metrics, project_traces, traces_schema,
};
use o11y_telemetry::{Logs, Metrics, Traces};
use spiral::api::tasks::{
    TableFoldDefinition, TaskDefinition, TaskReadTarget, TaskReadTargetLatestOnBranch,
};
use spiral::{Client, Config, Project, Run, ScanOptions};
use uuid::Uuid;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

async fn qualify(
    project: &Project,
    organization: &str,
    run: Uuid,
    owned: &mut Vec<(String, Uuid)>,
) -> Result<()> {
    let logs = Logs::decode(include_bytes!("../../../fixtures/otel/logs.pb").to_vec())?;
    let traces = Traces::decode(include_bytes!("../../../fixtures/otel/traces.pb").to_vec())?;
    let metrics = Metrics::decode(include_bytes!("../../../fixtures/otel/metrics.pb").to_vec())?;
    for (signal, path, schema) in [
        (Signal::Logs, "logs", logs_schema()),
        (Signal::Traces, "traces", traces_schema()),
        (Signal::Metrics, "metrics", metrics_schema()),
    ] {
        let path = format!("o11y_ingest_proof_{}_{path}", run.simple());
        let path = path.as_str();
        let head = project.branch("main").await?;
        let table = project.write_table(RecordBatch::new_empty(schema)).await?;
        let id = TableId(table.identity().resource_id);
        let mut commit = head.commit();
        commit.create_table(path, &table)?;
        owned.push((path.to_owned(), id.0));
        commit.publish().await?;
        let scope = InstallationScope {
            organization_id: OrgId::from(organization.to_owned()),
            installation_id: ClientId::from("client_operator_fixture"),
        };
        let snapshot = SinkSnapshot {
            version: ContractVersion::V1,
            reference: SinkReference {
                id: SinkId(Uuid::new_v4()),
                revision: SinkRevision(1.into()),
            },
            installation: scope.clone(),
            destinations: vec![SignalDestination {
                signal: signal.clone(),
                table_id: id.clone(),
                processing: ProcessingRevision {
                    schema: Uuid::new_v4(),
                    processor: Uuid::new_v4(),
                },
            }],
            allowed_producer_ids: vec![],
        };
        let ingest = Arc::new(IngestTable::new(id.clone()));
        let started = Instant::now();
        let expected = match signal {
            Signal::Logs => {
                let writer = SpiralLogsWriter::new(
                    project.clone(),
                    "main".into(),
                    path.into(),
                    scope,
                    id.clone(),
                )?
                .with_ingest_table(ingest)?;
                for _ in 0..2 {
                    writer.publish(&snapshot, &logs).await?;
                }
                project_logs(&logs, &snapshot, 0)?
            }
            Signal::Traces => {
                let writer = SpiralTracesWriter::new(
                    project.clone(),
                    "main".into(),
                    path.into(),
                    scope,
                    id.clone(),
                )?
                .with_ingest_table(ingest)?;
                for _ in 0..2 {
                    writer.publish(&snapshot, &traces).await?;
                }
                project_traces(&traces, &snapshot, 0)?
            }
            Signal::Metrics => {
                let writer = SpiralMetricsWriter::new(
                    project.clone(),
                    "main".into(),
                    path.into(),
                    scope,
                    id.clone(),
                )?
                .with_ingest_table(ingest)?;
                for _ in 0..2 {
                    writer.publish(&snapshot, &metrics).await?;
                }
                project_metrics(&metrics, &snapshot, 0)?
            }
            _ => unreachable!(),
        };
        println!(
            "signal={path} table={id} accepted_rows={} acceptance_ms={}",
            expected.num_rows() * 2,
            started.elapsed().as_millis()
        );
        // The operator submits this fold. No app identity receives Task permissions.
        project
            .submit_task(
                TaskDefinition::TableFold(TableFoldDefinition {
                    table_resource_id: id.0,
                    read_target: TaskReadTarget::LatestOnBranch(TaskReadTargetLatestOnBranch {
                        branch_id: head.branch_id().as_uuid(),
                    }),
                }),
                None,
                Run::Remote,
            )
            .await?;
        let deadline = Instant::now() + Duration::from_secs(180);
        loop {
            let table = project.table("main", path).await?;
            let mut stream = table.scan(ScanOptions::default()).await?.into_stream();
            let mut rows = Vec::new();
            while let Some(batch) = stream.next_batch().await {
                let batch = batch?;
                if rows.len() + batch.num_rows() > expected.num_rows() * 2 {
                    return Err("unexpected extra rows".into());
                }
                for row in 0..batch.num_rows() {
                    rows.push(batch.slice(row, 1));
                }
            }
            if rows.len() == expected.num_rows() * 2 {
                verify_rows(&expected, &rows)?;
                println!(
                    "signal={path} verified_rows={} visibility_ms={}",
                    rows.len(),
                    started.elapsed().as_millis()
                );
                break;
            }
            if Instant::now() >= deadline {
                return Err("fold visibility deadline exceeded".into());
            }
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
    }
    Ok(())
}

fn verify_rows(expected: &RecordBatch, rows: &[RecordBatch]) -> Result<()> {
    let mut counts = vec![0; expected.num_rows()];
    for row in rows {
        let matched = (0..expected.num_rows())
            .find(|&index| {
                expected
                    .schema()
                    .fields()
                    .iter()
                    .enumerate()
                    .all(|(column, field)| {
                        field.name() == "ingested_at_unix_nano"
                            || row.column_by_name(field.name()).is_some_and(|actual| {
                                actual.to_data()
                                    == expected.column(column).slice(index, 1).to_data()
                            })
                    })
            })
            .ok_or("stored row differs from native projection")?;
        counts[matched] += 1;
    }
    if counts.iter().any(|&count| count != 2) {
        return Err("unexpected row multiplicity".into());
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let organization = std::env::var("O11Y_QUALIFY_ORGANIZATION")?;
    let scandal = std::env::var("O11Y_QUALIFY_SCANDAL_URL")?;
    let config = Config::builder()
        .scandal_url(scandal)
        .bearer_token(std::env::var("SPIRAL_TOKEN")?)
        .load()
        .await?;
    let client = Client::from_config(&config)?;
    let run = Uuid::new_v4();
    let project_id = std::env::var("O11Y_QUALIFY_PROJECT")?;
    let project = client.project(&project_id)?;
    if project.get().await?.organization_id != organization {
        return Err("operator Project is in a different organization".into());
    }
    println!("fixture_project={project_id} run={run}");
    let mut owned = Vec::new();
    let result = tokio::time::timeout(
        Duration::from_secs(600),
        qualify(&project, &organization, run, &mut owned),
    )
    .await
    .unwrap_or_else(|_| Err("qualification deadline exceeded".into()));
    // Re-resolve and assert exact owned identities. Concurrent folds may advance main.
    for (path, id) in owned {
        let mut cleaned = false;
        for _ in 0..5 {
            let head = project.branch("main").await?;
            let table = head.table(&path).await?;
            if table.identity().resource_id != id {
                return Err(format!("cleanup identity changed for {path}").into());
            }
            let mut commit = head.commit();
            commit.drop_table(&table)?;
            if commit.publish().await.is_ok() {
                cleaned = true;
                break;
            }
        }
        if !cleaned {
            return Err(format!("cleanup failed for {path}").into());
        }
        println!("cleaned_table={path}");
    }
    result
}
