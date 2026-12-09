//! [`ApiOutput`] for axum's rejection types.
//!
//! A rejection is what an extractor responds with when it fails: a plain text
//! body, with a status that this file takes from `extract/rejection.rs` of
//! axum 0.8 and of `axum-core`. An extractor names its rejection in
//! [`ApiInput::Rejection`](crate::ApiInput::Rejection), so each status is
//! written once, here.

use axum::extract::rejection::{
    BytesRejection, ExtensionRejection, FormRejection, JsonRejection, PathRejection,
    QueryRejection, StringRejection,
};

use crate::domain::operation::{ApiOutput, Operation};
use crate::domain::schema::Schemas;

/// `FailedToBufferBody`: a 413 for `LengthLimitError`, and a 400 for
/// `UnknownBodyError`.
impl ApiOutput for BytesRejection {
    fn document_output(_: &mut Schemas, operation: &mut Operation) {
        operation.text_response(400, "The request body cannot be read");
        operation.text_response(413, "The request body is too large");
    }
}

/// `InvalidUtf8` is a 400. The rest is [`BytesRejection`].
impl ApiOutput for StringRejection {
    fn document_output(schemas: &mut Schemas, operation: &mut Operation) {
        operation.text_response(400, "The request body is not valid UTF-8");
        BytesRejection::document_output(schemas, operation);
    }
}

/// `JsonSyntaxError` is a 400, `MissingJsonContentType` a 415 and
/// `JsonDataError` a 422. The rest is [`BytesRejection`].
impl ApiOutput for JsonRejection {
    fn document_output(schemas: &mut Schemas, operation: &mut Operation) {
        operation.text_response(400, "The request body is not valid JSON");
        BytesRejection::document_output(schemas, operation);
        operation.text_response(415, "The `Content-Type` is not `application/json`");
        operation.text_response(422, "The JSON does not match the schema");
    }
}

/// `FailedToDeserializeQueryString` is a 400.
impl ApiOutput for QueryRejection {
    fn document_output(_: &mut Schemas, operation: &mut Operation) {
        operation.text_response(400, "The query string does not match the parameters");
    }
}

/// `FailedToDeserializePathParams` is a 400 for a value that does not parse,
/// and a 500 for a type that cannot hold the parameters of the route.
/// `MissingPathParams` is a 500. Only the 400 is documented: the `Path`
/// impl in `extract.rs` panics on each route that would give a 500.
impl ApiOutput for PathRejection {
    fn document_output(_: &mut Schemas, operation: &mut Operation) {
        operation.text_response(400, "A path parameter does not match its type");
    }
}

/// `MissingExtension` is a 500: no layer has set the extension.
impl ApiOutput for ExtensionRejection {
    fn document_output(_: &mut Schemas, operation: &mut Operation) {
        operation.text_response(500, "The server did not set a request extension");
    }
}

/// `FailedToDeserializeForm` (a form in the query string) is a 400,
/// `InvalidFormContentType` a 415 and `FailedToDeserializeFormBody` a 422.
/// The rest is [`BytesRejection`].
impl ApiOutput for FormRejection {
    fn document_output(schemas: &mut Schemas, operation: &mut Operation) {
        operation.text_response(400, "The form does not match the schema");
        BytesRejection::document_output(schemas, operation);
        operation.text_response(
            415,
            "The `Content-Type` is not `application/x-www-form-urlencoded`",
        );
        operation.text_response(422, "The form body does not match the schema");
    }
}
