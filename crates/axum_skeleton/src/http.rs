//! Provide shared HTTP errors and extractors.
//!
//! Responses have JSON bodies. Errors have the form `{"error": "<message>"}`.

mod error;
mod extract;

pub(crate) use self::error::{ApiError, ErrorBody};
pub(crate) use self::extract::{ApiJson, ApiPath, ApiQuery};

/// The largest request body, in bytes.
///
/// A maximum-length name needs under 1 KiB with two `\u` escapes per character.
/// axum defaults to 2 MiB, and a buffering extractor such as `Json` holds the
/// whole body in memory. This limit is part of the memory budget in
/// `deploy/k8s/deployment.yaml`.
///
/// Each feature sets the limit on its routes to match its OpenAPI description.
pub(crate) const MAX_BODY_BYTES: usize = 4 * 1024;

/// Reject a path that has no route.
pub(crate) async fn route_not_found() -> ApiError {
    ApiError::NotFound("no route for this path")
}

/// Reject a method that the path does not support.
pub(crate) async fn method_not_allowed() -> ApiError {
    ApiError::MethodNotAllowed
}
