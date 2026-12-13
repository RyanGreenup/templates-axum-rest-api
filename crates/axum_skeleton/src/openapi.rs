//! Build and serve the API's OpenAPI document as JSON.
//!
//! Features describe their own paths and schemas.

use std::sync::Arc;

use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use utoipa::OpenApi;
use utoipa::openapi::OpenApi as Document;

/// The path that serves the document.
pub(crate) const PATH: &str = "/openapi.json";

/// Define API-wide metadata.
///
/// The version is this crate's version.
#[derive(OpenApi)]
#[openapi(
    info(
        title = "axum-skeleton",
        description = "An HTTP API that keeps a registry of users. \
            An error has the form `{\"error\": \"<message>\"}`. \
            Any request can also get an error that no operation lists: `404` for a path \
            with no route, `405` for a method that the path does not have, and a `5xx` \
            from the server in front of the routes, such as `503` when it is at capacity.",
    ),
    tags((name = "users", description = "The user registry.")),
)]
struct Base;

/// Build the document before features add their paths.
pub(crate) fn base() -> Document {
    let mut document = Base::openapi();
    // The crate declares no license, and the derive then writes one with an empty name.
    document.info.license = None;
    document
}

/// Serve `document` at [`PATH`].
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
