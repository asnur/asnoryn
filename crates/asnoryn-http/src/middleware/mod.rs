mod auth;
mod request_id;

use http::HeaderValue;

pub use self::auth::{
    AuthFuture, RequireUserIdLayer, RequireUserIdService, USER_ID_HEADER, UserId,
};
#[cfg(test)]
pub(crate) use self::request_id::CurrentGuard;
pub use self::request_id::{
    REQUEST_ID_HEADER, RequestId, RequestIdLayer, RequestIdService, ResponseFuture,
};

/// Longer client-sent values are rejected, so they cannot bloat logs.
const MAX_LEN: usize = 128;

/// Non-empty, at most `MAX_LEN` bytes, visible ASCII only.
fn is_valid(value: &HeaderValue) -> bool {
    !value.is_empty() && value.len() <= MAX_LEN && value.to_str().is_ok()
}
