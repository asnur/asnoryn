use lapin::options::{ExchangeDeclareOptions, QueueBindOptions, QueueDeclareOptions};
use lapin::types::{AMQPValue, FieldTable};
use lapin::{Channel, ExchangeKind};

/// The queues and exchange behind one logical queue, e.g. `orders.created`:
///
/// - `orders.created`: the queue consumers read. Messages it rejects go through
///   the DLX to the DLQ.
/// - `orders.created.retry`: no consumer. A failed message waits there for its
///   expiration (the retry delay), then the default exchange routes it back to
///   `orders.created`.
/// - `orders.created.dlx`: the dead letter exchange, routing to the DLQ.
/// - `orders.created.dlq`: messages that failed every attempt, with the error in
///   the `x-error` header, kept for inspection or replay.
///
/// The arguments never depend on consumer settings, so publishers and consumers
/// with different retry delays can both declare it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Topology {
    pub queue: String,
    pub retry: String,
    pub dlx: String,
    pub dlq: String,
}

impl Topology {
    pub fn new(queue: &str) -> Self {
        Self {
            queue: queue.to_string(),
            retry: format!("{queue}.retry"),
            dlx: format!("{queue}.dlx"),
            dlq: format!("{queue}.dlq"),
        }
    }

    /// Idempotent: declaring what already exists with the same arguments is a no-op.
    pub async fn declare(&self, channel: &Channel) -> lapin::Result<()> {
        let durable = ExchangeDeclareOptions {
            durable: true,
            ..Default::default()
        };
        channel
            .exchange_declare(self.dlx.as_str().into(), ExchangeKind::Direct, durable, FieldTable::default())
            .await?;

        channel
            .queue_declare(self.queue.as_str().into(), QueueDeclareOptions::durable(), self.queue_arguments())
            .await?;
        channel
            .queue_declare(self.retry.as_str().into(), QueueDeclareOptions::durable(), self.retry_arguments())
            .await?;
        channel
            .queue_declare(self.dlq.as_str().into(), QueueDeclareOptions::durable(), FieldTable::default())
            .await?;
        channel
            .queue_bind(
                self.dlq.as_str().into(),
                self.dlx.as_str().into(),
                self.dlq.as_str().into(),
                QueueBindOptions::default(),
                FieldTable::default(),
            )
            .await
    }

    fn queue_arguments(&self) -> FieldTable {
        dead_letter_to(&self.dlx, &self.dlq)
    }

    /// `""` is the default exchange, which routes by queue name.
    fn retry_arguments(&self) -> FieldTable {
        dead_letter_to("", &self.queue)
    }
}

fn dead_letter_to(exchange: &str, routing_key: &str) -> FieldTable {
    let mut arguments = FieldTable::default();
    arguments.insert("x-dead-letter-exchange".into(), AMQPValue::LongString(exchange.into()));
    arguments.insert("x-dead-letter-routing-key".into(), AMQPValue::LongString(routing_key.into()));
    arguments
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rabbitmq::headers::get_str;

    #[test]
    fn names_follow_the_queue() {
        let topology = Topology::new("orders.created");

        assert_eq!(topology.retry, "orders.created.retry");
        assert_eq!(topology.dlx, "orders.created.dlx");
        assert_eq!(topology.dlq, "orders.created.dlq");
    }

    #[test]
    fn rejected_go_to_the_dlq_and_expired_retries_go_back() {
        let topology = Topology::new("orders.created");

        let main = topology.queue_arguments();
        assert_eq!(get_str(&main, "x-dead-letter-exchange").as_deref(), Some("orders.created.dlx"));
        assert_eq!(get_str(&main, "x-dead-letter-routing-key").as_deref(), Some("orders.created.dlq"));

        let retry = topology.retry_arguments();
        assert_eq!(get_str(&retry, "x-dead-letter-exchange").as_deref(), Some(""));
        assert_eq!(get_str(&retry, "x-dead-letter-routing-key").as_deref(), Some("orders.created"));
    }
}
