use serde_json::{Value, from_value, to_value};
use spiral::api::catalog::objects::{
    AssertResourceChange, BranchId, CommitId, IdempotencyKey, OperationId, ProjectOperation,
    PublishOperationRequest, PublishRequest, ResourceChange, ResourceId, TransactionId, VersionId,
};
use spiral::{Client, SavedCommit};
use std::num::{NonZeroU64, NonZeroUsize};

use uuid::Uuid;

use crate::*;

fn sink() -> SinkId {
    SinkId(Uuid::now_v7())
}
fn scope() -> BufferScope {
    BufferScope {
        stream: "otel".into(),
        incarnation: Uuid::now_v7(),
        partition: "p0".into(),
        sink: sink(),
    }
}
fn position(scope: &BufferScope, sequence: u64) -> BufferPosition {
    BufferPosition::new(scope.clone(), sequence).unwrap()
}
fn reference(id: SinkId) -> SinkReference {
    SinkReference {
        id,
        revision: SinkRevision(1_u64.into()),
    }
}
fn intent(scope: &BufferScope) -> PublicationIntent {
    PublicationIntent {
        version: ContractVersion::V1,
        operation_id: Uuid::now_v7(),
        sink: reference(scope.sink.clone()),
        source: SourceSelection::new(vec![position(scope, 1), position(scope, 3)]).unwrap(),
        output: OutputIdentity {
            table_id: TableId(Uuid::new_v4()),
            output_id: Uuid::now_v7(),
        },
    }
}

#[test]
fn exact_selection_preserves_interleaved_gaps_and_rejects_foreign_ownership() {
    let owned = scope();
    let selection = SourceSelection::new(vec![position(&owned, 1), position(&owned, 3)]).unwrap();
    assert_eq!(
        selection
            .positions()
            .iter()
            .map(BufferPosition::sequence)
            .collect::<Vec<_>>(),
        [1, 3]
    );
    let mut foreign = owned.clone();
    foreign.sink = sink();
    assert_eq!(
        SourceSelection::new(vec![position(&owned, 1), position(&foreign, 2)]),
        Err(DomainError::Invalid)
    );
    foreign = owned.clone();
    foreign.incarnation = Uuid::now_v7();
    assert_eq!(
        SourceSelection::new(vec![position(&owned, 1), position(&foreign, 2)]),
        Err(DomainError::Invalid)
    );
    foreign = owned.clone();
    foreign.partition = "p1".into();
    assert!(SourceSelection::new(vec![position(&owned, 1), position(&foreign, 2)]).is_err());
    foreign = owned.clone();
    foreign.stream = "other".into();
    assert!(SourceSelection::new(vec![position(&owned, 1), position(&foreign, 2)]).is_err());
    assert!(SourceSelection::new(vec![position(&owned, 3), position(&owned, 1)]).is_err());
    assert!(SourceSelection::new(vec![position(&owned, 1), position(&owned, 1)]).is_err());
    assert!(BufferPosition::new(owned, 0).is_err());
}

#[test]
fn recreated_stream_rejects_old_replay_cursor() {
    let previous = scope();
    let mut recreated = previous.clone();
    recreated.incarnation = Uuid::now_v7();
    let request = ReplayRequest {
        scope: recreated,
        after: Some(position(&previous, 10)),
        max_messages: NonZeroUsize::new(10).unwrap(),
        max_payload_bytes: NonZeroUsize::new(1024).unwrap(),
    };
    assert_eq!(request.validate(), Err(DomainError::Invalid));
}

