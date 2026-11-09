//! Bounded, at-least-once publication for the logs canary subscription.

use std::future::Future;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use o11y_ingest::PublishError;
use o11y_model::SinkId;
use o11y_storage::{LogWriteSize, MAX_LOG_WRITES};
use tokio::time::{Instant, sleep, sleep_until, timeout};

use super::pubsub_message::QueuedLogs;
use super::pubsub_transport::{Delivery, DeliveryAck, PubSubStream, PubSubSubscriber};
use super::{DEADLINE, DynamicPublisher};

pub(super) const MAX_OUTSTANDING_MESSAGES: i64 = MAX_LOG_WRITES as i64;
pub(super) const MAX_OUTSTANDING_BYTES: i64 = 16 * 1024 * 1024;
// Decoding OTLP can expand its in-memory size substantially. Keep the decoded window
// smaller than the SDK's outstanding wire-byte budget.
const MAX_BATCH_RAW_BYTES: usize = 4 * 1024 * 1024;
const BATCH_WINDOW: Duration = Duration::from_secs(2);
const RETRY_DELAY: Duration = Duration::from_secs(1);
const SHUTDOWN_DEADLINE: Duration = Duration::from_secs(5);

struct PendingLogs {
    logs: QueuedLogs,
    ack: DeliveryAck,
    received_at: Instant,
}

pub(super) async fn run(
    subscriber: PubSubSubscriber,
    publisher: DynamicPublisher,
    sink_id: SinkId,
    shutdown: impl Future<Output = ()> + Send,
) {
    run_consumer(
        &subscriber,
        &sink_id,
        async |logs| publisher.publish_queued(logs).await,
        shutdown,
    )
    .await;
}

async fn run_consumer(
    subscriber: &PubSubSubscriber,
    sink_id: &SinkId,
    mut publish: impl AsyncFnMut(&[QueuedLogs]) -> Result<(), PublishError>,
    shutdown: impl Future<Output = ()> + Send,
) {
    tokio::pin!(shutdown);
    loop {
        let mut stream = subscriber.subscribe();
        let stopping = tokio::select! {
            biased;
            () = &mut shutdown => true,
            () = consume(&mut stream, sink_id, &mut publish) => false,
        };
        // Cancellation drops uncommitted deliveries. Let the SDK flush any previously queued
        // acknowledgments before discarding the stream.
        if timeout(SHUTDOWN_DEADLINE, stream.shutdown()).await.is_err() {
            eprintln!("o11y Pub/Sub subscriber shutdown timed out");
        }
        if stopping {
            return;
        }
        tokio::select! {
            biased;
            () = &mut shutdown => return,
            () = sleep(RETRY_DELAY) => {},
        }
    }
}

async fn next_logs(stream: &mut PubSubStream, sink_id: &SinkId) -> Option<PendingLogs> {
    loop {
        let delivery = match stream.next().await {
            Some(Ok(delivery)) => delivery,
            _ => {
                eprintln!("o11y Pub/Sub subscriber stream closed; reconnecting");
                return None;
            }
        };
        let Delivery { data, ack } = delivery;
        let received_at = Instant::now();
        match QueuedLogs::decode(data) {
            Ok(logs) if logs.envelope.sink.id == *sink_id => {
                return Some(PendingLogs {
                    logs,
                    ack,
                    received_at,
                });
            }
            _ => {
                eprintln!("o11y Pub/Sub worker rejected an invalid or out-of-scope message");
                sleep(RETRY_DELAY).await;
                ack.nack();
            }
        }
    }
}

async fn consume(
    stream: &mut PubSubStream,
    sink_id: &SinkId,
    publish: &mut impl AsyncFnMut(&[QueuedLogs]) -> Result<(), PublishError>,
) {
    // Keep one group plus a single lookahead when the next message does not fit.
    let mut pending = None;
    loop {
        let first = match pending.take() {
            Some(first) => first,
            None => match next_logs(stream, sink_id).await {
                Some(first) => first,
                None => return,
            },
        };
        let deadline = first.received_at + BATCH_WINDOW;
        let mut size = first.logs.size;
        let mut logs = vec![first.logs];
        let mut acks = vec![first.ack];
        let mut stream_closed = false;
        while logs.len() < MAX_LOG_WRITES && size.raw_bytes < MAX_BATCH_RAW_BYTES {
            let next = tokio::select! {
                biased;
                () = sleep_until(deadline) => break,
                next = next_logs(stream, sink_id) => next,
            };
            let Some(next) = next else {
                stream_closed = true;
                break;
            };
            let Some(combined) = combined_size(&logs[0], size, &next.logs) else {
                pending = Some(next);
                break;
            };
            logs.push(next.logs);
            acks.push(next.ack);
            size = combined;
        }

        let result = commit_then_ack(
            async {
                timeout(DEADLINE, publish(&logs))
                    .await
                    .unwrap_or(Err(PublishError::Ambiguous))
            },
            || {
                log_commit(&logs, size);
                for ack in acks {
                    ack.ack();
                }
            },
        )
        .await;
        if let Err(error) = result {
            // Dropping the unacked batch releases it for redelivery. Bound local retry churn
            // during a platform outage or while authorization is suspended.
            eprintln!("o11y Pub/Sub worker commit failed; eligible for redelivery ({error})");
            sleep(RETRY_DELAY).await;
        }
        if stream_closed {
            return;
        }
    }
}

fn combined_size(
    first: &QueuedLogs,
    size: LogWriteSize,
    next: &QueuedLogs,
) -> Option<LogWriteSize> {
    // One immutable retained sink revision determines the installation, Table, schema and
    // processing configuration. Keep the signal and envelope version explicit as well.
    if first.envelope.sink != next.envelope.sink
        || first.envelope.version != next.envelope.version
        || first.envelope.signal != next.envelope.signal
    {
        return None;
    }
    size.checked_add(next.size)
        .ok()
        .filter(|combined| combined.raw_bytes <= MAX_BATCH_RAW_BYTES)
}

async fn commit_then_ack(
    publish: impl Future<Output = Result<(), PublishError>>,
    ack: impl FnOnce(),
) -> Result<(), PublishError> {
    publish.await?;
    ack();
    Ok(())
}

fn log_commit(logs: &[QueuedLogs], size: LogWriteSize) {
    let oldest_accepted_at = logs
        .iter()
        .map(|queued| queued.envelope.accepted_at_unix_nanos)
        .min()
        .expect("commit always has a nonempty batch");
    let oldest_acceptance_age_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        .saturating_sub(u128::from(oldest_accepted_at))
        / 1_000_000;
    eprintln!(
        "o11y Pub/Sub batch committed messages={} rows={} raw_bytes={} projected_bytes={} oldest_acceptance_age_ms={oldest_acceptance_age_ms}",
        logs.len(),
        size.rows,
        size.raw_bytes,
        size.projected_bytes,
    );
}

#[cfg(test)]
mod tests;
