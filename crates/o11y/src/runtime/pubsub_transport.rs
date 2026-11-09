//! Google Cloud Pub/Sub transport for the logs canary.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use google_cloud_auth::credentials::anonymous;
use google_cloud_gax::retry_policy::RetryPolicyExt as _;
use google_cloud_pubsub::client::{Publisher, Subscriber};
use google_cloud_pubsub::model::Message;
use google_cloud_pubsub::retry_policy::RetryableErrors;
use google_cloud_pubsub::subscriber::{MessageStream, ShutdownBehavior, handler::Handler};
use spiral::auth::install_default_crypto_provider;
use tokio::sync::Semaphore;

const PUBLISH_RETRY_LIMIT: Duration = Duration::from_secs(10);
const PUBLISH_BATCH_BYTES: u32 = 1024 * 1024;
// Leave room below Pub/Sub's 10 MB request limit for the protobuf framing.
const MAX_MESSAGE_BYTES: usize = 9 * 1024 * 1024;
pub(super) const LEASE_EXTENSION: Duration = Duration::from_secs(30);
const MAX_LEASE: Duration = Duration::from_secs(5 * 60);

/// Public-facing errors omit resource names, credentials, messages and broker response text.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub(super) enum TransportError {
    #[error("invalid Pub/Sub flow control limits")]
    InvalidLimits,
    #[error("Pub/Sub client initialization failed")]
    Initialize,
    #[error("Pub/Sub publisher is at capacity")]
    Busy,
    #[error("invalid Pub/Sub message size")]
    InvalidPayload,
    #[error("Pub/Sub publication was not confirmed")]
    Publish,
    #[error("Pub/Sub subscription stream failed")]
    Receive,
}

pub(super) struct PubSubPublisher {
    client: Publisher,
    in_flight: Arc<Semaphore>,
}

impl PubSubPublisher {
    pub(super) async fn build(
        topic: &str,
        emulator_endpoint: Option<&str>,
        max_inflight: usize,
    ) -> Result<Self, TransportError> {
        if max_inflight == 0 || max_inflight > Semaphore::MAX_PERMITS {
            return Err(TransportError::InvalidLimits);
        }
        install_default_crypto_provider();
        let builder = Publisher::builder(topic)
            .set_byte_threshold(PUBLISH_BATCH_BYTES)
            .with_retry_policy(RetryableErrors.with_time_limit(PUBLISH_RETRY_LIMIT));
        let builder = match emulator_endpoint {
            Some(endpoint) => builder
                .with_endpoint(endpoint)
                .with_credentials(anonymous::Builder::new().build()),
            None => builder,
        };
        let client = builder
            .build()
            .await
            .map_err(|_| TransportError::Initialize)?;
        Ok(Self {
            client,
            in_flight: Arc::new(Semaphore::new(max_inflight)),
        })
    }

    pub(super) async fn publish(&self, data: Vec<u8>) -> Result<(), TransportError> {
        if data.is_empty() || data.len() > MAX_MESSAGE_BYTES {
            return Err(TransportError::InvalidPayload);
        }
        let permit = self
            .in_flight
            .clone()
            .try_acquire_owned()
            .map_err(|_| TransportError::Busy)?;
        let accepted = self.client.publish(Message::new().set_data(data));
        // The SDK can still send after its result future is dropped. Hold the permit until
        // the future settles even if the request times out or the Collector disconnects.
        let completion = tokio::spawn(async move {
            let _permit = permit;
            accepted
                .await
                .map(|_| ())
                .map_err(|_| TransportError::Publish)
        });
        completion.await.map_err(|_| TransportError::Publish)?
    }
}

pub(super) struct PubSubSubscriber {
    client: Subscriber,
    subscription: String,
    max_outstanding_messages: i64,
    max_outstanding_bytes: i64,
}

impl PubSubSubscriber {
    pub(super) async fn build(
        subscription: &str,
        emulator_endpoint: Option<&str>,
        max_outstanding_messages: i64,
        max_outstanding_bytes: i64,
    ) -> Result<Self, TransportError> {
        if max_outstanding_messages <= 0 || max_outstanding_bytes <= 0 {
            return Err(TransportError::InvalidLimits);
        }
        install_default_crypto_provider();
        let builder = Subscriber::builder().with_grpc_subchannel_count(1);
        let builder = match emulator_endpoint {
            Some(endpoint) => builder
                .with_endpoint(endpoint)
                .with_credentials(anonymous::Builder::new().build()),
            None => builder,
        };
        let client = builder
            .build()
            .await
            .map_err(|_| TransportError::Initialize)?;
        Ok(Self {
            client,
            subscription: subscription.to_owned(),
            max_outstanding_messages,
            max_outstanding_bytes,
        })
    }

    pub(super) fn subscribe(&self) -> PubSubStream {
        let stream = self
            .client
            .subscribe(self.subscription.as_str())
            .set_max_outstanding_messages(self.max_outstanding_messages)
            .set_max_outstanding_bytes(self.max_outstanding_bytes)
            .set_max_lease_extension(LEASE_EXTENSION)
            .set_max_lease(MAX_LEASE)
            .set_shutdown_behavior(ShutdownBehavior::WaitForProcessing)
            .build();
        PubSubStream(stream)
    }
}

pub(super) struct PubSubStream(MessageStream);

impl PubSubStream {
    pub(super) async fn next(&mut self) -> Option<Result<Delivery, TransportError>> {
        self.0.next().await.map(|result| {
            result
                .map(|(message, handler)| Delivery {
                    data: message.data,
                    ack: DeliveryAck(handler),
                })
                .map_err(|_| TransportError::Receive)
        })
    }

    pub(super) async fn shutdown(&self) {
        self.0.shutdown_token().shutdown().await;
    }
}

pub(super) struct Delivery {
    pub(super) data: Bytes,
    pub(super) ack: DeliveryAck,
}

/// The SDK maintains a lease until disposition and nacks a dropped handle.
/// At-least-once subscriptions send acknowledgments on a best-effort basis.
pub(super) struct DeliveryAck(Handler);

impl DeliveryAck {
    pub(super) fn ack(self) {
        self.0.ack();
    }

    pub(super) fn nack(self) {
        self.0.nack();
    }
}

#[cfg(test)]
pub(super) mod tests;
