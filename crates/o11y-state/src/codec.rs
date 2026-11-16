use o11y_model::{
    ClientId, ContractVersion, CurrentSink, DomainError, HttpColumnIds, InstallationScope, OrgId,
    ProcessingRevision, ResourceStringPromotion, Signal, SignalDestination, SinkId, SinkLifecycle,
    SinkReference, SinkRevision, SinkSnapshot, TableId, WorkloadId, logs_processor_revision,
    validate_resource_string_promotions,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{NamedSink, TableBinding};

/// Owned persistence format, deliberately distinct from endpoint objects.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RevisionRecord {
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    log_resource_columns: Option<Vec<PromotionV2>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    http_column_ids: Option<[Uuid; 2]>,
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

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PromotionV2 {
    column_name: String,
    attribute_key: String,
}

pub(crate) fn encode(value: &NamedSink) -> Result<Vec<u8>, DomainError> {
    validate(value)?;
    let snapshot = &value.sink.snapshot;
    let record = RevisionRecord {
        version: 2,
        sink: snapshot.reference.id.0,
        revision: snapshot.reference.revision.0.0,
        organization: snapshot.installation.organization_id.to_string(),
        installation: snapshot.installation.installation_id.to_string(),
        name: value.name.clone(),
        http_column_ids: value.http_column_ids.map(|ids| [ids.method, ids.status]),
        log_resource_columns: Some(
            value
                .log_resource_columns
                .iter()
                .map(|p| PromotionV2 {
                    column_name: p.column_name.clone(),
                    attribute_key: p.attribute_key.clone(),
                })
                .collect(),
        ),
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
    let record: RevisionRecord = serde_json::from_slice(bytes).map_err(|_| DomainError::Invalid)?;
    if (record.version == 1
        && (record.log_resource_columns.is_some() || record.http_column_ids.is_some()))
        || (record.version == 2 && record.log_resource_columns.is_none())
    {
        return Err(DomainError::Invalid);
    }
    let value = NamedSink {
        http_column_ids: record
            .http_column_ids
            .map(|[method, status]| HttpColumnIds { method, status }),
        name: record.name,
        log_resource_columns: record
            .log_resource_columns
            .unwrap_or_default()
            .into_iter()
            .map(|p| ResourceStringPromotion {
                column_name: p.column_name,
                attribute_key: p.attribute_key,
            })
            .collect(),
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
    if let Some(ids) = value.http_column_ids {
        ids.validate()?;
        if value.logs_binding.is_none() {
            return Err(DomainError::Invalid);
        }
    }
    validate_resource_string_promotions(&value.log_resource_columns)?;
    if !value.log_resource_columns.is_empty() {
        let expected = logs_processor_revision(&value.log_resource_columns)?;
        if !snapshot
            .destinations
            .iter()
            .any(|d| d.signal == Signal::Logs && d.processing.processor == expected)
        {
            return Err(DomainError::Invalid);
        }
    }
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
    if !matches!(header.version, 1 | 2) {
        return Err(DomainError::Invalid);
    }
    Ok(())
}

/// The SQL discriminator and owned payload discriminator must agree.
pub(crate) fn decode_versioned(bytes: &[u8], version: i32) -> Result<NamedSink, DomainError> {
    #[derive(Deserialize)]
    struct Header {
        version: i32,
    }
    let header: Header = serde_json::from_slice(bytes).map_err(|_| DomainError::Invalid)?;
    if header.version != version {
        return Err(DomainError::Invalid);
    }
    decode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn old_payloads_default_empty_and_v2_requires_explicit_valid_definitions() {
        let old = include_bytes!("../tests/fixtures/sink-v1-revision-1.json");
        let mut value = decode_versioned(old, 1).unwrap();
        assert!(value.log_resource_columns.is_empty());
        value.log_resource_columns = vec![ResourceStringPromotion {
            column_name: "attr_env".into(),
            attribute_key: "deployment.environment".into(),
        }];
        value
            .sink
            .snapshot
            .destinations
            .iter_mut()
            .find(|d| d.signal == Signal::Logs)
            .unwrap()
            .processing
            .processor = logs_processor_revision(&value.log_resource_columns).unwrap();
        value.logs_binding = Some(TableBinding::new("project_codec", "main", "logs").unwrap());
        value.http_column_ids = Some(HttpColumnIds {
            method: Uuid::new_v4(),
            status: Uuid::new_v4(),
        });
        let bytes = encode(&value).unwrap();
        assert_eq!(decode_versioned(&bytes, 2).unwrap(), value);
        assert_eq!(decode_versioned(&bytes, 1), Err(DomainError::Invalid));
        assert_eq!(decode_versioned(old, 2), Err(DomainError::Invalid));
        let mut json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        for version in [1, 3] {
            json["version"] = version.into();
            assert_eq!(
                decode(&serde_json::to_vec(&json).unwrap()),
                Err(DomainError::Invalid)
            );
        }
        json["version"] = 2.into();
        json.as_object_mut().unwrap().remove("log_resource_columns");
        assert_eq!(
            decode(&serde_json::to_vec(&json).unwrap()),
            Err(DomainError::Invalid)
        );
        value.sink.snapshot.destinations[0].processing.processor = Uuid::new_v4();
        assert_eq!(encode(&value), Err(DomainError::Invalid));
    }
}
