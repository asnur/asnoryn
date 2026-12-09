//! axum extractors that parse and validate a request in one step, like Echo's
//! `Bind` + `Validate`. Bad input is rejected with `400 Bad Request` in the standard
//! JSON format, so handlers only ever see valid data:
//!
//! ```ignore
//! #[derive(Deserialize, Validate)]
//! struct CreateTopic {
//!     #[validate(length(min = 1, max = 100, message = "name must be 1-100 characters"))]
//!     name: String,
//! }
//!
//! async fn create(ValidJson(req): ValidJson<CreateTopic>) -> JsonResponse<Topic> { ... }
//! ```

mod json;
mod path;
mod query;
mod rejection;

use validator::Validate;

pub use self::json::ValidJson;
pub use self::path::ValidPath;
pub use self::query::ValidQuery;
pub use self::rejection::RequestRejection;

/// The step every extractor shares after parsing: run the `#[validate(...)]` rules.
fn validated<T: Validate>(value: T) -> Result<T, RequestRejection> {
    value.validate().map_err(RequestRejection::Validation)?;
    Ok(value)
}

#[cfg(test)]
mod tests {
    use axum::Router;
    use axum::body::Body;
    use axum::routing::{get, post};
    use http::StatusCode;
    use serde::Deserialize;
    use serde_json::{Value, json};
    use tower::ServiceExt;

    use super::*;

    #[derive(Deserialize, Validate)]
    struct CreateTopic {
        #[validate(length(min = 1, max = 10, message = "name must be 1-10 characters"))]
        name: String,
    }

    #[derive(Deserialize, Validate)]
    struct TopicPath {
        #[validate(range(min = 1, message = "id must be greater than 0"))]
        id: u64,
    }

    #[derive(Deserialize, Validate)]
    struct ListQuery {
        #[validate(range(min = 1, max = 100))]
        limit: Option<u32>,
    }

    fn app() -> Router {
        Router::new()
            .route(
                "/topics",
                post(|ValidJson(req): ValidJson<CreateTopic>| async move { req.name }),
            )
            .route(
                "/topics/{id}",
                get(|ValidPath(path): ValidPath<TopicPath>| async move { path.id.to_string() }),
            )
            .route(
                "/list",
                get(|ValidQuery(query): ValidQuery<ListQuery>| async move {
                    format!("{:?}", query.limit)
                }),
            )
    }

    async fn send(req: http::Request<Body>) -> (StatusCode, Vec<u8>) {
        let response = app().oneshot(req).await.unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, body.to_vec())
    }

    fn json_post(body: &str) -> http::Request<Body> {
        http::Request::post("/topics")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    }

    fn get_request(uri: &str) -> http::Request<Body> {
        http::Request::get(uri).body(Body::empty()).unwrap()
    }

    #[tokio::test]
    async fn valid_input_reaches_the_handler() {
        assert_eq!(
            send(json_post(r#"{"name":"rust"}"#)).await,
            (StatusCode::OK, b"rust".to_vec())
        );
        assert_eq!(
            send(get_request("/topics/7")).await,
            (StatusCode::OK, b"7".to_vec())
        );
        assert_eq!(
            send(get_request("/list?limit=5")).await,
            (StatusCode::OK, b"Some(5)".to_vec())
        );
    }

    #[tokio::test]
    async fn failed_rule_is_a_validation_error() {
        let (status, body) = send(json_post(r#"{"name":""}"#)).await;
        let body: Value = serde_json::from_slice(&body).unwrap();

        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            body,
            json!({
                "data": null,
                "error": {
                    "message_title": "Bad Request",
                    "message": "name must be 1-10 characters",
                    "code": 400,
                    "error_code": "err_validation",
                    "errors": [{ "field": "name", "reason": "name must be 1-10 characters" }],
                },
                "success": false,
                "metadata": {},
            })
        );
    }

    #[tokio::test]
    async fn unparsable_input_is_a_bad_request() {
        let cases = [
            json_post("{not json"),
            json_post(r#"{"title":"missing name"}"#),
            get_request("/topics/abc"),
            get_request("/list?limit=many"),
        ];

        for req in cases {
            let uri = req.uri().to_string();
            let (status, body) = send(req).await;
            let body: Value = serde_json::from_slice(&body).unwrap();

            assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}");
            assert_eq!(body["error"]["error_code"], "err_bad_request", "{uri}");
            assert!(
                body["error"]["message"]
                    .as_str()
                    .is_some_and(|m| !m.is_empty())
            );
        }
    }

    #[tokio::test]
    async fn path_and_query_rules_are_checked() {
        let (status, body) = send(get_request("/topics/0")).await;
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"]["message"], "id must be greater than 0");

        let (status, body) = send(get_request("/list?limit=500")).await;
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"]["errors"][0]["field"], "limit");
    }
}
