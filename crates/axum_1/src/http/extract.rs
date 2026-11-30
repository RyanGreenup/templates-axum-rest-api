//! Extractors that reject a request with an [`ApiError`].
//!
//! The extractors from axum reject with a plain text body. These wrap them so
//! that a rejection has the same JSON form as every other error.

use axum::extract::{FromRequest, FromRequestParts};

use super::error::ApiError;

/// The request body, deserialized from JSON. As a body extractor it must be
/// the last argument of a handler.
#[derive(Debug, FromRequest)]
#[from_request(via(axum::Json), rejection(ApiError))]
pub(crate) struct ApiJson<T>(pub(crate) T);

/// The parameters of the matched path.
#[derive(Debug, FromRequestParts)]
#[from_request(via(axum::extract::Path), rejection(ApiError))]
pub(crate) struct ApiPath<T>(pub(crate) T);
