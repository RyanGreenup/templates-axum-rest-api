//! [`ApiOutput`] for axum's response types.
//!
//! There is on purpose no impl for `StatusCode`, `(StatusCode, T)`,
//! `Response` or `impl IntoResponse`. Their status and body are known only at
//! run time, so the spec could only guess. Use [`Status`](crate::Status) and
//! [`NoContent`] to put the status in the type.

use axum::extract::Json;
use axum::response::{Html, NoContent, Redirect};
use schemars::JsonSchema;
use serde_json::json;

use crate::domain::operation::{ApiOutput, Operation};
use crate::domain::schema::Schemas;

impl<T: JsonSchema> ApiOutput for Json<T> {
    fn document_output(schemas: &mut Schemas, operation: &mut Operation) {
        operation.json_response::<T>(schemas, 200, "OK");
    }
}

impl ApiOutput for () {
    fn document_output(_: &mut Schemas, operation: &mut Operation) {
        operation.response(200, "OK", None);
    }
}

impl ApiOutput for NoContent {
    fn document_output(_: &mut Schemas, operation: &mut Operation) {
        operation.response(204, "No Content", None);
    }
}

impl ApiOutput for String {
    fn document_output(_: &mut Schemas, operation: &mut Operation) {
        operation.text_response(200, "OK");
    }
}

impl ApiOutput for &'static str {
    fn document_output(_: &mut Schemas, operation: &mut Operation) {
        operation.text_response(200, "OK");
    }
}

impl<T> ApiOutput for Html<T> {
    fn document_output(_: &mut Schemas, operation: &mut Operation) {
        let schema = json!({ "type": "string" });
        operation.response(200, "OK", Some(("text/html", schema)));
    }
}

/// Either response: `Ok` documents the responses of `T` and `Err` those of `E`.
impl<T: ApiOutput, E: ApiOutput> ApiOutput for Result<T, E> {
    fn document_output(schemas: &mut Schemas, operation: &mut Operation) {
        T::document_output(schemas, operation);
        E::document_output(schemas, operation);
    }
}

/// Not implemented yet. The handler compiles, and the spec generation stops here.
impl ApiOutput for Redirect {
    fn document_output(_: &mut Schemas, _: &mut Operation) {
        todo!("`Redirect`: the status (303, 307 or 308) is chosen at run time")
    }
}
