//! Standard JSON response format: success, paginated list, app errors and validation errors.
//!
//! cargo run -p asnoryn --example http_response
//! curl -s 'localhost:3000/topics?page=1&limit=2'
//! curl -s localhost:3000/topics/1
//! curl -s localhost:3000/topics/99                                        # 404
//! curl -s localhost:3000/topics -H 'content-type: application/json' -d '{"name":"rust"}'
//! curl -s localhost:3000/topics -H 'content-type: application/json' -d '{"name":""}'   # 400

use asnoryn::http::middleware::RequestIdLayer;
use asnoryn::http::response::{ErrorField, HttpError, JsonResponse, Metadata};
use asnoryn::logging::{self, LoggingConfig};
use axum::extract::{Path, Query};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use validator::{Validate, ValidationErrors};

// ---- app error: stays in your project, the SDK only needs `HttpError` ----

#[derive(Debug)]
enum AppError {
    TopicNotFound,
    Validation(ValidationErrors),
}

/// `Display` is the machine-readable `error_code`; `thiserror` works too.
impl std::fmt::Display for AppError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::TopicNotFound => "err_topic_not_found",
            Self::Validation(_) => "err_validation",
        })
    }
}

impl HttpError for AppError {
    fn status_code(&self) -> StatusCode {
        match self {
            Self::TopicNotFound => StatusCode::NOT_FOUND,
            Self::Validation(_) => StatusCode::BAD_REQUEST,
        }
    }

    fn title(&self) -> String {
        match self {
            Self::TopicNotFound => "Topic Not Found".into(),
            Self::Validation(_) => "Bad Request".into(),
        }
    }

    fn message(&self) -> String {
        match self {
            Self::TopicNotFound => "The requested topic does not exist.".into(),
            Self::Validation(_) => "Request validation failed.".into(),
        }
    }

    fn fields(&self) -> Vec<ErrorField> {
        match self {
            Self::Validation(errors) => ErrorField::from_validation(errors),
            _ => Vec::new(),
        }
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        if self.status_code().is_server_error() {
            logging::error!("request failed: {self:?}");
        }
        JsonResponse::error(&self).into_response()
    }
}

// ---- handlers ----

#[derive(Clone, Serialize)]
struct Topic {
    id: u64,
    name: String,
}

#[derive(Deserialize)]
struct ListQuery {
    page: Option<u32>,
    limit: Option<u32>,
}

#[derive(Deserialize, Validate)]
struct CreateTopic {
    #[validate(length(min = 1, max = 50, message = "name must be 1-50 characters"))]
    name: String,
}

fn all_topics() -> Vec<Topic> {
    ["rust", "go", "zig", "elixir", "kotlin"]
        .iter()
        .enumerate()
        .map(|(i, name)| Topic { id: i as u64 + 1, name: name.to_string() })
        .collect()
}

async fn list_topics(Query(query): Query<ListQuery>) -> JsonResponse<Vec<Topic>> {
    let (page, limit) = (query.page.unwrap_or(1).max(1), query.limit.unwrap_or(10).max(1));
    let topics = all_topics();
    let total = topics.len() as u64;

    let items = topics
        .into_iter()
        .skip(((page - 1) * limit) as usize)
        .take(limit as usize)
        .collect();

    JsonResponse::ok(items).with_metadata(Metadata::paginate(page, limit, total))
}

async fn get_topic(Path(id): Path<u64>) -> Result<JsonResponse<Topic>, AppError> {
    let topic = all_topics()
        .into_iter()
        .find(|t| t.id == id)
        .ok_or(AppError::TopicNotFound)?;
    Ok(JsonResponse::ok(topic))
}

async fn create_topic(Json(req): Json<CreateTopic>) -> Result<JsonResponse<Topic>, AppError> {
    req.validate().map_err(AppError::Validation)?;
    Ok(JsonResponse::created(Topic { id: 6, name: req.name }))
}

#[tokio::main]
async fn main() -> asnoryn::Result<()> {
    logging::init(&LoggingConfig::default())?;

    let app = Router::new()
        .route("/topics", get(list_topics).post(create_topic))
        .route("/topics/{id}", get(get_topic))
        .layer(RequestIdLayer::new());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:3000")
        .await
        .expect("port 3000 is free");
    logging::info!("listening on http://127.0.0.1:3000");
    axum::serve(listener, app).await.expect("server error");

    Ok(())
}
