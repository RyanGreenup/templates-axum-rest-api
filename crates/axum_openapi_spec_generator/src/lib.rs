//! Generate an `OpenAPI` 3.1 document from the handlers of an axum 0.8 router.
//!
//! Handler extractors describe parameters and request bodies. Return types
//! describe responses.
//!
//! Replace `axum::Router` with [`ApiRouter`] and the functions in
//! `axum::routing` with [`get`], [`post`] and the others. Call
//! [`ApiRouter::finish`] to get the plain axum router and the document.
//!
//! # Simplifying assumptions
//!
//! - A documented handler is an `async fn` with a concrete return type that
//!   implements [`ApiOutput`]. `impl IntoResponse`, `StatusCode` and
//!   `(StatusCode, T)` hide the response from the type system; use [`Status`]
//!   and `axum::response::NoContent`.
//! - An error is a [`Problem`]. Its statuses are in the type, and its body is
//!   an RFC 9457 `application/problem+json` object. Convert the application's
//!   error enum into it with one generic `From` impl. Every `Problem` also
//!   documents 500, for [`Problem::internal`]. [`ProblemJson`] reads a JSON
//!   body and rejects with a `Problem` instead of plain text.
//! - An extractor names its error responses in [`ApiInput::Rejection`], as
//!   axum's `FromRequest::Rejection` does. Axum's own extractors document the
//!   plain text responses of their rejections.
//! - Schemas come from [`schemars::JsonSchema`]. Request types use the
//!   deserialize contract and response types the serialize contract. A type
//!   that differs between the two appears twice, as `Name` and `NameOutput`.
//! - The document is a [`serde_json::Value`]. There is no typed model of `OpenAPI`.
//! - [`ApiRouter::finish`] panics on mistakes that would produce a wrong document.
//!
//! # What the spec cannot see
//!
//! - Responses that a layer or a fallback produces, such as a timeout.
//! - A hand-written `Serialize` impl that disagrees with its `JsonSchema` impl.
//! - A hand-written [`ApiOutput`] impl that disagrees with its `IntoResponse` impl.
//!
//! # Modules
//!
//! `domain` models the document without axum types. `operation` holds one
//! operation and the two traits, `route_path` holds a parsed route path, and
//! `schema` generates and merges schemas. `adapter::axum` implements the traits
//! for axum's extractors, rejections and responses. `responses` holds this
//! crate's response types, `Status` and `Problem`. `router` wraps the axum
//! router and writes the document.

mod adapter;
mod domain;
mod responses;
mod router;

pub use crate::domain::operation::{
    ApiInput, ApiOutput, HttpMethod, NewResponse, Operation, ParameterIn,
};
pub use crate::domain::schema::Schemas;
pub use crate::responses::problem::{Problem, ProblemJson, ProblemSource};
pub use crate::responses::status::Status;
pub use crate::router::{
    ApiMethodRouter, ApiRouter, DocumentedHandler, delete, get, head, options, patch, post, put,
    trace,
};
