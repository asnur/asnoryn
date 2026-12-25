use std::convert::Infallible;

use axum::Json;
use axum::routing::get;
use http::{Request, Response};
use serde_json::{Value, json};
use tower::{ServiceBuilder, ServiceExt, service_fn};

use super::*;
use crate::middleware::RequestIdLayer;

/// "Service B": returns every header it received; a missing one reads as `null`.
async fn spawn_echo() -> String {
    async fn echo(headers: HeaderMap) -> Json<Value> {
        let received: serde_json::Map<String, Value> = headers
            .iter()
            .map(|(name, value)| {
                let value = value.to_str().unwrap_or_default().to_owned();
                (name.to_string(), Value::String(value))
            })
            .collect();
        Json(Value::Object(received))
    }

    /// Returns the content type and raw body it received.
    async fn body(headers: HeaderMap, body: String) -> Json<Value> {
        let content_type = headers.get("content-type").and_then(|v| v.to_str().ok());
        Json(json!({ "content-type": content_type, "body": body }))
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    /// Answers after 300 ms, to exercise timeouts.
    async fn slow() -> &'static str {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        "late"
    }

    let app = axum::Router::new()
        .route("/echo", get(echo))
        .route("/body", axum::routing::post(body))
        .route("/slow", get(slow));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{address}")
}

/// "Service A": a request handler that calls service B and returns what B saw.
async fn call_echo(client: HttpClient, _req: Request<()>) -> Result<Response<Value>, Infallible> {
    let seen: Value = client
        .get("/echo")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    Ok(Response::new(seen))
}

#[test]
fn join_handles_slashes_and_full_urls() {
    assert_eq!(join(Some("http://svc/"), "/users/1"), "http://svc/users/1");
    assert_eq!(join(Some("http://svc"), "users/1"), "http://svc/users/1");
    assert_eq!(
        join(Some("http://svc"), "https://other/x"),
        "https://other/x"
    );
    assert_eq!(join(None, "http://svc/x"), "http://svc/x");
}

#[tokio::test]
async fn forwards_the_request_id_of_the_current_request() {
    let client = HttpClient::builder()
        .base_url(spawn_echo().await)
        .build()
        .unwrap();
    let service = ServiceBuilder::new()
        .layer(RequestIdLayer::new())
        .service(service_fn(move |req| call_echo(client.clone(), req)));

    let request = Request::builder()
        .header("x-request-id", "abc-123")
        .body(())
        .unwrap();
    let seen = service.oneshot(request).await.unwrap().into_body();

    assert_eq!(seen["x-request-id"], "abc-123");
}

/// Runs `call` inside a request carrying a request id and a Mandatory header, and
/// returns the headers the other service received.
async fn seen_inside_a_request<F, Fut>(call: F) -> Value
where
    F: Fn() -> Fut + Clone + Send + 'static,
    Fut: std::future::Future<Output = Value> + Send,
{
    use crate::middleware::ContextLayer;

    let service = ServiceBuilder::new()
        .layer(ContextLayer::new())
        .layer(RequestIdLayer::new())
        .service(service_fn(move |_req: Request<()>| {
            let call = call.clone();
            async move { Ok::<_, Infallible>(Response::new(call().await)) }
        }));

    let request = Request::builder()
        .header("x-request-id", "abc-123")
        .header("x-user-id", "42")
        .body(())
        .unwrap();
    service.oneshot(request).await.unwrap().into_body()
}

async fn echo(request: RequestBuilder) -> Value {
    request.send().await.unwrap().json().await.unwrap()
}

#[tokio::test]
async fn client_without_forwarding_sends_no_request_headers() {
    let client = HttpClient::builder()
        .base_url(spawn_echo().await)
        .forward_headers(false)
        .build()
        .unwrap();

    let seen = seen_inside_a_request(move || echo(client.get("/echo"))).await;

    assert_eq!(seen["x-request-id"], Value::Null);
    assert_eq!(seen["x-user-id"], Value::Null);
    assert_eq!(seen["traceparent"], Value::Null);
}

#[tokio::test]
async fn each_call_can_override_the_client_setting() {
    let base_url = spawn_echo().await;
    let forwarding = HttpClient::builder().base_url(&base_url).build().unwrap();
    let silent = HttpClient::builder()
        .base_url(&base_url)
        .forward_headers(false)
        .build()
        .unwrap();

    let seen =
        seen_inside_a_request(move || echo(forwarding.get("/echo").forward_headers(false))).await;
    assert_eq!(seen["x-request-id"], Value::Null, "off for this call");
    assert_eq!(seen["x-user-id"], Value::Null, "off for this call");

    let seen = seen_inside_a_request(move || echo(silent.get("/echo").forward_headers(true))).await;
    assert_eq!(seen["x-request-id"], "abc-123", "on for this call");
    assert_eq!(seen["x-user-id"], "42", "on for this call");
}

