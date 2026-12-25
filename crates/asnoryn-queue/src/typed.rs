//! Typed messages on top of the raw driver API: any `serde` type, sent as JSON.

use std::fmt::Display;
use std::future::Future;
use std::sync::Arc;

use asnoryn_core::error::{AsnorynError, Result};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::{BoxFuture, ConsumeOptions, Failure, Message, QueueDriver, RawHandler, RawMessage};

impl dyn QueueDriver {
    /// Publishes `payload` as JSON to `queue`, carrying the current request's
    /// Mandatory values and, with `otel`, `traceparent`.
    pub async fn publish<T: Serialize + ?Sized>(&self, queue: &str, payload: &T) -> Result<()> {
        let body = serde_json::to_vec(payload)
            .map_err(|e| AsnorynError::Queue(format!("Failed to serialize message for {queue}: {e}")))?;
        self.publish_raw(queue, body).await
    }

    /// Consumes `queue` until the connection closes, handling up to
    /// `options.prefetch` messages at a time.
    ///
    /// Each message runs in the publisher's trace and request context, so
    /// `Mandatory::current()`, logs and `HttpClient` see the same request id.
    ///
    /// - `Ok(())`: done.
    /// - `Err(e)`: retried after `options.retry_delay`; after `options.max_attempts`
    ///   moved to the dead letter queue with `e`.
    /// - A payload that is not valid JSON for `T` goes to the dead letter queue at
    ///   once; a panic counts as an error.
    ///
    /// It returns only when the connection closes; run each consumer in its own task:
    /// `let q = queue.clone(); tokio::spawn(async move { q.consume(...).await });`
    pub async fn consume<T, E, F, Fut>(&self, queue: &str, options: ConsumeOptions, handler: F) -> Result<()>
    where
        T: DeserializeOwned + Send + 'static,
        E: Display + Send + 'static,
        F: Fn(Message<T>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = std::result::Result<(), E>> + Send + 'static,
    {
        self.consume_raw(queue, options, typed_handler(handler)).await
    }
}

fn typed_handler<T, E, F, Fut>(handler: F) -> RawHandler
where
    T: DeserializeOwned + Send + 'static,
    E: Display + Send + 'static,
    F: Fn(Message<T>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = std::result::Result<(), E>> + Send + 'static,
{
    Arc::new(move |raw: RawMessage| -> BoxFuture<std::result::Result<(), Failure>> {
        match serde_json::from_slice::<T>(&raw.body) {
            Err(e) => {
                let failure = Failure::Reject(format!("invalid payload: {e}"));
                Box::pin(async move { Err(failure) })
            }
            Ok(payload) => {
                let run = handler(Message {
                    payload,
                    attempt: raw.attempt,
                    message_id: raw.message_id,
                });
                Box::pin(async move { run.await.map_err(|e| Failure::Retry(e.to_string())) })
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

    use super::*;

    #[derive(Debug, Deserialize)]
    struct OrderCreated {
        id: u64,
    }

    fn raw(body: &str) -> RawMessage {
        RawMessage {
            body: body.as_bytes().to_vec(),
            attempt: 2,
            message_id: Some("m-1".into()),
        }
    }

    #[tokio::test]
    async fn decodes_the_payload_and_passes_attempt_and_id() {
        let handler = typed_handler(|message: Message<OrderCreated>| async move {
            assert_eq!(message.payload.id, 7);
            assert_eq!(message.attempt, 2);
            assert_eq!(message.message_id.as_deref(), Some("m-1"));
            Ok::<_, String>(())
        });

        assert_eq!(handler(raw(r#"{"id":7}"#)).await, Ok(()));
    }

    #[tokio::test]
    async fn handler_errors_are_retried_and_bad_payloads_rejected() {
        let handler = typed_handler(|_: Message<OrderCreated>| async { Err::<(), _>("database down") });

        assert_eq!(handler(raw(r#"{"id":7}"#)).await, Err(Failure::Retry("database down".into())));
        let rejected = handler(raw(r#"{"id":"seven"}"#)).await;
        assert!(matches!(&rejected, Err(Failure::Reject(e)) if e.starts_with("invalid payload")), "{rejected:?}");
    }
}
