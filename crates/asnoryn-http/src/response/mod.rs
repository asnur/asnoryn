//! Standard JSON envelope for every HTTP response:
//!
//! ```json
//! { "data": ..., "error": null, "success": true, "metadata": {} }
//! { "data": null, "error": { "message_title": ..., ... }, "success": false, "metadata": {} }
//! ```

mod error;
mod metadata;

use http::StatusCode;
use serde::Serialize;

pub use self::error::{ErrorBody, ErrorField, HttpError};
pub use self::metadata::Metadata;
use crate::middleware::RequestId;

#[derive(Debug, Clone, Serialize)]
pub struct JsonResponse<T> {
    pub data: Option<T>,
    pub error: Option<ErrorBody>,
    pub success: bool,
    pub metadata: Metadata,
    #[serde(skip)]
    status: StatusCode,
}

impl<T: Serialize> JsonResponse<T> {
    pub fn new(status: StatusCode, data: T) -> Self {
        Self {
            data: Some(data),
            error: None,
            success: true,
            metadata: Metadata::default(),
            status,
        }
    }

    /// 200 OK
    pub fn ok(data: T) -> Self {
        Self::new(StatusCode::OK, data)
    }

    /// 201 Created
    pub fn created(data: T) -> Self {
        Self::new(StatusCode::CREATED, data)
    }

    pub fn with_metadata(mut self, metadata: Metadata) -> Self {
        self.metadata = metadata;
        self
    }

    pub fn status(&self) -> StatusCode {
        self.status
    }
}

impl JsonResponse<()> {
    /// Error response; the status comes from `error.status_code()`.
    pub fn error<E: HttpError + ?Sized>(error: &E) -> Self {
        Self {
            data: None,
            error: Some(ErrorBody::from_error(error)),
            success: false,
            metadata: Metadata::default(),
            status: error.status_code(),
        }
    }
}

impl<T: Serialize> JsonResponse<T> {
    /// The response body, with the current request id added to `metadata`.
    pub fn to_json(mut self) -> serde_json::Result<Vec<u8>> {
        if self.metadata.request_id.is_none() {
            self.metadata.request_id = RequestId::current().map(|id| id.to_string());
        }
        serde_json::to_vec(&self)
    }
}

