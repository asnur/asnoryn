use std::convert::Infallible;

use axum::Json;
use axum::routing::get;
use http::{Request, Response};
use serde_json::{Value, json};
use tower::{ServiceBuilder, ServiceExt, service_fn};

use super::*;
use crate::middleware::RequestIdLayer;

/// "Service B": returns the propagation headers it received.
async fn spawn_echo() -> String {
    async fn echo(headers: HeaderMap) -> Json<Value> {
        let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).map(str::to_owned);
        Json(json!({
            "x-request-id": header("x-request-id"),
            "traceparent": header("traceparent"),
            "x-user-id": header("x-user-id"),
            "authorization": header("authorization"),
        }))
    }

    /// Returns the content type and raw body it received.
    async fn body(headers: HeaderMap, body: String) -> Json<Value> {
        let content_type = headers.get("content-type").and_then(|v| v.to_str().ok());
        Json(json!({ "content-type": content_type, "body": body }))
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = axum::Router::new()
        .route("/echo", get(echo))
        .route("/body", axum::routing::post(body));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{address}")
}

/// "Service A": a request handler that calls service B and returns what B saw.
async fn call_echo(client: HttpClient, _req: Request<()>) -> Result<Response<Value>, Infallible> {
    let seen: Value = client.get("/echo").send().await.unwrap().json().await.unwrap();
    Ok(Response::new(seen))
}

#[test]
fn join_handles_slashes_and_full_urls() {
    assert_eq!(join(Some("http://svc/"), "/users/1"), "http://svc/users/1");
    assert_eq!(join(Some("http://svc"), "users/1"), "http://svc/users/1");
    assert_eq!(join(Some("http://svc"), "https://other/x"), "https://other/x");
    assert_eq!(join(None, "http://svc/x"), "http://svc/x");
}

#[tokio::test]
async fn forwards_the_request_id_of_the_current_request() {
    let client = HttpClient::builder().base_url(spawn_echo().await).build().unwrap();
    let service = ServiceBuilder::new()
        .layer(RequestIdLayer::new())
        .service(service_fn(move |req| call_echo(client.clone(), req)));

    let request = Request::builder().header("x-request-id", "abc-123").body(()).unwrap();
    let seen = service.oneshot(request).await.unwrap().into_body();

    assert_eq!(seen["x-request-id"], "abc-123");
}

#[tokio::test]
async fn forwards_only_the_headers_listed_in_context_layer() {
    use crate::middleware::ContextLayer;

    let client = HttpClient::builder().base_url(spawn_echo().await).build().unwrap();
    let service = ServiceBuilder::new()
        .layer(ContextLayer::new().forward_headers(["x-user-id"]))
        .layer(RequestIdLayer::new())
        .service(service_fn(move |req| call_echo(client.clone(), req)));

    let request = Request::builder()
        .header("x-user-id", "42")
        .header("authorization", "Bearer secret")
        .body(())
        .unwrap();
    let seen = service.oneshot(request).await.unwrap().into_body();

    assert_eq!(seen["x-user-id"], "42");
    assert_eq!(seen["authorization"], Value::Null);
    assert!(seen["x-request-id"].is_string());
}

#[tokio::test]
async fn outside_a_request_sends_no_request_id_and_keeps_explicit_headers() {
    let client = HttpClient::builder().base_url(spawn_echo().await).build().unwrap();

    let seen: Value = client.get("/echo").send().await.unwrap().json().await.unwrap();
    assert_eq!(seen["x-request-id"], Value::Null);

    let seen: Value = client
        .get("/echo")
        .header("x-request-id", "explicit")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(seen["x-request-id"], "explicit");
}

#[tokio::test]
async fn sends_json_and_form_bodies() {
    #[derive(Serialize)]
    struct CreateUser<'a> {
        name: &'a str,
        age: u8,
    }

    let client = HttpClient::builder().base_url(spawn_echo().await).build().unwrap();
    let user = CreateUser { name: "asnur ramdani", age: 30 };

    let json: Value = client.post("/body").json(&user).send().await.unwrap().json().await.unwrap();
    assert_eq!(json["content-type"], "application/json");
    assert_eq!(json["body"], r#"{"name":"asnur ramdani","age":30}"#);

    let form: Value = client.post("/body").form(&user).send().await.unwrap().json().await.unwrap();
    assert_eq!(form["content-type"], "application/x-www-form-urlencoded");
    assert_eq!(form["body"], "name=asnur+ramdani&age=30");
}

#[tokio::test]
async fn invalid_url_is_an_error_not_a_panic() {
    let client = HttpClient::new();
    assert!(client.get("not a url").send().await.is_err());
}

#[cfg(feature = "otel")]
#[tokio::test]
async fn continues_the_trace_through_a_client_span() {
    use opentelemetry::trace::{SpanKind, TracerProvider as _};
    use opentelemetry_sdk::propagation::TraceContextPropagator;
    use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider};
    use tracing_subscriber::layer::SubscriberExt;

    use crate::middleware::HttpTraceLayer;

    const TRACE_ID: &str = "4bf92f3577b34da6a3ce929d0e0e4736";

    opentelemetry::global::set_text_map_propagator(TraceContextPropagator::new());
    let exporter = InMemorySpanExporter::default();
    let provider = SdkTracerProvider::builder().with_simple_exporter(exporter.clone()).build();
    let subscriber = tracing_subscriber::registry()
        .with(tracing_opentelemetry::layer().with_tracer(provider.tracer("test")));
    let _guard = tracing::subscriber::set_default(subscriber);

    let client = HttpClient::builder().base_url(spawn_echo().await).build().unwrap();
    let service = ServiceBuilder::new()
        .layer(HttpTraceLayer::new())
        .layer(RequestIdLayer::new())
        .service(service_fn(move |req| call_echo(client.clone(), req)));

    let request = Request::builder()
        .header("traceparent", format!("00-{TRACE_ID}-00f067aa0ba902b7-01"))
        .header("x-request-id", "abc-123")
        .body(())
        .unwrap();
    let seen = service.oneshot(request).await.unwrap().into_body();

    // Service B received the same trace and request id.
    let traceparent = seen["traceparent"].as_str().unwrap();
    let parts: Vec<&str> = traceparent.split('-').collect();
    assert_eq!(parts[1], TRACE_ID, "{traceparent}");
    assert_eq!(seen["x-request-id"], "abc-123");

    // The call is a client span under the server span, and B's parent is that span.
    let spans = exporter.get_finished_spans().unwrap();
    let client_span = spans.iter().find(|s| s.span_kind == SpanKind::Client).unwrap();
    let server_span = spans.iter().find(|s| s.span_kind == SpanKind::Server).unwrap();
    assert_eq!(client_span.parent_span_id, server_span.span_context.span_id());
    assert_eq!(parts[2], client_span.span_context.span_id().to_string());
}
