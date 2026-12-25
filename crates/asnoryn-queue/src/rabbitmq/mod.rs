//! RabbitMQ, on top of `lapin`. Usually reached through `asnoryn_queue::connect`
//! with `QUEUE_DRIVER=rabbitmq`; see [`topology::Topology`] for the queues and
//! exchange behind each queue name.

mod consumer;
mod headers;
mod topology;

use std::collections::HashSet;
use std::fmt::Display;
use std::sync::{Arc, Mutex, PoisonError};

use asnoryn_core::error::{AsnorynError, Result};
use async_trait::async_trait;
use futures_lite::StreamExt;
use lapin::options::{BasicConsumeOptions, BasicPublishOptions, BasicQosOptions, ConfirmSelectOptions};
use lapin::types::FieldTable;
use lapin::{BasicProperties, Channel, Connection, ConnectionProperties};
use tracing::field::Empty;
use tracing::Instrument;
use uuid::Uuid;

use self::consumer::Consumer;
use self::topology::Topology;
use crate::{ConsumeOptions, QueueDriver, RawHandler};

pub use self::headers::{ATTEMPT_HEADER, ERROR_HEADER, ORIGINAL_QUEUE_HEADER};

/// Cheap to clone: clones share one connection.
#[derive(Clone)]
pub struct RabbitMq {
    connection: Arc<Connection>,
    publisher: Channel,
    declared: Arc<Mutex<HashSet<String>>>,
}

impl RabbitMq {
    /// `url` like `amqp://guest:guest@localhost:5672/%2f` (`%2f` is the default vhost
    /// `/`). Reconnects on its own after a network failure, replaying the topology
    /// and the consumers.
    pub async fn connect(url: &str) -> Result<Self> {
        let properties = ConnectionProperties::default().enable_auto_recover();
        let connection = Connection::connect(url, properties)
            .await
            .map_err(|e| AsnorynError::Queue(format!("Failed to connect to RabbitMQ: {e}")))?;

        let publisher = connection.create_channel().await.map_err(queue_error)?;
        publisher
            .confirm_select(ConfirmSelectOptions::default())
            .await
            .map_err(queue_error)?;

        Ok(Self {
            connection: Arc::new(connection),
            publisher,
            declared: Arc::default(),
        })
    }

    fn is_declared(&self, queue: &str) -> bool {
        self.declared
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(queue)
    }
}

#[async_trait]
impl QueueDriver for RabbitMq {
    fn name(&self) -> &'static str {
        "rabbitmq"
    }

    /// Creates `queue` with its retry queue, DLX and DLQ, if missing. Publishing and
    /// consuming call it; call it yourself to create queues at startup.
    async fn declare(&self, queue: &str) -> Result<()> {
        if self.is_declared(queue) {
            return Ok(());
        }
        Topology::new(queue)
            .declare(&self.publisher)
            .await
            .map_err(|e| AsnorynError::Queue(format!("Failed to declare {queue}: {e}")))?;

        self.declared
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(queue.to_string());
        Ok(())
    }

    /// Waits for the broker to store the message.
    async fn publish_raw(&self, queue: &str, body: Vec<u8>) -> Result<()> {
        self.declare(queue).await?;

        let message_id = Uuid::new_v4().to_string();
        let span = publish_span(queue, &message_id);
        let properties = BasicProperties::default()
            .with_content_type("application/json".into())
            .with_delivery_mode(2) // persistent
            .with_message_id(message_id.as_str().into())
            .with_headers(headers::outgoing(&span));

        let result = publish_confirmed(&self.publisher, "", queue, &body, properties)
            .instrument(span.clone())
            .await;

        let _entered = span.enter();
        match result {
            Ok(()) => {
                tracing::debug!("message published");
                Ok(())
            }
            Err(e) => {
                span.record("otel.status_code", "ERROR");
                tracing::error!("publish failed: {e}");
                Err(AsnorynError::Queue(format!("Failed to publish to {queue}: {e}")))
            }
        }
    }

    /// Runs each message in a `queue.process` span joined to the publisher's trace.
    async fn consume_raw(&self, queue: &str, options: ConsumeOptions, handler: RawHandler) -> Result<()> {
        self.declare(queue).await?;

        let channel = self.connection.create_channel().await.map_err(queue_error)?;
        channel
            .confirm_select(ConfirmSelectOptions::default())
            .await
            .map_err(queue_error)?;
        channel
            .basic_qos(options.prefetch, BasicQosOptions::default())
            .await
            .map_err(queue_error)?;

        let mut deliveries = channel
            .basic_consume(queue.into(), "".into(), BasicConsumeOptions::default(), FieldTable::default())
            .await
            .map_err(|e| AsnorynError::Queue(format!("Failed to consume {queue}: {e}")))?;

        tracing::info!(queue, max_attempts = options.max_attempts, prefetch = options.prefetch, "consuming");
        let consumer = Arc::new(Consumer {
            channel,
            topology: Topology::new(queue),
            options,
        });

        while let Some(delivery) = deliveries.next().await {
            let delivery = delivery.map_err(|e| AsnorynError::Queue(format!("Consumer of {queue} stopped: {e}")))?;
            let consumer = consumer.clone();
            let handler = handler.clone();
            tokio::spawn(async move { consumer.handle(delivery, handler).await });
        }

        tracing::warn!(queue, "consumer stopped");
        Ok(())
    }

    async fn close(&self) -> Result<()> {
        self.connection.close(200, "bye".into()).await.map_err(queue_error)
    }
}

/// Publishes and waits for the broker's confirmation.
async fn publish_confirmed(
    channel: &Channel,
    exchange: &str,
    routing_key: &str,
    body: &[u8],
    properties: BasicProperties,
) -> std::result::Result<(), String> {
    let confirmation = channel
        .basic_publish(exchange.into(), routing_key.into(), BasicPublishOptions::default(), body, properties)
        .await
        .map_err(|e| e.to_string())?
        .await
        .map_err(|e| e.to_string())?;

    if confirmation.is_nack() {
        return Err("the broker refused the message".into());
    }
    Ok(())
}

/// Named `"{queue} publish"` in the trace backend; the consumer's span becomes its child.
fn publish_span(queue: &str, message_id: &str) -> tracing::Span {
    let name = format!("{queue} publish");
    tracing::info_span!(
        "queue.publish",
        otel.name = name.as_str(),
        otel.kind = "producer",
        otel.status_code = Empty,
        messaging.system = "rabbitmq",
        messaging.destination.name = queue,
        messaging.operation.type = "send",
        messaging.message.id = message_id,
        trace_id = Empty,
    )
}

fn queue_error(e: impl Display) -> AsnorynError {
    AsnorynError::Queue(e.to_string())
}
