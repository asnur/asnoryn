use std::fmt::Display;

/// `Log::info("user created")`
///
/// For structured fields (`user_id = 1`) use the macros instead:
/// `asnoryn::logging::info!(user_id = 1, "user created")`.
pub struct Log;

impl Log {
    pub fn trace(message: impl Display) {
        tracing::trace!(target: "app", "{message}");
    }

    pub fn debug(message: impl Display) {
        tracing::debug!(target: "app", "{message}");
    }

    pub fn info(message: impl Display) {
        tracing::info!(target: "app", "{message}");
    }

    pub fn warn(message: impl Display) {
        tracing::warn!(target: "app", "{message}");
    }

    pub fn error(message: impl Display) {
        tracing::error!(target: "app", "{message}");
    }
}
