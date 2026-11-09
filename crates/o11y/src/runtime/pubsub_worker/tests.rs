use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::future::pending;

use bytes::Bytes;
use o11y_model::{
    AcceptedEnvelope, ContractVersion, Signal, SinkReference, SinkRevision, WorkloadId,
};
use o11y_telemetry::Logs;
use tokio::sync::Notify;
use uuid::Uuid;

use super::*;
use crate::runtime::pubsub_message::fixture_message;
use crate::runtime::pubsub_transport::tests::Emulator;
use crate::runtime::pubsub_transport::{LEASE_EXTENSION, PubSubPublisher};

fn queued(sink: SinkId, revision: u64) -> QueuedLogs {
    QueuedLogs {
        envelope: AcceptedEnvelope {
            version: ContractVersion::V1,
            operation_id: Uuid::now_v7(),
            sink: SinkReference {
                id: sink,
                revision: SinkRevision(revision.into()),
            },
            signal: Signal::Logs,
            producer_id: WorkloadId::from("work_test"),
            accepted_at_unix_nanos: 1,
            protobuf: Bytes::new(),
        },
        logs: Logs::decode(Vec::new()).unwrap(),
        size: LogWriteSize {
            rows: 1,
            raw_bytes: 16,
            projected_bytes: 32,
        },
    }
}

#[test]
fn coalescing_requires_the_same_sink_and_immutable_revision() {
    let sink = SinkId(Uuid::now_v7());
    let first = queued(sink.clone(), 1);
    let mut same = queued(sink.clone(), 1);
    assert_eq!(
        combined_size(&first, first.size, &same),
        Some(LogWriteSize {
            rows: 2,
            raw_bytes: 32,
            projected_bytes: 64
        })
    );
    assert_eq!(combined_size(&first, first.size, &queued(sink, 2)), None);
    assert_eq!(
        combined_size(&first, first.size, &queued(SinkId(Uuid::now_v7()), 1)),
        None,
    );
    same.envelope.signal = Signal::Traces;
    assert_eq!(combined_size(&first, first.size, &same), None);
}

#[test]
fn coalescing_respects_raw_byte_window_and_writer_limits() {
    let sink = SinkId(Uuid::now_v7());
    let first = queued(sink.clone(), 1);
    let next = queued(sink, 1);
    for size in [
        LogWriteSize {
            rows: 10_000,
            ..first.size
        },
        LogWriteSize {
            raw_bytes: MAX_BATCH_RAW_BYTES,
            ..first.size
        },
        LogWriteSize {
            projected_bytes: 16 * 1024 * 1024,
            ..first.size
        },
    ] {
        assert_eq!(combined_size(&first, size, &next), None);
    }
}

#[tokio::test]
async fn acknowledgments_follow_successful_publication() {
    let published = Cell::new(false);
    let acked = Cell::new(false);
    let result = commit_then_ack(
        async {
            assert!(!acked.get());
            published.set(true);
            Ok(())
        },
        || {
            assert!(published.get());
            acked.set(true);
        },
    )
    .await;
    assert_eq!(result, Ok(()));
    assert!(acked.get());
}

#[tokio::test]
async fn failure_and_cancellation_leave_deliveries_unacknowledged() {
    let ack = || panic!("uncommitted delivery acknowledged");
    for error in [
        PublishError::Invalid,
        PublishError::NotFound,
        PublishError::Unavailable,
        PublishError::Ambiguous,
    ] {
        assert_eq!(commit_then_ack(async { Err(error) }, ack).await, Err(error));
    }

    let commit = commit_then_ack(pending(), ack);
    tokio::pin!(commit);
    assert!(futures::poll!(commit.as_mut()).is_pending());
}

