use o11y_model::{
    ClientId, ContractVersion, CurrentSink, DomainError, InstallationScope, OrgId,
    ProcessingRevision, Signal, SignalDestination, SinkId, SinkLifecycle, SinkReference,
    SinkRevision, SinkSnapshot, TableId, WorkloadId,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{NamedSink, TableBinding};

/// Owned persistence format, deliberately distinct from endpoint objects.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RevisionV1 {
    version: u32,
    sink: Uuid,
    revision: u64,
    organization: String,
    installation: String,
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    logs_binding: Option<TableBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    traces_binding: Option<TableBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    metrics_binding: Option<TableBinding>,
    lifecycle: LifecycleV1,
    destinations: Vec<DestinationV1>,
    producers: Vec<String>,
}
#[derive(Serialize, Deserialize)]
enum LifecycleV1 {
    Active,
    Suspended,
    Deleted,
    Uninstalled,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DestinationV1 {
    signal: u8,
    table: Uuid,
    schema: Uuid,
    processor: Uuid,
}

pub(crate) fn encode(value: &NamedSink) -> Result<Vec<u8>, DomainError> {
    validate(value)?;
    let snapshot = &value.sink.snapshot;
    let record = RevisionV1 {
        version: 1,
        sink: snapshot.reference.id.0,
        revision: snapshot.reference.revision.0.0,
        organization: snapshot.installation.organization_id.to_string(),
        installation: snapshot.installation.installation_id.to_string(),
        name: value.name.clone(),
        logs_binding: value.logs_binding.clone(),
        traces_binding: value.traces_binding.clone(),
        metrics_binding: value.metrics_binding.clone(),
        lifecycle: match value.sink.lifecycle {
            SinkLifecycle::Active => LifecycleV1::Active,
            SinkLifecycle::Suspended => LifecycleV1::Suspended,
            SinkLifecycle::Deleted => LifecycleV1::Deleted,
            SinkLifecycle::Uninstalled => LifecycleV1::Uninstalled,
        },
        destinations: snapshot
            .destinations
            .iter()
            .map(|d| {
                Ok(DestinationV1 {
                    signal: match d.signal {
                        Signal::Logs => 1,
                        Signal::Metrics => 2,
                        Signal::Traces => 3,
                        _ => return Err(DomainError::Invalid),
                    },
                    table: d.table_id.0,
                    schema: d.processing.schema,
                    processor: d.processing.processor,
                })
            })
            .collect::<Result<_, _>>()?,
        producers: snapshot
            .allowed_producer_ids
            .iter()
            .map(ToString::to_string)
            .collect(),
    };
    serde_json::to_vec(&record).map_err(|_| DomainError::Invalid)
}

pub(crate) fn decode(bytes: &[u8]) -> Result<NamedSink, DomainError> {
    require_version(bytes)?;
    let record: RevisionV1 = serde_json::from_slice(bytes).map_err(|_| DomainError::Invalid)?;
    if record.version != 1 {
        return Err(DomainError::Invalid);
    }
    let value = NamedSink {
        name: record.name,
        logs_binding: record.logs_binding,
        traces_binding: record.traces_binding,
        metrics_binding: record.metrics_binding,
        sink: CurrentSink {
            lifecycle: match record.lifecycle {
                LifecycleV1::Active => SinkLifecycle::Active,
                LifecycleV1::Suspended => SinkLifecycle::Suspended,
                LifecycleV1::Deleted => SinkLifecycle::Deleted,
                LifecycleV1::Uninstalled => SinkLifecycle::Uninstalled,
            },
            snapshot: SinkSnapshot {
                version: ContractVersion::V1,
                reference: SinkReference {
                    id: SinkId(record.sink),
                    revision: SinkRevision(record.revision.into()),
                },
                installation: InstallationScope {
                    organization_id: OrgId::from(record.organization),
                    installation_id: ClientId::from(record.installation),
                },
                destinations: record
                    .destinations
                    .into_iter()
                    .map(|d| {
                        Ok(SignalDestination {
                            signal: match d.signal {
                                1 => Signal::Logs,
                                2 => Signal::Metrics,
                                3 => Signal::Traces,
                                _ => return Err(DomainError::Invalid),
                            },
                            table_id: TableId(d.table),
                            processing: ProcessingRevision {
                                schema: d.schema,
                                processor: d.processor,
                            },
                        })
                    })
                    .collect::<Result<_, _>>()?,
                allowed_producer_ids: record.producers.into_iter().map(WorkloadId::from).collect(),
            },
        },
    };
    validate(&value)?;
    Ok(value)
}

pub(crate) fn validate(value: &NamedSink) -> Result<(), DomainError> {
    let snapshot = &value.sink.snapshot;
    snapshot.validate()?;
    for (signal, binding) in [
        (Signal::Logs, &value.logs_binding),
        (Signal::Traces, &value.traces_binding),
        (Signal::Metrics, &value.metrics_binding),
    ] {
        if let Some(binding) = binding {
            binding.validate()?;
            if !snapshot
                .destinations
                .iter()
                .any(|destination| destination.signal == signal)
            {
                return Err(DomainError::Invalid);
            }
        }
    }
    if value.name.trim().is_empty()
        || value.name.len() > 256
        || value.name.chars().any(char::is_control)
        || snapshot.reference.revision.0.0 == 0
        || snapshot.reference.revision.0.0 > i64::MAX as u64
        || snapshot
            .allowed_producer_ids
            .iter()
            .enumerate()
            .any(|(i, id)| snapshot.allowed_producer_ids[..i].contains(id))
    {
        return Err(DomainError::Invalid);
    }
    Ok(())
}

/// Read only the format discriminator before interpreting any typed payload.
pub(crate) fn require_version(bytes: &[u8]) -> Result<(), DomainError> {
    #[derive(Deserialize)]
    struct Header {
        version: u32,
    }
    let header: Header = serde_json::from_slice(bytes).map_err(|_| DomainError::Invalid)?;
    if header.version != 1 {
        return Err(DomainError::Invalid);
    }
    Ok(())
}
