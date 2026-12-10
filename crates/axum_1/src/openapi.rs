//! The OpenAPI document of the API
//!
//! This contains the OpenAPI specification and the route that serves it. This
//! module adds the facts about the API as a whole and serves the result as
//! JSON.
//!
//! The features describe their own paths and schemas.

use std::sync::Arc;

use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use utoipa::OpenApi;
use utoipa::openapi::OpenApi as Document;

/// The path that serves the document.
pub(crate) const PATH: &str = "/openapi.json";

/// The part of the document that no feature owns. The version is the version of this crate.
#[derive(OpenApi)]
#[openapi(
    info(
        title = "axum-1",
        description = "An HTTP API that keeps a registry of users. \
            An error has the form `{\"error\": \"<message>\"}`.",
    ),
    tags((name = "users", description = "The user registry.")),
)]
struct Base;

/// The document before the features add their paths.
pub(crate) fn base() -> Document {
    let mut document = Base::openapi();
    // The crate declares no license, and the derive then writes one with an empty name.
    document.info.license = None;
    document
}

/// A router that serves `document` at [`PATH`].
pub(crate) fn route(document: Document) -> Router {
    // The document is built once. Each request serializes the shared copy.
    let document = Arc::new(document);
    Router::new().route(
        PATH,
        get(move || {
            let document = Arc::clone(&document);
            async move { serve(&document) }
        }),
    )
}

fn serve(document: &Document) -> Response {
    Json(document).into_response()
}