#[cfg(feature = "axum")]
impl<T: Serialize> axum_core::response::IntoResponse for JsonResponse<T> {
    fn into_response(self) -> axum_core::response::Response {
        use http::header::{CONTENT_TYPE, HeaderValue};

        let json = HeaderValue::from_static("application/json");
        let status = self.status;
        match self.to_json() {
            Ok(body) => (status, [(CONTENT_TYPE, json)], body).into_response(),
            Err(e) => {
                tracing::error!("failed to serialize response: {e}");
                let body = br#"{"data":null,"error":{"message_title":"Internal Server Error","message":"Something went wrong, please try again later.","code":500,"error_code":"err_internal_server"},"success":false,"metadata":{}}"#;
                (StatusCode::INTERNAL_SERVER_ERROR, [(CONTENT_TYPE, json)], &body[..])
                    .into_response()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fmt;

    use serde_json::{Value, json};

    use super::*;

    #[derive(Debug)]
    enum AppError {
        NotFound,
        Invalid,
    }

    impl fmt::Display for AppError {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(match self {
                Self::NotFound => "err_topic_not_found",
                Self::Invalid => "err_validation",
            })
        }
    }

    impl HttpError for AppError {
        fn status_code(&self) -> StatusCode {
            match self {
                Self::NotFound => StatusCode::NOT_FOUND,
                Self::Invalid => StatusCode::BAD_REQUEST,
            }
        }

        fn message(&self) -> String {
            match self {
                Self::NotFound => "The requested topic does not exist.".into(),
                Self::Invalid => "Request validation failed.".into(),
            }
        }

        fn fields(&self) -> Vec<ErrorField> {
            match self {
                Self::NotFound => Vec::new(),
                Self::Invalid => vec![
                    ErrorField::new("name", "name is required"),
                    ErrorField::new("slug", "slug is too long"),
                ],
            }
        }
    }

    fn to_json<T: Serialize>(response: &JsonResponse<T>) -> Value {
        serde_json::to_value(response).unwrap()
    }

    #[test]
    fn success_shape() {
        let response = JsonResponse::created(json!({ "id": 1 }));

        assert_eq!(response.status(), StatusCode::CREATED);
        assert_eq!(
            to_json(&response),
            json!({ "data": { "id": 1 }, "error": null, "success": true, "metadata": {} })
        );
    }

    #[test]
    fn list_shape_with_pagination() {
        let response = JsonResponse::ok(vec![1, 2]).with_metadata(Metadata::paginate(2, 10, 25));

        assert_eq!(
            to_json(&response)["metadata"],
            json!({ "page": 2, "limit": 10, "total_data": 25, "total_page": 3 })
        );
    }

    #[test]
    fn error_shape() {
        let response = JsonResponse::error(&AppError::NotFound);

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            to_json(&response),
            json!({
                "data": null,
                "error": {
                    "message_title": "Not Found",
                    "message": "The requested topic does not exist.",
                    "code": 404,
                    "error_code": "err_topic_not_found",
                },
                "success": false,
                "metadata": {},
            })
        );
    }

    #[test]
    fn sdk_error_is_a_generic_500() {
        let error =
            asnoryn_core::error::AsnorynError::Database("password authentication failed".into());
        let response = JsonResponse::error(&error);

        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let body = to_json(&response);
        assert_eq!(body["error"]["error_code"], "err_internal_server");
        assert!(!body.to_string().contains("password"), "{body}");
    }

    #[test]
    fn first_field_error_becomes_message() {
        let body = to_json(&JsonResponse::error(&AppError::Invalid));

        assert_eq!(body["error"]["message"], "name is required");
        assert_eq!(body["error"]["errors"][1], json!({ "field": "slug", "reason": "slug is too long" }));
    }

    #[test]
    fn to_json_adds_current_request_id() {
        let parse = |bytes: Vec<u8>| serde_json::from_slice::<Value>(&bytes).unwrap();

        let outside = parse(JsonResponse::ok(1).to_json().unwrap());
        assert_eq!(outside["metadata"], json!({}));

        let context = asnoryn_core::context::Context::new();
        context.insert(RequestId::from_static("abc-123"));

        context.enter(|| {
            let list = JsonResponse::ok(vec![1]).with_metadata(Metadata::paginate(1, 10, 1));
            assert_eq!(
                parse(list.to_json().unwrap())["metadata"],
                json!({ "page": 1, "limit": 10, "total_data": 1, "total_page": 1, "request_id": "abc-123" })
            );

            let error = parse(JsonResponse::error(&AppError::NotFound).to_json().unwrap());
            assert_eq!(error["metadata"], json!({ "request_id": "abc-123" }));
        });
    }

    #[cfg(feature = "axum")]
    #[test]
    fn into_response_sets_status_and_content_type() {
        use axum_core::response::IntoResponse;

        let response = JsonResponse::error(&AppError::NotFound).into_response();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(response.headers()["content-type"], "application/json");
    }

    #[cfg(feature = "validator")]
    #[test]
    fn fields_from_validation() {
        use validator::Validate;

        #[derive(Validate)]
        struct CreateTopic {
            #[validate(length(min = 1, message = "name is required"))]
            name: String,
            #[validate(range(min = 1))]
            priority: u8,
        }

        let errors = CreateTopic { name: String::new(), priority: 0 }
            .validate()
            .unwrap_err();

        assert_eq!(
            ErrorField::from_validation(&errors),
            vec![
                ErrorField::new("name", "name is required"),
                ErrorField::new("priority", "priority is invalid (range)"),
            ]
        );
    }
}
