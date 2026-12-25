//! Its own test binary on purpose. `tracing` caches per callsite whether a span is
//! enabled, and the client unit tests send calls without any subscriber: when one of
//! them reaches the `http.client` span first, it can cache it as disabled while this
//! test's subscriber is being installed, and the call then carries no `traceparent`.
#![cfg(all(feature = "client", feature = "otel"))]

use std::convert::Infallible;

use asnoryn_http::client::HttpClient;
use asnoryn_http::middleware::{HttpTraceLayer, RequestIdLayer};
use axum::Json;
use axum::routing::get;
use http::{HeaderMap, Request, Response};
use opentelemetry::trace::{SpanKind, TracerProvider as _};
use opentelemetry_sdk::propagation::TraceContextPropagator;
use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider};
use serde_json::{Value, json};
use tower::{ServiceBuilder, ServiceExt, service_fn};
use tracing_subscriber::layer::SubscriberExt;

const TRACE_ID: &str = "4bf92f3577b34da6a3ce929d0e0e4736";

/// "Service B": returns the propagation headers it received.
async fn spawn_echo() -> String {
    async fn echo(headers: HeaderMap) -> Json<Value> {
        let header = |name: &str| {
            headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned)
        };
        Json(json!({
            "traceparent": header("traceparent"),
            "x-request-id": header("x-request-id"),
        }))
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = axum::Router::new().route("/echo", get(echo));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{address}")
}

#[tokio::test]
async fn continues_the_trace_through_a_client_span() {
    opentelemetry::global::set_text_map_propagator(TraceContextPropagator::new());
    let exporter = InMemorySpanExporter::default();
    let provider = SdkTracerProvider::builder()
        .with_simple_exporter(exporter.clone())
        .build();
    let subscriber = tracing_subscriber::registry()
        .with(tracing_opentelemetry::layer().with_tracer(provider.tracer("test")));
    let _guard = tracing::subscriber::set_default(subscriber);

    let client = HttpClient::builder()
        .base_url(spawn_echo().await)
        .build()
        .unwrap();
    let service = ServiceBuilder::new()
        .layer(HttpTraceLayer::new())
        .layer(RequestIdLayer::new())
        .service(service_fn(move |_req: Request<()>| {
            let client = client.clone();
            async move {
                let seen: Value = client
                    .get("/echo")
                    .send()
                    .await
                    .unwrap()
                    .json()
                    .await
                    .unwrap();
                Ok::<_, Infallible>(Response::new(seen))
            }
        }));

    let request = Request::builder()
        .header("traceparent", format!("00-{TRACE_ID}-00f067aa0ba902b7-01"))
        .header("x-request-id", "abc-123")
        .body(())
        .unwrap();
    let seen = service.oneshot(request).await.unwrap().into_body();

    // Service B received the same trace and request id.
    let traceparent = seen["traceparent"].as_str().expect("traceparent sent");
    let parts: Vec<&str> = traceparent.split('-').collect();
    assert_eq!(parts[1], TRACE_ID, "{traceparent}");
    assert_eq!(seen["x-request-id"], "abc-123");

    // The call is a client span under the server span, and B's parent is that span.
    let spans = exporter.get_finished_spans().unwrap();
    let client_span = spans
        .iter()
        .find(|s| s.span_kind == SpanKind::Client)
        .unwrap();
    let server_span = spans
        .iter()
        .find(|s| s.span_kind == SpanKind::Server)
        .unwrap();
    assert_eq!(
        client_span.parent_span_id,
        server_span.span_context.span_id()
    );
    assert_eq!(parts[2], client_span.span_context.span_id().to_string());
}