#[tokio::test]
async fn explicit_headers_are_sent_without_forwarding() {
    let client = HttpClient::builder()
        .base_url(spawn_echo().await)
        .forward_headers(false)
        .build()
        .unwrap();

    let seen = seen_inside_a_request(move || {
        echo(client.get("/echo").header("x-api-key", "third-party-key"))
    })
    .await;

    assert_eq!(seen["x-api-key"], "third-party-key");
    assert_eq!(seen["x-user-id"], Value::Null);
}

#[tokio::test]
async fn derived_clients_keep_their_own_options() {
    let shared = HttpClient::new();
    let base_url = spawn_echo().await;

    // Built per endpoint from the shared client, like WebClientFactory.Create in Go.
    let silent = shared.with_base_url(&base_url).with_forward_headers(false);
    let forwarding = shared.with_base_url(&base_url);

    let seen = seen_inside_a_request(move || echo(silent.get("/echo"))).await;
    assert_eq!(
        seen["x-user-id"],
        Value::Null,
        "derived with forwarding off"
    );

    let seen = seen_inside_a_request(move || echo(forwarding.get("/echo"))).await;
    assert_eq!(seen["x-user-id"], "42", "a sibling keeps forwarding on");
}

#[tokio::test]
async fn with_timeout_applies_to_each_call() {
    let base = HttpClient::new().with_base_url(spawn_echo().await);

    let err = base
        .with_timeout(Duration::from_millis(50))
        .get("/slow")
        .send()
        .await
        .unwrap_err();
    assert!(err.is_timeout(), "{err}");

    // The client it was derived from keeps its own (30 s) timeout.
    let body = base
        .get("/slow")
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(body, "late");
}

#[tokio::test]
async fn config_turns_forwarding_off() {
    let config = HttpClientConfig {
        base_url: Some(spawn_echo().await),
        timeout_secs: 5,
        forward_headers: false,
    };
    let client = HttpClient::from_config(&config).unwrap();

    let seen = seen_inside_a_request(move || echo(client.get("/echo"))).await;

    assert_eq!(seen["x-user-id"], Value::Null);
}

#[tokio::test]
async fn forwards_the_mandatory_headers_only() {
    use crate::middleware::ContextLayer;

    let client = HttpClient::builder()
        .base_url(spawn_echo().await)
        .build()
        .unwrap();
    let service = ServiceBuilder::new()
        .layer(ContextLayer::new())
        .layer(RequestIdLayer::new())
        .service(service_fn(move |req| call_echo(client.clone(), req)));

    let request = Request::builder()
        .header("accept-language", "id")
        .header("x-user-id", "42")
        .header("x-platform", "android")
        .header("x-app-version", "1.4.2")
        .header("authorization", "Bearer secret")
        .header("x-tenant", "acme")
        .body(())
        .unwrap();
    let seen = service.oneshot(request).await.unwrap().into_body();

    assert_eq!(seen["accept-language"], "id");
    assert_eq!(seen["x-user-id"], "42");
    assert_eq!(seen["x-platform"], "android");
    assert_eq!(seen["x-app-version"], "1.4.2");
    assert!(seen["x-request-id"].is_string());
    assert_eq!(seen["authorization"], Value::Null, "never forwarded");
    assert_eq!(seen["x-tenant"], Value::Null, "not a mandatory header");
}

#[tokio::test]
async fn outside_a_request_sends_no_request_id_and_keeps_explicit_headers() {
    let client = HttpClient::builder()
        .base_url(spawn_echo().await)
        .build()
        .unwrap();

    let seen: Value = client
        .get("/echo")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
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

    let client = HttpClient::builder()
        .base_url(spawn_echo().await)
        .build()
        .unwrap();
    let user = CreateUser {
        name: "asnur ramdani",
        age: 30,
    };

    let json: Value = client
        .post("/body")
        .json(&user)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(json["content-type"], "application/json");
    assert_eq!(json["body"], r#"{"name":"asnur ramdani","age":30}"#);

    let form: Value = client
        .post("/body")
        .form(&user)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(form["content-type"], "application/x-www-form-urlencoded");
    assert_eq!(form["body"], "name=asnur+ramdani&age=30");
}

#[tokio::test]
async fn invalid_url_is_an_error_not_a_panic() {
    let client = HttpClient::new();
    assert!(client.get("not a url").send().await.is_err());
}

// The trace propagation test lives in tests/client_trace.rs (its own binary).

#[test]
fn debug_hides_base_url() {
    let config = HttpClientConfig {
        base_url: Some("http://app:s3cret@user-service".to_string()),
        timeout_secs: 1,
        forward_headers: true,
    };
    let client = HttpClient::from_config(&config).unwrap();

    for debug in [format!("{config:?}"), format!("{client:?}")] {
        assert!(!debug.contains("s3cret"), "{debug}");
    }
}
