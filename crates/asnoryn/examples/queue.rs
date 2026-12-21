//! Publish from an HTTP request, consume in a worker: the consumer's logs keep the
//! request's `request_id` (and, with `otel`, its trace), a failing message is
//! retried, and after the last attempt moved to `orders.created.dlq`.
//!
//! Needs RabbitMQ (the noop driver drops every message):
//!
//! QUEUE_DRIVER=rabbitmq QUEUE_URL=amqp://guest:guest@127.0.0.1:5672/%2f LOG_FORMAT=compact \
//!     cargo run -p asnoryn --example queue --features queue
//! curl -X POST localhost:3200/orders/7 -H "x-request-id: abc-123" -H "x-user-id: 42"
//! curl -X POST localhost:3200/orders/0    # fails: retried, then sent to the DLQ
//!
//! Add `otel` to the features (and TRACING_ENABLED=true) to see publish and process
//! spans in one trace in Tempo.

use std::time::Duration;

use asnoryn::config::Config;
use asnoryn::http::middleware::{ContextLayer, HttpTraceLayer, RequestIdLayer};
use asnoryn::http::response::JsonResponse;
use asnoryn::logging::{self, LoggingConfig};
use asnoryn::queue::{self, ConsumeOptions, Message, Queue, QueueConfig};
use asnoryn::Mandatory;
use axum::extract::{Path, State};
use axum::routing::post;
use axum::Router;
use serde::{Deserialize, Serialize};

const ORDERS_CREATED: &str = "orders.created";

#[derive(Debug, Serialize, Deserialize)]
struct OrderCreated {
    id: u64,
}

/// HTTP: publishes inside the request, so the message carries its Mandatory values.
async fn create_order(State(queue): State<Queue>, Path(id): Path<u64>) -> JsonResponse<String> {
    match queue.publish(ORDERS_CREATED, &OrderCreated { id }).await {
        Ok(()) => JsonResponse::ok(format!("order {id} queued")),
        Err(e) => JsonResponse::ok(format!("not queued: {e}")),
    }
}

/// Worker: runs in the publishing request's context and trace.
async fn send_receipt(message: Message<OrderCreated>) -> Result<(), String> {
    let user = Mandatory::current().and_then(|m| m.user_id);
    logging::info!(order_id = message.payload.id, attempt = message.attempt, user, "sending receipt");

    if message.payload.id == 0 {
        return Err("order 0 does not exist".into());
    }
    Ok(())
}

#[tokio::main]
async fn main() -> asnoryn::Result<()> {
    let config: LoggingConfig = Config::load_prefixed("LOG_")?;
    #[cfg(feature = "otel")]
    let _tracer = logging::init_with_tracing(&config, &Config::load_prefixed("TRACING_")?)?;
    #[cfg(not(feature = "otel"))]
    logging::init(&config)?;

    let queue = queue::connect(&Config::load_prefixed::<QueueConfig>("QUEUE_")?).await?;
    logging::info!(driver = queue.name(), "queue connected");

    let worker = queue.clone();
    tokio::spawn(async move {
        let options = ConsumeOptions::new().max_attempts(3).retry_delay(Duration::from_secs(2));
        if let Err(e) = worker.consume(ORDERS_CREATED, options, send_receipt).await {
            logging::error!("worker stopped: {e}");
        }
    });

    let app = Router::new()
        .route("/orders/{id}", post(create_order))
        .with_state(queue)
        .layer(ContextLayer::new())
        .layer(RequestIdLayer::new())
        .layer(HttpTraceLayer::new());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:3200").await.expect("port 3200 is free");
    logging::info!("listening on http://127.0.0.1:3200");
    axum::serve(listener, app).await.expect("server error");
    Ok(())
}
