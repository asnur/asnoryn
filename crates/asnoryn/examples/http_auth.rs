//! Require `x-user-id` on some routes; reject the rest with 401 in the standard format.
//!
//! cargo run -p asnoryn --example http_auth
//! curl -i localhost:3000/health                      # public
//! curl -i localhost:3000/me                          # 401
//! curl -i localhost:3000/me -H "x-user-id: 42"       # 200

use asnoryn::http::middleware::{RequestIdLayer, RequireUserIdLayer, UserId};
use asnoryn::http::response::JsonResponse;
use asnoryn::logging::{self, LoggingConfig};
use axum::routing::get;
use axum::{Extension, Router};
use serde::Serialize;

#[derive(Serialize)]
struct Profile {
    user_id: String,
}

async fn health() -> JsonResponse<&'static str> {
    JsonResponse::ok("ok")
}

async fn me(Extension(user): Extension<UserId>) -> JsonResponse<Profile> {
    // Includes request_id and user_id without passing them in.
    logging::info!("loading profile");
    JsonResponse::ok(Profile { user_id: user.to_string() })
}

#[tokio::main]
async fn main() -> asnoryn::Result<()> {
    logging::init(&LoggingConfig::default())?;

    // `route_layer` applies only to the routes above it, so /health stays public.
    let protected = Router::new()
        .route("/me", get(me))
        .route_layer(RequireUserIdLayer::new());

    let app = Router::new()
        .route("/health", get(health))
        .merge(protected)
        .layer(RequestIdLayer::new());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:3000")
        .await
        .expect("port 3000 is free");
    logging::info!("listening on http://127.0.0.1:3000");
    axum::serve(listener, app).await.expect("server error");

    Ok(())
}
