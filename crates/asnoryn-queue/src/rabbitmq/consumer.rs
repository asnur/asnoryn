use std::time::Instant;

use asnoryn_core::context::Context;
use lapin::message::Delivery;
use lapin::options::{BasicAckOptions, BasicNackOptions};
use lapin::types::FieldTable;
use lapin::{BasicProperties, Channel};
use tracing::field::Empty;
use tracing::{Instrument, Span};
use uuid::Uuid;

use super::headers;
use super::topology::Topology;
use crate::{ConsumeOptions, Failure, RawHandler, RawMessage};

pub(super) struct Consumer {
    pub channel: Channel,
    pub topology: Topology,
    pub options: ConsumeOptions,
}

enum Outcome {
    Done,
    /// Retried until the last attempt.
    Failed(String),
    /// Straight to the DLQ.
    Rejected(String),
}

impl Consumer {
    /// Runs the handler in a `queue.process` span and in a request context holding
    /// the message's Mandatory values, then acks, retries or dead-letters it.
    pub async fn handle(&self, delivery: Delivery, handler: RawHandler) {
        let headers = delivery.properties.headers().clone().unwrap_or_default();
        let attempt = headers::attempt(&headers);
        let message_id = delivery.properties.message_id().as_ref().map(|id| id.to_string());

        // A message published outside a request still gets an id to follow in logs.
        let mut mandatory = headers::mandatory(&headers);
        let request_id = mandatory
            .request_id
            .get_or_insert_with(|| Uuid::new_v4().to_string())
            .clone();

        let span = process_span(&self.topology.queue, message_id.as_deref(), attempt, &request_id);
        #[cfg(feature = "otel")]
        headers::trace::join(&span, &headers);

        let context = Context::new();
        context.insert(mandatory);
        let start = Instant::now();

        let message = RawMessage {
            body: delivery.data.clone(),
            attempt,
            message_id,
        };
        // Built inside the context, so a handler reading Mandatory up front sees it.
        let run = context.enter(|| handler(message));
        let run = context.scope(run).instrument(span.clone());

        // Its own task, so a panicking handler fails the message instead of leaving
        // it unacknowledged.
        let outcome = match tokio::spawn(run).await {
            Ok(Ok(())) => Outcome::Done,
            Ok(Err(Failure::Retry(e))) => Outcome::Failed(e),
            Ok(Err(Failure::Reject(e))) => Outcome::Rejected(e),
            Err(e) if e.is_panic() => Outcome::Failed("handler panicked".into()),
            Err(_) => Outcome::Failed("handler cancelled".into()),
        };

        let latency_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.settle(delivery, headers, attempt, outcome, latency_ms)
            .instrument(span)
            .await;
    }

    async fn settle(
        &self,
        delivery: Delivery,
        headers: FieldTable,
        attempt: u32,
        outcome: Outcome,
        latency_ms: u64,
    ) {
        let max_attempts = self.options.max_attempts;
        let (error, retry) = match outcome {
            Outcome::Done => {
                tracing::info!(latency_ms, "message processed");
                ack(&delivery).await;
                return;
            }
            Outcome::Failed(error) => {
                let retry = attempt < max_attempts;
                (error, retry)
            }
            Outcome::Rejected(error) => (error, false),
        };
        Span::current().record("otel.status_code", "ERROR");

        let moved = if retry {
            self.retry(&delivery, headers, attempt).await
        } else {
            self.dead_letter(&delivery, headers, attempt, &error).await
        };

        match moved {
            Ok(()) => {
                if retry {
                    let retry_in_ms = u64::try_from(self.options.retry_delay.as_millis()).unwrap_or(u64::MAX);
                    tracing::warn!(attempt, max_attempts, retry_in_ms, latency_ms, "message failed, retrying: {error}");
                } else {
                    let dlq = self.topology.dlq.as_str();
                    tracing::error!(attempt, max_attempts, latency_ms, dlq, "message failed, moved to the DLQ: {error}");
                }
                ack(&delivery).await;
            }
            Err(e) => {
                // Keep the message rather than lose it; it is delivered again.
                tracing::error!(attempt, "message failed ({error}) and could not be moved ({e}); requeued");
                let requeue = BasicNackOptions {
                    requeue: true,
                    ..Default::default()
                };
                if let Err(e) = delivery.nack(requeue).await {
                    tracing::error!("nack failed: {e}");
                }
            }
        }
    }

    /// A copy to the retry queue that expires after the retry delay, so the DLX of
    /// the retry queue routes it back to the main queue.
    async fn retry(&self, delivery: &Delivery, mut headers: FieldTable, attempt: u32) -> Result<(), String> {
        headers::set_attempt(&mut headers, attempt + 1);
        let expiration = self.options.retry_delay.as_millis().max(1).to_string();
        let properties = delivery
            .properties
            .clone()
            .with_headers(headers)
            .with_expiration(expiration.as_str().into());

        self.publish("", &self.topology.retry, &delivery.data, properties).await
    }

    /// A copy to the DLQ through the DLX, with the error and the queue it failed in.
    async fn dead_letter(
        &self,
        delivery: &Delivery,
        mut headers: FieldTable,
        attempt: u32,
        error: &str,
    ) -> Result<(), String> {
        headers::set_attempt(&mut headers, attempt);
        headers::set_error(&mut headers, error);
        headers::set_str(&mut headers, headers::ORIGINAL_QUEUE_HEADER, &self.topology.queue);
        let properties = delivery.properties.clone().with_headers(headers);

        self.publish(&self.topology.dlx, &self.topology.dlq, &delivery.data, properties).await
    }

    /// Waits for the broker's confirmation, so the original is acked only once the
    /// copy is safe.
    async fn publish(
        &self,
        exchange: &str,
        routing_key: &str,
        body: &[u8],
        properties: BasicProperties,
    ) -> Result<(), String> {
        super::publish_confirmed(&self.channel, exchange, routing_key, body, properties).await
    }
}

async fn ack(delivery: &Delivery) {
    if let Err(e) = delivery.ack(BasicAckOptions::default()).await {
        tracing::error!("ack failed: {e}");
    }
}

/// One span per delivery, named `"{queue} process"` in the trace backend, with
/// OpenTelemetry messaging fields; `request_id` and `trace_id` reach every log of
/// the handler.
fn process_span(queue: &str, message_id: Option<&str>, attempt: u32, request_id: &str) -> Span {
    let name = format!("{queue} process");
    tracing::info_span!(
        "queue.process",
        otel.name = name.as_str(),
        otel.kind = "consumer",
        otel.status_code = Empty,
        messaging.system = "rabbitmq",
        messaging.destination.name = queue,
        messaging.operation.type = "process",
        messaging.message.id = message_id,
        attempt,
        request_id,
        trace_id = Empty,
    )
}
