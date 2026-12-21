//! Call another service with `HttpClient`: the call carries the same `x-request-id`,
//! the `Mandatory` headers (`accept-language`, `x-user-id`, `x-platform`,
//! `x-app-version`), and with the `otel` feature the same trace, so both services'
//! logs and spans belong to one request.
//!
//! Two services run in this one program: `orders` (port 3100) calls `users` (port
//! 3101), which requires `x-user-id`.
//!
//! LOG_FORMAT=compact cargo run -p asnoryn --example http_client --features client
//! curl localhost:3100/orders/7 -H "x-request-id: abc-123" -H "x-user-id: 42" -H "x-platform: web"
//!
//! With tracing (`trace_id` in logs, spans exported when TRACING_ENABLED=true):
//! LOG_FORMAT=compact cargo run -p asnoryn --example http_client --features client,otel

use asnoryn::Mandatory;
use asnoryn::config::Config;
use asnoryn::context;
use asnoryn::http::client::HttpClient;
use asnoryn::http::middleware::{
    ContextLayer, HttpTraceLayer, RequestIdLayer, RequireUserIdLayer, UserId,
};
use asnoryn::http::response::JsonResponse;
use asnoryn::logging::{self, LoggingConfig};
use axum::Router;
use axum::extract::{Path, State};
use axum::routing::get;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Serialize, Deserialize)]
struct User {
    id: u64,
    name: String,
}

// ---- users service ----

async fn show_user(Path(id): Path<u64>) -> JsonResponse<User> {
    let caller = UserId::current().map(|user| user.to_string());
    // Sent by the orders service without any code there: it is a Mandatory header.
    let platform = Mandatory::current().and_then(|m| m.platform);
    logging::info!(id, caller, platform, "users: loading user");
    JsonResponse::ok(User {
        id,
        name: format!("user-{id}"),
    })
}

// ---- orders service ----

/// A value a handler shares with the rest of the request.
#[derive(Clone)]
struct Channel(&'static str);

#[derive(Serialize)]
struct Order {
    id: u64,
    channel: &'static str,
    buyer: Value,
}

async fn show_order(State(users): State<HttpClient>, Path(id): Path<u64>) -> JsonResponse<Order> {
    context::insert(Channel("web"));
    JsonResponse::ok(load_order(&users, id).await)
}

/// A usecase: reads the shared value without taking it as a parameter.
async fn load_order(users: &HttpClient, id: u64) -> Order {
    let channel = context::get::<Channel>().map_or("unknown", |c| c.0);
    logging::info!(
        order_id = id,
        channel,
        "orders: loading buyer from the users service"
    );

    // x-request-id, the Mandatory headers (and traceparent with `otel`) are added
    // automatically.
    let body: Value = match users.get(format!("/users/{}", id * 10)).send().await {
        Ok(response) => response.json().await.unwrap_or_default(),
        Err(e) => {
            logging::error!("users service unreachable: {e}");
            Value::Null
        }
    };

    Order {
        id,
        channel,
        buyer: body["data"].clone(),
    }
}

fn layers(router: Router) -> Router {
    router
        .layer(ContextLayer::new())
        .layer(RequestIdLayer::new())
        .layer(HttpTraceLayer::new())
}

async fn serve(port: u16, app: Router) {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .unwrap_or_else(|e| panic!("port {port}: {e}"));
    axum::serve(listener, app).await.expect("server error");
}

#[tokio::main]
async fn main() -> asnoryn::Result<()> {
    let config: LoggingConfig = Config::load_prefixed("LOG_")?;
    #[cfg(feature = "otel")]
    let _tracer = logging::init_with_tracing(&config, &Config::load_prefixed("TRACING_")?)?;
    #[cfg(not(feature = "otel"))]
    logging::init(&config)?;

    let users = layers(
        Router::new()
            .route("/users/{id}", get(show_user))
            .route_layer(RequireUserIdLayer::new()),
    );
    tokio::spawn(serve(3101, users));

    let users_client = HttpClient::builder()
        .base_url("http://127.0.0.1:3101")
        .build()
        .expect("HTTP client");
    let orders = layers(
        Router::new()
            .route("/orders/{id}", get(show_order))
            .with_state(users_client),
    );

    logging::info!("orders on :3100, users on :3101");
    serve(3100, orders).await;
    Ok(())
}
