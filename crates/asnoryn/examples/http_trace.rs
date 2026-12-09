//! Trace every request: one span per request named after its route, joined to the
//! caller's trace through `traceparent`, exported over OTLP/HTTP to any collector
//! listening on :4318 (Grafana Tempo, Jaeger, an OpenTelemetry collector).
//!
//! TRACING_ENABLED=true TRACING_SERVICE_NAME=example LOG_FORMAT=json \
//!     cargo run -p asnoryn --example http_trace --features otel
//! curl localhost:3000/topics/7
//! curl localhost:3000/topics/7 -H "traceparent: 00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"
//! curl localhost:3000/boom    # 500: logged at ERROR, span marked as failed
//!
//! Without a collector running, logs still work; the exporter reports failed sends.

use asnoryn::http::middleware::{HttpTraceLayer, RequestIdLayer};
use asnoryn::http::response::JsonResponse;
use asnoryn::logging;
use asnoryn::prelude::*;
use axum::Router;
use axum::extract::Path;
use axum::http::StatusCode;
use axum::routing::get;
use serde::Serialize;

#[derive(Serialize)]
struct Topic {
    id: u64,
    name: String,
}

async fn show_topic(Path(id): Path<u64>) -> JsonResponse<Topic> {
    JsonResponse::ok(load_topic(id).await)
}

/// A child span of the request span, in the same trace.
#[logging::instrument]
async fn load_topic(id: u64) -> Topic {
    // Carries request_id and trace_id without passing them in.
    logging::info!("loading topic");
    Topic {
        id,
        name: format!("topic-{id}"),
    }
}

async fn boom() -> (StatusCode, &'static str) {
    (StatusCode::INTERNAL_SERVER_ERROR, "boom")
}

#[tokio::main]
async fn main() -> asnoryn::Result<()> {
    Asnoryn::new()
        .with_logging(Config::load_prefixed("LOG_")?)
        .with_tracing(Config::load_prefixed("TRACING_")?)
        .boot()
        .await?;

    let app = Router::new()
        .route("/topics/{id}", get(show_topic))
        .route("/boom", get(boom))
        .layer(RequestIdLayer::new())
        .layer(HttpTraceLayer::new()); // added last = outermost

    let listener = tokio::net::TcpListener::bind("127.0.0.1:3000")
        .await
        .expect("port 3000 is free");
    logging::info!("listening on http://127.0.0.1:3000");
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .expect("server error");

    // Sends the spans still buffered before exiting.
    Asnoryn::shutdown().await;
    Ok(())
}