#[test]
fn checkpoints_require_exact_committed_output_and_sink() {
    let owned = scope();
    let record = PublicationRecord::new(intent(&owned)).unwrap();
    assert_eq!(
        Checkpoint::from_committed(&record),
        Err(DomainError::Invalid)
    );
    let evidence = CommitEvidence {
        identity: record.intent.output.clone(),
        catalog_commit_id: CommitId(Uuid::now_v7()),
    };
    assert_eq!(
        record.transition(PublicationState::Committed(evidence.clone())),
        Err(DomainError::Invalid)
    );
    assert_eq!(
        record.recover(RecoveryOutcome::Committed(evidence.clone())),
        Err(DomainError::Invalid)
    );
    let mut committed = record.clone();
    committed.state = PublicationState::Committed(evidence);
    let checkpoint = Checkpoint::from_committed(&committed).unwrap();
    assert_eq!(checkpoint.source(), &record.intent.source);
    let PublicationState::Committed(evidence) = &mut committed.state else {
        unreachable!()
    };
    evidence.identity.table_id = TableId(Uuid::new_v4());
    assert_eq!(
        Checkpoint::from_committed(&committed),
        Err(DomainError::Invalid)
    );
    let mut foreign = record.intent;
    foreign.sink.id = sink();
    assert_eq!(PublicationRecord::new(foreign), Err(DomainError::Invalid));
}

#[test]
fn query_authority_covers_each_source_and_expires_closed() {
    let table = TableId(Uuid::new_v4());
    let identity = QueryIdentity {
        installation: InstallationScope {
            organization_id: OrgId::from("org"),
            installation_id: ClientId::from("installation"),
        },
        user_id: UserId::from("user"),
        authority_revision: Uuid::now_v7(),
    };
    let context = AuthorizedQueryContext::from_delegated_verification(
        identity,
        10,
        vec![table.clone()],
        QueryBudget {
            max_result_rows: NonZeroU64::new(100).unwrap(),
            max_scan_bytes: NonZeroU64::new(1024).unwrap(),
            deadline_unix_nanos: 20,
        },
    )
    .unwrap();
    let mut result = QueryResult {
        version: ContractVersion::V1,
        source: vec![SourceFrontier {
            table_id: table,
            table_version_id: VersionId(Uuid::now_v7()),
        }],
        visibility: TailVisibility::Committed,
        latest_publication_at_unix_nanos: None,
        evaluated_at_unix_nanos: 1,
        completeness: Incompleteness::Complete,
        data: (),
    };
    assert_eq!(result.authorize(&context, 9), Ok(()));
    result.visibility = TailVisibility::Accepted;
    assert_eq!(result.authorize(&context, 9), Err(DomainError::Unsupported));
    result.visibility = TailVisibility::Committed;
    assert_eq!(result.authorize(&context, 10), Err(DomainError::NotFound));
    assert_eq!(
        result.authorize(&context, 20),
        Err(DomainError::DeadlineExceeded)
    );
    result.source.push(SourceFrontier {
        table_id: TableId(Uuid::new_v4()),
        table_version_id: VersionId(Uuid::now_v7()),
    });
    assert_eq!(result.authorize(&context, 9), Err(DomainError::NotFound));
}

#[test]
fn enrichment_cannot_change_cardinality_or_reuse_raw_table() {
    let source = SourceFrontier {
        table_id: TableId(Uuid::new_v4()),
        table_version_id: VersionId(Uuid::now_v7()),
    };
    let mut binding = EnrichmentBinding {
        version: ContractVersion::V1,
        source: source.clone(),
        enrichment: source,
        definition_revision: Uuid::now_v7(),
        alignment: Alignment {
            id: Uuid::now_v7(),
            source_rows: 10,
            enrichment_rows: 10,
        },
    };
    assert_eq!(binding.validate(), Err(DomainError::Invalid));
    binding.enrichment.table_id = TableId(Uuid::new_v4());
    assert_eq!(binding.validate(), Ok(()));
    binding.alignment.enrichment_rows = 9;
    assert_eq!(binding.validate(), Err(DomainError::Invalid));
}

