use std::fmt::Display;

use http::StatusCode;
use serde::Serialize;

/// Implement on your app's error type to turn it into the standard error response.
///
/// ```ignore
/// impl HttpError for AppError {
///     fn status_code(&self) -> StatusCode { /* match self { ... } */ }
///     fn message(&self) -> String { /* translated message */ }
/// }
///
/// impl IntoResponse for AppError {
///     fn into_response(self) -> Response {
///         JsonResponse::error(&self).into_response()
///     }
/// }
/// ```
pub trait HttpError: Display {
    fn status_code(&self) -> StatusCode;

    /// Message shown to the client. Do not leak internal details here.
    fn message(&self) -> String;

    /// Short heading, e.g. "Topic Not Found". Defaults to the status reason ("Not Found").
    fn title(&self) -> String {
        self.status_code()
            .canonical_reason()
            .unwrap_or("Error")
            .to_string()
    }

    /// Machine-readable code, e.g. an i18n key. Defaults to `Display`.
    fn error_code(&self) -> String {
        self.to_string()
    }

    /// Per-field errors, e.g. from validation. When not empty, the first reason
    /// becomes the response `message`.
    fn fields(&self) -> Vec<ErrorField> {
        Vec::new()
    }
}

/// SDK errors (database, cache, config) are internal: the client gets a generic
/// `500` without the details, so log the error before responding with it.
impl HttpError for asnoryn_core::error::AsnorynError {
    fn status_code(&self) -> StatusCode {
        StatusCode::INTERNAL_SERVER_ERROR
    }

    fn message(&self) -> String {
        "Something went wrong, please try again later.".to_string()
    }

    /// Not `Display`, which carries the internal details.
    fn error_code(&self) -> String {
        "err_internal_server".to_string()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ErrorBody {
    pub message_title: String,
    pub message: String,
    pub code: u16,
    pub error_code: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<ErrorField>,
}

impl ErrorBody {
    pub fn from_error<E: HttpError + ?Sized>(error: &E) -> Self {
        let errors = error.fields();
        let message = match errors.first() {
            Some(first) => first.reason.clone(),
            None => error.message(),
        };

        Self {
            message_title: error.title(),
            message,
            code: error.status_code().as_u16(),
            error_code: error.error_code(),
            errors,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ErrorField {
    pub field: String,
    pub reason: String,
}

impl ErrorField {
    pub fn new(field: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            field: field.into(),
            reason: reason.into(),
        }
    }

    /// One entry per failed rule, sorted by field. Uses the rule's `message`, or
    /// "`field` is invalid (`code`)" when it has none. Nested structs are not included.
    #[cfg(feature = "validator")]
    pub fn from_validation(errors: &validator::ValidationErrors) -> Vec<Self> {
        let mut fields: Vec<Self> = errors
            .field_errors()
            .iter()
            .flat_map(|(field, list)| {
                list.iter().map(move |e| {
                    let reason = e
                        .message
                        .as_ref()
                        .map(|m| m.to_string())
                        .unwrap_or_else(|| format!("{field} is invalid ({})", e.code));
                    Self::new(field.to_string(), reason)
                })
            })
            .collect();

        fields.sort_by(|a, b| a.field.cmp(&b.field));
        fields
    }
}
