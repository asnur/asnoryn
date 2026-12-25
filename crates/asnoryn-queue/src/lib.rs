//! Message queues for the Asnoryn SDK, with one API over several drivers:
//! `rabbitmq`, and `noop` for running without a broker.
//!
//! ```ignore
//! let queue = asnoryn_queue::connect(&Config::load_prefixed("QUEUE_")?).await?;
//!
//! // in a request handler: carries x-request-id, x-user-id, ... and traceparent
//! queue.publish("orders.created", &OrderCreated { id: 7 }).await?;
//!
//! // in the worker: Err = retried after a delay, then moved to the dead letter queue
//! queue
//!     .consume("orders.created", ConsumeOptions::new().max_attempts(5), |message: Message<OrderCreated>| async move {
//!         send_receipt(message.payload).await
//!     })
//!     .await?;
//! ```
//!
//! Every message carries the request it came from:
//!
//! - the [`Mandatory`](asnoryn_core::mandatory::Mandatory) values (`x-request-id`,
//!   `x-user-id`, ...) of the publishing request, restored in the consumer's
//!   context, so logs and `HttpClient` calls there keep the same request id;
//! - with the `otel` feature, `traceparent`, so in Tempo the consumer's span
//!   continues the trace of the request that published the message.

mod noop;
pub mod rabbitmq;
mod typed;

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use asnoryn_core::error::Result;
use async_trait::async_trait;
use serde::Deserialize;

pub use crate::noop::NoopQueue;
pub use crate::rabbitmq::RabbitMq;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Driver {
    Rabbitmq,
    Noop,
}

/// Can be bound from env, e.g. `Config::load_prefixed::<QueueConfig>("QUEUE_")`
/// reads `QUEUE_DRIVER` and `QUEUE_URL`.
#[derive(Clone, Deserialize)]
pub struct QueueConfig {
    pub driver: Driver,
    /// e.g. `amqp://guest:guest@localhost:5672/%2f` (`%2f` is the default vhost `/`).
    /// Not needed for the `noop` driver.
    #[serde(default)]
    pub url: String,
}

/// Hides `url`, which usually carries the password.
impl fmt::Debug for QueueConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QueueConfig")
            .field("driver", &self.driver)
            .field("url", &"<redacted>")
            .finish()
    }
}

/// A consumed message, handed to the consumer's handler.
#[derive(Debug, Clone)]
pub struct Message<T> {
    pub payload: T,
    /// 1 on the first delivery, 2 on the first retry, and so on.
    pub attempt: u32,
    /// The same on every attempt of one message.
    pub message_id: Option<String>,
}

/// How a consumer processes and retries messages.
#[derive(Debug, Clone)]
pub struct ConsumeOptions {
    /// Attempts before a failing message goes to the dead letter queue. Default 3.
    pub max_attempts: u32,
    /// Wait before each retry. Default 10 seconds.
    pub retry_delay: Duration,
    /// Messages handled at the same time. Default 10.
    pub prefetch: u16,
}

impl Default for ConsumeOptions {
    fn default() -> Self {
        Self {
            max_attempts: 3,
            retry_delay: Duration::from_secs(10),
            prefetch: 10,
        }
    }
}

impl ConsumeOptions {
    pub fn new() -> Self {
        Self::default()
    }

    /// At least 1.
    pub fn max_attempts(mut self, max_attempts: u32) -> Self {
        self.max_attempts = max_attempts.max(1);
        self
    }

    pub fn retry_delay(mut self, retry_delay: Duration) -> Self {
        self.retry_delay = retry_delay;
        self
    }

    /// At least 1.
    pub fn prefetch(mut self, prefetch: u16) -> Self {
        self.prefetch = prefetch.max(1);
        self
    }
}

/// A message as the driver sees it: the raw body.
#[derive(Debug, Clone)]
pub struct RawMessage {
    pub body: Vec<u8>,
    pub attempt: u32,
    pub message_id: Option<String>,
}

/// Why a handler did not process a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// Try again after the retry delay, up to the last attempt.
    Retry(String),
    /// Retrying would not help (e.g. the payload cannot be decoded): move it to the
    /// dead letter queue now.
    Reject(String),
}

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// The handler a driver runs for each message; `consume` builds it from a typed one.
pub type RawHandler =
    Arc<dyn Fn(RawMessage) -> BoxFuture<std::result::Result<(), Failure>> + Send + Sync>;

/// Implement this to add a driver. Use the typed `publish` / `consume` on a [`Queue`]
/// rather than these.
#[async_trait]
pub trait QueueDriver: Send + Sync {
    /// Driver name, e.g. `"rabbitmq"`.
    fn name(&self) -> &'static str;

    /// Creates the queue and whatever its retries and dead letters need, if missing.
    async fn declare(&self, queue: &str) -> Result<()>;

    /// Sends `body`, with the current request's Mandatory values and trace context.
    async fn publish_raw(&self, queue: &str, body: Vec<u8>) -> Result<()>;

    /// Runs `handler` for each message until the connection closes, in the request
    /// context and trace of the message.
    async fn consume_raw(
        &self,
        queue: &str,
        options: ConsumeOptions,
        handler: RawHandler,
    ) -> Result<()>;

    async fn close(&self) -> Result<()>;
}

pub type Queue = Arc<dyn QueueDriver>;

pub async fn connect(config: &QueueConfig) -> Result<Queue> {
    Ok(match config.driver {
        Driver::Rabbitmq => Arc::new(RabbitMq::connect(&config.url).await?),
        Driver::Noop => Arc::new(NoopQueue),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_hides_url() {
        let config = QueueConfig {
            driver: Driver::Rabbitmq,
            url: "amqp://app:s3cret@localhost:5672/%2f".to_string(),
        };
        let debug = format!("{config:?}");
        assert!(!debug.contains("s3cret"), "{debug}");
    }
}
