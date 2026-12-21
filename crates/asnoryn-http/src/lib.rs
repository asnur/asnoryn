//! HTTP middleware as tower layers (works with axum, tonic, hyper and any tower
//! stack), the standard JSON response format, and validating request extractors.

#[cfg(feature = "client")]
pub mod client;
pub mod middleware;
#[cfg(all(feature = "axum", feature = "validator"))]
pub mod request;
pub mod response;
