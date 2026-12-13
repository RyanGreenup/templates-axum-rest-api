//! Define errors that handlers and extractors return to clients.

use axum::Json;
use axum::extract::rejection::{JsonRejection, PathRejection, QueryRejection};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use thiserror::Error;
use utoipa::ToSchema;

/// Define errors returned by handlers and extractors.
///
/// `Display` text reaches the client and must not contain internal details.
/// Features supply their own messages to general variants such as
/// [`ApiError::NotFound`].
///
/// axum and serde provide the `Json`, `Path`, and `Query` messages.
/// Their wording can change between versions, so clients must use the status instead.
///
/// No variant currently returns `500`. A future variant for internal failures
/// must log the cause and hide it from the client.
#[derive(Debug, Error)]
pub(crate) enum ApiError {
    /// The named resource does not exist. The text identifies it.
    #[error("{0}")]
    NotFound(&'static str),
    /// The route does not support the requested method.
    #[error("method not allowed for this path")]
    MethodNotAllowed,
    /// The store is full, The text indicates the store.
    ///
    /// `507` distinguishes a full store from `503` load shedding, where retrying
    /// can help, and from `409` conflicts with a resource.
    /// Clients that do not recognize `507` interpret it as `500`.
    ///
    /// The `5xx` status signals the outage to server logs and load balancers.
    #[error("{0}")]
    InsufficientStorage(&'static str),
    /// The request body is not the JSON that the handler expects.
    #[error(transparent)]
    Json(#[from] JsonRejection),
    /// A path parameter does not parse to the type that the handler expects.
    #[error(transparent)]
    Path(#[from] PathRejection),
    /// The query string does not parse to the type that the handler expects.
    #[error(transparent)]
    Query(#[from] QueryRejection),
}

impl ApiError {
    fn status(&self) -> StatusCode {
        match self {
            Self::NotFound(_) => StatusCode::NOT_FOUND,
            Self::MethodNotAllowed => StatusCode::METHOD_NOT_ALLOWED,
            Self::InsufficientStorage(_) => StatusCode::INSUFFICIENT_STORAGE,
            Self::Json(rejection) => rejection.status(),
            Self::Path(rejection) => rejection.status(),
            Self::Query(rejection) => rejection.status(),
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