#[tokio::test]
#[ignore = "requires a local Google Cloud Pub/Sub emulator"]
async fn pubsub_emulator_recovers_interrupted_and_failed_commits() {
    const TEST_DEADLINE: Duration = Duration::from_secs(25);

    let emulator = Emulator::start().await;
    let publisher = PubSubPublisher::build(&emulator.topic, Some(&emulator.endpoint), 1)
        .await
        .unwrap();
    let sink = SinkId(Uuid::now_v7());
    let now = u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
    )
    .unwrap();
    let expected = BTreeMap::from([(Uuid::now_v7(), now), (Uuid::now_v7(), now + 1)]);
    for (&operation, &accepted_at) in &expected {
        timeout(
            TEST_DEADLINE,
            publisher.publish(fixture_message(&sink, operation, accepted_at)),
        )
        .await
        .unwrap()
        .unwrap();
    }

    let subscriber = emulator_subscriber(&emulator).await;
    let interrupt = Notify::new();
    timeout(
        TEST_DEADLINE,
        run_consumer(
            &subscriber,
            &sink,
            async |logs| {
                assert_eq!(logs.len(), expected.len());
                let actual = logs
                    .iter()
                    .map(|queued| {
                        (
                            queued.envelope.operation_id,
                            queued.envelope.accepted_at_unix_nanos,
                        )
                    })
                    .collect::<BTreeMap<_, _>>();
                assert_eq!(actual, expected);
                interrupt.notify_one();
                pending().await
            },
            interrupt.notified(),
        ),
    )
    .await
    .expect("worker did not receive the original batch and stop during publication");
    drop(subscriber);

    let subscriber = emulator_subscriber(&emulator).await;
    let finished = Notify::new();
    let mut failed = BTreeSet::new();
    let mut committed = BTreeSet::new();
    // Both the restart and the failed commit may need to wait for a lease to expire
    // before the broker redelivers. Keep ordinary RPCs on the shorter test deadline.
    let recovered = timeout(
        2 * LEASE_EXTENSION + TEST_DEADLINE,
        run_consumer(
            &subscriber,
            &sink,
            async |logs| {
                let operations = logs.iter().map(|queued| {
                    let envelope = &queued.envelope;
                    assert_eq!(
                        expected.get(&envelope.operation_id),
                        Some(&envelope.accepted_at_unix_nanos)
                    );
                    envelope.operation_id
                });
                if operations.clone().any(|id| !failed.contains(&id)) {
                    failed.extend(operations);
                    return Err(PublishError::Unavailable);
                }
                committed.extend(operations);
                if committed.len() == expected.len() {
                    finished.notify_one();
                }
                Ok(())
            },
            finished.notified(),
        ),
    )
    .await;
    assert!(
        recovered.is_ok(),
        "redelivery timed out after restart and injected failure: failed={}, committed={}, expected={}",
        failed.len(),
        committed.len(),
        expected.len(),
    );
    assert_eq!(failed, committed);
    assert_eq!(committed, expected.into_keys().collect());
    drop(subscriber);

    // A fresh subscriber receives a new message and sees no committed messages even
    // after the maximum individual lease extension has elapsed.
    let sentinel = Uuid::now_v7();
    timeout(
        TEST_DEADLINE,
        publisher.publish(fixture_message(&sink, sentinel, now + 2)),
    )
    .await
    .unwrap()
    .unwrap();
    let subscriber = emulator_subscriber(&emulator).await;
    let mut stream = subscriber.subscribe();
    let delivery = timeout(TEST_DEADLINE, stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let queued = QueuedLogs::decode(delivery.data).ok().unwrap();
    assert_eq!(queued.envelope.operation_id, sentinel);
    delivery.ack.ack();
    assert!(
        timeout(LEASE_EXTENSION + Duration::from_secs(5), stream.next())
            .await
            .is_err()
    );
    timeout(TEST_DEADLINE, stream.shutdown()).await.unwrap();
    emulator.cleanup().await;
}

async fn emulator_subscriber(emulator: &Emulator) -> PubSubSubscriber {
    PubSubSubscriber::build(
        &emulator.subscription,
        Some(&emulator.endpoint),
        MAX_OUTSTANDING_MESSAGES,
        MAX_OUTSTANDING_BYTES,
    )
    .await
    .unwrap()
}
