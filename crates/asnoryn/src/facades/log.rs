use std::fmt::Display;
use std::panic::Location;

/// `Log::info("user created")`
///
/// For structured fields (`user_id = 1`) use the macros instead:
/// `asnoryn::logging::info!(user_id = 1, "user created")`.
///
/// Logs under the `app` target. `#[track_caller]` plus the `code.*` fields make the
/// line point at the code calling `Log`, not at this file. (The fields are in braces
/// because `target:` with dotted field names is ambiguous to the tracing macros.)
pub struct Log;

impl Log {
    #[track_caller]
    pub fn trace(message: impl Display) {
        let at = Location::caller();
        tracing::trace!(target: "app", { code.filepath = at.file(), code.lineno = at.line() }, "{message}");
    }

    #[track_caller]
    pub fn debug(message: impl Display) {
        let at = Location::caller();
        tracing::debug!(target: "app", { code.filepath = at.file(), code.lineno = at.line() }, "{message}");
    }

    #[track_caller]
    pub fn info(message: impl Display) {
        let at = Location::caller();
        tracing::info!(target: "app", { code.filepath = at.file(), code.lineno = at.line() }, "{message}");
    }

    #[track_caller]
    pub fn warn(message: impl Display) {
        let at = Location::caller();
        tracing::warn!(target: "app", { code.filepath = at.file(), code.lineno = at.line() }, "{message}");
    }

    #[track_caller]
    pub fn error(message: impl Display) {
        let at = Location::caller();
        tracing::error!(target: "app", { code.filepath = at.file(), code.lineno = at.line() }, "{message}");
    }
}
