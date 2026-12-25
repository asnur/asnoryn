//! Against a real broker; skipped unless `TEST_RABBITMQ_URL` is set:
//!
//! TEST_RABBITMQ_URL=amqp://guest:guest@127.0.0.1:5672/%2f cargo test -p asnoryn-queue --test rabbitmq

use std::time::Duration;

use asnoryn_core::context::Context;
use asnoryn_core::mandatory::Mandatory;
use asnoryn_queue::rabbitmq::{ATTEMPT_HEADER, ERROR_HEADER, ORIGINAL_QUEUE_HEADER};
use asnoryn_queue::{ConsumeOptions, Driver, Message, Queue, QueueConfig};
use lapin::options::{BasicGetOptions, ExchangeDeleteOptions, QueueDeleteOptions};
use lapin::types::{AMQPValue, FieldTable};
use lapin::{Connection, ConnectionProperties};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct OrderCreated {
    id: u64,
}

const WAIT: Duration = Duration::from_secs(10);

fn url() -> Option<String> {
    std::env::var("TEST_RABBITMQ_URL").ok()
}

async fn queue(url: &str) -> Queue {
    let config = QueueConfig {
        driver: Driver::Rabbitmq,
        url: url.to_string(),
    };
    asnoryn_queue::connect(&config).await.unwrap()
}

fn unique(name: &str) -> String {
    format!("asnoryn.test.{name}.{}", uuid::Uuid::new_v4())
}

fn options() -> ConsumeOptions {
    ConsumeOptions::new().retry_delay(Duration::from_millis(200))
}

/// Publishes inside a request whose Mandatory values the message should carry.
async fn publish_in_request(queue: &Queue, name: &str, payload: &impl Serialize) {
    let context = Context::new();
    context.insert(Mandatory {
        request_id: Some("abc-123".into()),
        user_id: Some("42".into()),
        ..Default::default()
    });
    context.scope(queue.publish(name, payload)).await.unwrap();
}

/// Waits for the one message the DLQ should hold, and removes the test topology.
async fn take_from_dlq(url: &str, name: &str) -> (Vec<u8>, FieldTable) {
    let connection = Connection::connect(url, ConnectionProperties::default()).await.unwrap();
    let channel = connection.create_channel().await.unwrap();
    let dlq = format!("{name}.dlq");

    let deadline = tokio::time::Instant::now() + WAIT;
    let message = loop {
        let got = channel
            .basic_get(dlq.as_str().into(), BasicGetOptions { no_ack: true })
            .await
            .unwrap();
        if let Some(message) = got {
            break message;
        }
        assert!(tokio::time::Instant::now() < deadline, "nothing reached {dlq}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };

    for queue in [name.to_string(), format!("{name}.retry"), dlq] {
        let _ = channel.queue_delete(queue.as_str().into(), QueueDeleteOptions::default()).await;
    }
    let _ = channel
        .exchange_delete(format!("{name}.dlx").as_str().into(), ExchangeDeleteOptions::default())
        .await;

    let headers = message.properties.headers().clone().unwrap_or_default();
    (message.data.clone(), headers)
}

fn header(headers: &FieldTable, key: &str) -> Option<String> {
    match headers.inner().get(key)? {
        AMQPValue::LongString(value) => Some(String::from_utf8_lossy(value.as_bytes()).into_owned()),
        AMQPValue::LongLongInt(n) => Some(n.to_string()),
        _ => None,
    }
}

#[tokio::test]
async fn consumer_gets_the_payload_and_the_publishers_request() {
    let Some(url) = url() else { return };
    let queue = queue(&url).await;
    let name = unique("ok");

    let (sent, mut received) = mpsc::unbounded_channel();
    let consumer = queue.clone();
    let consume_name = name.clone();
    let worker = tokio::spawn(async move {
        consumer
            .consume(&consume_name, options(), move |message: Message<OrderCreated>| {
                let sent = sent.clone();
                async move {
                    sent.send((message.payload, message.attempt, Mandatory::current())).unwrap();
                    Ok::<_, String>(())
                }
            })
            .await
    });

    publish_in_request(&queue, &name, &OrderCreated { id: 7 }).await;
    let (payload, attempt, mandatory) = tokio::time::timeout(WAIT, received.recv()).await.unwrap().unwrap();
    worker.abort();

    assert_eq!(payload, OrderCreated { id: 7 });
    assert_eq!(attempt, 1);
    let mandatory = mandatory.expect("Mandatory restored in the consumer");
    assert_eq!(mandatory.request_id.as_deref(), Some("abc-123"));
    assert_eq!(mandatory.user_id.as_deref(), Some("42"));
}

#[tokio::test]
async fn failed_message_is_retried_then_succeeds() {
    let Some(url) = url() else { return };
    let queue = queue(&url).await;
    let name = unique("retry");

    let (sent, mut received) = mpsc::unbounded_channel();
    let consumer = queue.clone();
    let consume_name = name.clone();
    let worker = tokio::spawn(async move {
        consumer
            .consume(&consume_name, options().max_attempts(3), move |message: Message<OrderCreated>| {
                let sent = sent.clone();
                async move {
                    sent.send(message.attempt).unwrap();
                    if message.attempt == 1 { Err("database down") } else { Ok(()) }
                }
            })
            .await
    });

    publish_in_request(&queue, &name, &OrderCreated { id: 7 }).await;
    let first = tokio::time::timeout(WAIT, received.recv()).await.unwrap().unwrap();
    let second = tokio::time::timeout(WAIT, received.recv()).await.unwrap().unwrap();
    worker.abort();

    assert_eq!((first, second), (1, 2));
}

#[tokio::test]
async fn message_failing_every_attempt_goes_to_the_dlq_with_the_error() {
    let Some(url) = url() else { return };
    let queue = queue(&url).await;
    let name = unique("dlq");

    let consumer = queue.clone();
    let consume_name = name.clone();
    let worker = tokio::spawn(async move {
        consumer
            .consume(&consume_name, options().max_attempts(2), |_: Message<OrderCreated>| async {
                Err::<(), _>("boom")
            })
            .await
    });

    publish_in_request(&queue, &name, &OrderCreated { id: 7 }).await;
    let (body, headers) = take_from_dlq(&url, &name).await;
    worker.abort();

    assert_eq!(serde_json::from_slice::<OrderCreated>(&body).unwrap(), OrderCreated { id: 7 });
    assert_eq!(header(&headers, ERROR_HEADER).as_deref(), Some("boom"));
    assert_eq!(header(&headers, ATTEMPT_HEADER).as_deref(), Some("2"));
    assert_eq!(header(&headers, ORIGINAL_QUEUE_HEADER).as_deref(), Some(name.as_str()));
    assert_eq!(header(&headers, "x-request-id").as_deref(), Some("abc-123"));
}

#[tokio::test]
async fn invalid_payload_goes_to_the_dlq_without_retrying() {
    let Some(url) = url() else { return };
    let queue = queue(&url).await;
    let name = unique("invalid");

    let consumer = queue.clone();
    let consume_name = name.clone();
    let worker = tokio::spawn(async move {
        consumer
            .consume(&consume_name, options().max_attempts(5), |_: Message<OrderCreated>| async {
                Ok::<_, String>(())
            })
            .await
    });

    publish_in_request(&queue, &name, &"not an order").await;
    let (_, headers) = take_from_dlq(&url, &name).await;
    worker.abort();

    assert_eq!(header(&headers, ATTEMPT_HEADER).as_deref(), Some("1"));
    assert!(header(&headers, ERROR_HEADER).unwrap().starts_with("invalid payload"));
}
