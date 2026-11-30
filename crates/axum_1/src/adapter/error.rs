//! The one error type that handlers and extractors return to a client.

use axum::Json;
use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use thiserror::Error;

/// An error that a request handler or an extractor returns to the client.
///
/// The `Display` text is the message the client sees, so it must not carry
/// internal detail.
#[derive(Debug, Error)]
pub(crate) enum ApiError {
    #[error("user not found")]
    UserNotFound,
    #[error("no route for this path")]
    RouteNotFound,
    /// The handler did not answer within the request timeout.
    #[error("request timed out")]
    RequestTimedOut,
    /// Too many requests are in progress. The request was not started, so
    /// the client or the load balancer can send it again.
    #[error("server is at capacity")]
    Overloaded,
    /// A handler panicked. The client gets no detail.
    #[error("internal server error")]
    Internal,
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
            // Not 504 or 408: this server is not a gateway, and the client
            // was not the slow side.
            Self::RequestTimedOut | Self::Overloaded => StatusCode::SERVICE_UNAVAILABLE,
            Self::Internal => StatusCode::INTERNAL_SERVER_ERROR,
            Self::Json(rejection) => rejection.status(),
            Self::Path(rejection) => rejection.status(),
        }
    }
}

/// The JSON body of every error response.
#[derive(Debug, Serialize)]
struct ErrorBody {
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
