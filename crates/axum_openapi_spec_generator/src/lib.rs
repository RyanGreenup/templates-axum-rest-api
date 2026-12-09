//! Generates an `OpenAPI` 3.1 document from the handlers of an axum 0.8 router.
//!
//! The spec comes from the types of each handler: its extractors give the
//! parameters and the request body, and its return type gives the responses.
//! There are no annotations, so the spec cannot disagree with the code.
//!
//! Replace `axum::Router` with [`ApiRouter`] and the functions of
//! `axum::routing` with [`get`], [`post`] and the others. Then call
//! [`ApiRouter::finish`] to get the plain axum router and the document.
//!
//! # Simplifying assumptions
//!
//! - A documented handler is an `async fn` with a concrete return type that
//!   implements [`ApiOutput`]. `impl IntoResponse`, `StatusCode` and
//!   `(StatusCode, T)` hide the response from the type system; use [`Status`]
//!   and `axum::response::NoContent`.
//! - An error is a [`Problem`]: its statuses are in the type, and its body is
//!   an RFC 9457 `application/problem+json` object. Convert the error enum of
//!   the application into it with one generic `From` impl. Every `Problem`
//!   also documents 500, for [`Problem::internal`]. [`ProblemJson`] reads a
//!   JSON body and rejects with a `Problem` and not with plain text.
//! - An extractor names its error responses in [`ApiInput::Rejection`], as
//!   axum's `FromRequest::Rejection` does. Axum's own extractors document the
//!   plain text responses of their rejections.
//! - Schemas come from [`schemars::JsonSchema`]. Request types use the
//!   deserialize contract and response types the serialize contract. A type
//!   that differs between the two appears twice, as `Name` and `NameOutput`.
//! - The document is a [`serde_json::Value`]. There is no typed model of `OpenAPI`.
//! - A mistake that would give a wrong document panics in
//!   [`ApiRouter::finish`], when the server starts.
//!
//! # What the spec cannot see
//!
//! - Responses that a layer or a fallback produces, such as a timeout.
//! - A hand-written `Serialize` impl that disagrees with its `JsonSchema` impl.
//! - A hand-written [`ApiOutput`] impl that disagrees with its `IntoResponse` impl.
//!
//! # Modules
//!
//! `domain` is the model of the document and names no axum type: `operation`
//! holds one operation and the two traits, `route_path` a parsed route path,
//! and `schema` generates and merges schemas. `adapter::axum` implements the
//! traits for axum's extractors, rejections and responses. `responses` holds
//! the response types of this crate: `Status` and `Problem`. `router` wraps
//! the axum router and writes the document.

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
