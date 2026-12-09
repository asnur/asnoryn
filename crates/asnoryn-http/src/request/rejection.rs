use std::fmt;

use axum_core::response::{IntoResponse, Response};
use http::StatusCode;
use validator::ValidationErrors;

use crate::response::{ErrorField, HttpError, JsonResponse};

/// Why `ValidJson`, `ValidPath` or `ValidQuery` rejected a request. Responds with
/// `400 Bad Request`; `error_code` is `err_bad_request` or `err_validation`.
#[derive(Debug)]
pub enum RequestRejection {
    /// The body, path or query string could not be parsed into the target type.
    Invalid(String),
    /// Parsed, but a `#[validate(...)]` rule failed; one `errors` entry per rule.
    Validation(ValidationErrors),
}

impl fmt::Display for RequestRejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Invalid(_) => "err_bad_request",
            Self::Validation(_) => "err_validation",
        })
    }
}

impl std::error::Error for RequestRejection {}

impl HttpError for RequestRejection {
    fn status_code(&self) -> StatusCode {
        StatusCode::BAD_REQUEST
    }

    fn message(&self) -> String {
        match self {
            Self::Invalid(reason) => reason.clone(),
            Self::Validation(_) => "Request validation failed.".to_string(),
        }
    }

    fn fields(&self) -> Vec<ErrorField> {
        match self {
            Self::Invalid(_) => Vec::new(),
            Self::Validation(errors) => ErrorField::from_validation(errors),
        }
    }
}

impl IntoResponse for RequestRejection {
    fn into_response(self) -> Response {
        JsonResponse::error(&self).into_response()
    }
}
