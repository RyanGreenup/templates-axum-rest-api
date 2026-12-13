//! Provide extractors that return an [`ApiError`] on rejection.
//!
//! Unlike axum's extractors, these return errors in the shared JSON format.

use axum::extract::{FromRequest, FromRequestParts};

use super::error::ApiError;

/// Extract a JSON request body.
///
/// This body extractor must be the last handler argument.
#[derive(Debug, FromRequest)]
#[from_request(via(axum::Json), rejection(ApiError))]
pub(crate) struct ApiJson<T>(pub(crate) T);

/// Extract the parameters of the matched path.
#[derive(Debug, FromRequestParts)]
#[from_request(via(axum::extract::Path), rejection(ApiError))]
pub(crate) struct ApiPath<T>(pub(crate) T);

/// Extract the deserialized query string.
#[derive(Debug, FromRequestParts)]
#[from_request(via(axum::extract::Query), rejection(ApiError))]
pub(crate) struct ApiQuery<T>(pub(crate) T);
