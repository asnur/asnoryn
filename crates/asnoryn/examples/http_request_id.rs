//! Give every request an `x-request-id`, generated when the client sends none,
//! and have every log written while handling it include that id automatically.
//!
//! cargo run -p asnoryn --example http_request_id
//! LOG_FORMAT=json cargo run -p asnoryn --example http_request_id
//! curl localhost:3000/users/7                              # new UUID
//! curl localhost:3000/users/7 -H "x-request-id: abc-123"   # kept as-is

use asnoryn::config::Config;
use asnoryn::http::middleware::{RequestId, RequestIdLayer};
use asnoryn::logging::{self, LoggingConfig};
use asnoryn::prelude::*;
use axum::extract::Path;
use axum::{Extension, Router, routing::get};

async fn show_user(Path(id): Path<u64>, Extension(request_id): Extension<RequestId>) -> String {
    // No request id passed to these logs, yet each one includes it.
    logging::info!(user_id = id, "fetching user");
    let name = find_user(id).await;
    Log::info("user found");

    format!("{name} (request id: {request_id})\n")
}

/// A service deeper in the call stack; it knows nothing about HTTP.
async fn find_user(id: u64) -> String {
    logging::debug!("querying database");
    logging::info!("cache miss, loading from database");
    format!("user-{id}")
}

#[tokio::main]
async fn main() -> asnoryn::Result<()> {
    let config: LoggingConfig = Config::load_prefixed("LOG_")?;
    logging::init(&config)?;

    let app = Router::new()
        .route("/users/{id}", get(show_user))
        .layer(RequestIdLayer::new());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:3000")
        .await
        .expect("port 3000 is free");
    logging::info!("listening on http://127.0.0.1:3000");
    axum::serve(listener, app).await.expect("server error");

    Ok(())
}
