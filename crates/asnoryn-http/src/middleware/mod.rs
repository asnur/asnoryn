mod auth;
mod request_id;
mod trace;

use http::HeaderValue;
use tracing::Span;

pub use self::auth::{
    AuthFuture, RequireUserIdLayer, RequireUserIdService, USER_ID_HEADER, UserId,
};
#[cfg(test)]
pub(crate) use self::request_id::CurrentGuard;
pub use self::request_id::{
    REQUEST_ID_HEADER, RequestId, RequestIdLayer, RequestIdService, ResponseFuture,
};
pub use self::trace::{HttpTraceLayer, HttpTraceService, TraceFuture};

/// Longer client-sent values are rejected, so they cannot bloat logs.
const MAX_LEN: usize = 128;

/// Non-empty, at most `MAX_LEN` bytes, visible ASCII only.
fn is_valid(value: &HeaderValue) -> bool {
    !value.is_empty() && value.len() <= MAX_LEN && value.to_str().is_ok()
}

/// Inside `HttpTraceLayer`, whose span declares `field`, record the value there and
/// open no span, so logs carry one request span instead of several. Otherwise open
/// the layer's own span.
fn span_for(field: &str, value: &str, own_span: impl FnOnce() -> Span) -> Span {
    let current = Span::current();
    if current.has_field(field) {
        current.record(field, value);
        Span::none()
    } else {
        own_span()
    }
}
