//! Shared logic on the HTTP side
//!
//! Includes error responses and extractors. Every response has a JSON body. An
//! error has the form `{"error": "<message>"}`.

mod error;
mod extract;

pub(crate) use self::error::{ApiError, ErrorBody};
pub(crate) use self::extract::{ApiJson, ApiPath};

pub(crate) async fn route_not_found() -> ApiError {
    ApiError::RouteNotFound
}
