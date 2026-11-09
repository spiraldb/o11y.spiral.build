use std::env;

use futures::poll;
use google_cloud_pubsub::client::{SubscriptionAdmin, TopicAdmin};
use tokio::time::timeout;
use url::{Host, Url};
use uuid::Uuid;

use super::*;

const PROJECT: &str = "projects/o11y-emulator";
const RPC_DEADLINE: Duration = Duration::from_secs(15);

pub(in crate::runtime) struct Emulator {
    pub endpoint: String,
    pub topic: String,
    pub subscription: String,
    topics: TopicAdmin,
    subscriptions: SubscriptionAdmin,
}

impl Emulator {
    pub(in crate::runtime) async fn start() -> Self {
        let endpoint = env::var("O11Y_TEST_PUBSUB_EMULATOR")
            .expect("set O11Y_TEST_PUBSUB_EMULATOR to the local emulator HTTP URL");
        let url = Url::parse(&endpoint).unwrap();
        assert_eq!(url.scheme(), "http");
        assert!(
            matches!(url.host(), Some(Host::Ipv4(ip)) if ip.is_loopback())
                || matches!(url.host(), Some(Host::Ipv6(ip)) if ip.is_loopback())
        );
        assert!(url.port().is_some() && endpoint == url.origin().ascii_serialization());

        install_default_crypto_provider();
        let topics = TopicAdmin::builder()
            .with_endpoint(&endpoint)
            .with_credentials(anonymous::Builder::new().build())
            .build()
            .await
            .unwrap();
        let subscriptions = SubscriptionAdmin::builder()
            .with_endpoint(&endpoint)
            .with_credentials(anonymous::Builder::new().build())
            .build()
            .await
            .unwrap();

        let run = Uuid::new_v4();
        let topic = format!("{PROJECT}/topics/logs-{run}");
        let subscription = format!("{PROJECT}/subscriptions/logs-{run}");
        timeout(RPC_DEADLINE, topics.create_topic().set_name(&topic).send())
            .await
            .unwrap()
            .unwrap();
        timeout(
            RPC_DEADLINE,
            subscriptions
                .create_subscription()
                .set_name(&subscription)
                .set_topic(&topic)
                .send(),
        )
        .await
        .unwrap()
        .unwrap();
        Self {
            endpoint,
            topic,
            subscription,
            topics,
            subscriptions,
        }
    }

    pub(in crate::runtime) async fn cleanup(self) {
        timeout(
            RPC_DEADLINE,
            self.subscriptions
                .delete_subscription()
                .set_subscription(&self.subscription)
                .send(),
        )
        .await
        .unwrap()
        .unwrap();
        timeout(
            RPC_DEADLINE,
            self.topics.delete_topic().set_topic(&self.topic).send(),
        )
        .await
        .unwrap()
        .unwrap();
    }
}

#[tokio::test]
async fn rejects_unbounded_flow_control_before_connecting() {
    assert!(matches!(
        PubSubPublisher::build("unused", None, 0).await,
        Err(TransportError::InvalidLimits)
    ));
    assert!(matches!(
        PubSubSubscriber::build("unused", None, 1, 0).await,
        Err(TransportError::InvalidLimits)
    ));
}

// Start Google's emulator on a loopback port, then set O11Y_TEST_PUBSUB_EMULATOR
// to its HTTP URL and run this ignored test explicitly.
#[tokio::test]
#[ignore = "requires a local Google Cloud Pub/Sub emulator"]
async fn pubsub_emulator_confirms_publish_and_redelivers_nacked_messages() {
    let emulator = Emulator::start().await;
    let publisher = PubSubPublisher::build(&emulator.topic, Some(&emulator.endpoint), 1)
        .await
        .unwrap();
    let subscriber =
        PubSubSubscriber::build(&emulator.subscription, Some(&emulator.endpoint), 1, 4096)
            .await
            .unwrap();
    let mut stream = subscriber.subscribe();
    assert_eq!(
        publisher.publish(Vec::new()).await,
        Err(TransportError::InvalidPayload)
    );
    let payload = [1, 0, 2, 255];
    timeout(RPC_DEADLINE, publisher.publish(payload.to_vec()))
        .await
        .unwrap()
        .unwrap();
    let delivery = next_delivery(&mut stream).await;
    assert_eq!(delivery.data.as_ref(), payload);
    delivery.ack.nack();
    let redelivery = next_delivery(&mut stream).await;
    assert_eq!(redelivery.data.as_ref(), payload);
    redelivery.ack.ack();

    // Poll once to submit the SDK message, then drop the request before its result.
    // The current-thread test executor has not yet run the publisher tasks.
    let mut canceled = Box::pin(publisher.publish(vec![3]));
    assert!(poll!(canceled.as_mut()).is_pending());
    drop(canceled);
    assert_eq!(publisher.publish(vec![4]).await, Err(TransportError::Busy));
    let accepted = next_delivery(&mut stream).await;
    assert_eq!(accepted.data.as_ref(), [3]);
    accepted.ack.ack();
    timeout(RPC_DEADLINE, stream.shutdown()).await.unwrap();
    drop(
        timeout(RPC_DEADLINE, publisher.in_flight.acquire())
            .await
            .unwrap()
            .unwrap(),
    );

    emulator.cleanup().await;

    // A local SDK queue handoff would have returned success even on this deleted topic.
    assert_eq!(
        timeout(RPC_DEADLINE, publisher.publish(payload.to_vec()))
            .await
            .unwrap(),
        Err(TransportError::Publish)
    );
}

async fn next_delivery(stream: &mut PubSubStream) -> Delivery {
    timeout(RPC_DEADLINE, stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap()
}
