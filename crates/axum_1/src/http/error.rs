//! Errors that handlers and extractors return to a client.

use axum::Json;
use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use thiserror::Error;
use utoipa::ToSchema;

/// An error that a request handler or an extractor returns to the client.
///
/// The `Display` text is the message the client sees, so it must **not** contain internal details.
#[derive(Debug, Error)]
pub(crate) enum ApiError {
    #[error("user not found")]
    UserNotFound,
    #[error("no route for this path")]
    RouteNotFound,
    /// The request body is not the JSON that the handler expects.
    #[error(transparent)]
    Json(#[from] JsonRejection),
    /// A path parameter does not parse to the type that the handler expects.
    #[error(transparent)]
    Path(#[from] PathRejection),
}

impl ApiError {
    fn status(&self) -> StatusCode {
        match self {
            Self::UserNotFound | Self::RouteNotFound => StatusCode::NOT_FOUND,
            Self::Json(rejection) => rejection.status(),
            Self::Path(rejection) => rejection.status(),
        }
    }
}

/// The JSON body of every error response.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct ErrorBody {
    /// What went wrong, in words for the client.
    error: String,
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = ErrorBody {
            error: self.to_string(),
        };
        (self.status(), Json(body)).into_response()
    }
}