// Construct a no-I/O public SDK operation with generated contract objects, then use the
// public resume/save path. This fixture establishes model transitions, not Catalog behavior.
fn prepared(identity: OutputIdentity) -> PreparedOutput {
    let operation_id = Uuid::now_v7();
    let publication = PublishRequest {
        base_commit_id: CommitId(Uuid::now_v7()),
        branch_id: BranchId(Uuid::now_v7()),
        expected_head_commit_id: None,
        idempotency_key: IdempotencyKey::new(operation_id.to_string()).unwrap(),
        message: None,
        namespace: vec![],
        resources: vec![ResourceChange::Assert(AssertResourceChange {
            expected: None,
            resource_id: ResourceId(identity.table_id.0),
        })],
        transaction_id: TransactionId(Uuid::now_v7()),
    };
    let request = PublishOperationRequest {
        operation: ProjectOperation {
            operation_id: OperationId(operation_id),
            input: to_value(&publication).unwrap(),
            result: Value::Null,
        },
        publication,
    };
    let saved: SavedCommit = from_value(to_value(request).unwrap()).unwrap();
    let client = Client::builder()
        .api_url("https://unused.invalid")
        .build()
        .unwrap();
    let project = client.project("fixture").unwrap();
    let frozen = project.resume_commit(saved).unwrap();
    PreparedOutput::from_frozen(identity, &frozen)
}

#[test]
fn publication_uncertainty_can_only_retry_the_same_saved_operation() {
    let record = PublicationRecord::new(intent(&scope())).unwrap();
    let output = prepared(record.intent.output.clone());
    let prepared_record = record
        .transition(PublicationState::Prepared(output.clone()))
        .unwrap();
    let in_flight = prepared_record
        .transition(PublicationState::InFlight(output.clone()))
        .unwrap();
    let ambiguous = in_flight
        .transition(PublicationState::Ambiguous(output.clone()))
        .unwrap();
    assert_eq!(
        ambiguous.transition(PublicationState::Prepared(output.clone())),
        Err(DomainError::Invalid)
    );
    assert_eq!(
        ambiguous.transition(PublicationState::IntentRecorded),
        Err(DomainError::Invalid)
    );
    // Same output identity is insufficient: a different frozen Catalog operation is rejected.
    let replacement = prepared(record.intent.output.clone());
    assert_eq!(
        ambiguous.recover(RecoveryOutcome::SafeToRetry(replacement)),
        Err(DomainError::Invalid)
    );
    let retry = ambiguous
        .recover(RecoveryOutcome::SafeToRetry(output.clone()))
        .unwrap();
    let PublicationState::Prepared(recovered) = &retry.state else {
        panic!("expected prepared")
    };
    assert_eq!(recovered.saved_commit(), output.saved_commit());
    assert_eq!(
        recovered.catalog_operation_id(),
        output.catalog_operation_id()
    );
    let in_flight = retry
        .transition(PublicationState::InFlight(output.clone()))
        .unwrap();
    let committed = in_flight
        .recover(RecoveryOutcome::Committed(CommitEvidence {
            identity: record.intent.output.clone(),
            catalog_commit_id: CommitId(Uuid::now_v7()),
        }))
        .unwrap();
    assert_eq!(
        Checkpoint::from_committed(&committed).unwrap().source(),
        &record.intent.source
    );
    assert!(committed.recover(RecoveryOutcome::StillAmbiguous).is_err());
    let foreign = OutputIdentity {
        table_id: TableId(Uuid::new_v4()),
        output_id: Uuid::now_v7(),
    };
    assert!(
        record
            .transition(PublicationState::Prepared(prepared(foreign)))
            .is_err()
    );
    let blocked = ambiguous
        .recover(RecoveryOutcome::Unsupported {
            platform_issue: "owner/repo#1".into(),
        })
        .unwrap();
    assert!(matches!(
        blocked.state,
        PublicationState::RecoveryBlocked { .. }
    ));
    assert!(Checkpoint::from_committed(&blocked).is_err());
    assert!(
        blocked
            .recover(RecoveryOutcome::SafeToRetry(output))
            .is_ok()
    );
}
