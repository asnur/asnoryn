use asnoryn_core::error::Result;
use async_trait::async_trait;

use crate::{ConsumeOptions, QueueDriver, RawHandler};

/// No broker: publishing drops the message, consuming waits forever without
/// messages. For local development and tests.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopQueue;

#[async_trait]
impl QueueDriver for NoopQueue {
    fn name(&self) -> &'static str {
        "noop"
    }

    async fn declare(&self, _queue: &str) -> Result<()> {
        Ok(())
    }

    async fn publish_raw(&self, queue: &str, body: Vec<u8>) -> Result<()> {
        tracing::debug!(queue, bytes = body.len(), "noop queue: message dropped");
        Ok(())
    }

    async fn consume_raw(&self, queue: &str, _options: ConsumeOptions, _handler: RawHandler) -> Result<()> {
        tracing::info!(queue, "noop queue: no messages will arrive");
        std::future::pending().await
    }

    async fn close(&self) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::{Driver, Message, Queue, QueueConfig};

    #[tokio::test]
    async fn publish_succeeds_and_consume_never_returns() {
        let queue: Queue = crate::connect(&QueueConfig { driver: Driver::Noop, url: String::new() })
            .await
            .unwrap();
        assert_eq!(queue.name(), "noop");
        queue.publish("orders.created", &7).await.unwrap();

        let consume = queue.consume("orders.created", ConsumeOptions::new(), |_: Message<u64>| async {
            Ok::<_, String>(())
        });
        assert!(tokio::time::timeout(Duration::from_millis(50), consume).await.is_err());
    }
}
