//! Implement [`ApiOutput`] for axum's rejection types.
//!
//! Extractor rejections return plain text responses. Their statuses come from
//! `extract/rejection.rs` in axum 0.8 and `axum-core`.
//! Each extractor names its rejection in
//! [`ApiInput::Rejection`](crate::ApiInput::Rejection).

use axum::extract::rejection::{
    BytesRejection, ExtensionRejection, FormRejection, JsonRejection, PathRejection,
    QueryRejection, StringRejection,
};

use crate::domain::operation::{ApiOutput, Operation};
use crate::domain::schema::Schemas;

/// `FailedToBufferBody` is a 413 for `LengthLimitError` and a 400 for
/// `UnknownBodyError`.
impl ApiOutput for BytesRejection {
    fn document_output(_: &mut Schemas, operation: &mut Operation) {
        operation.text_response(400, "The request body cannot be read");
        operation.text_response(413, "The request body is too large");
    }
}

/// `InvalidUtf8` is a 400. [`BytesRejection`] covers the rest.
impl ApiOutput for StringRejection {
    fn document_output(schemas: &mut Schemas, operation: &mut Operation) {
        operation.text_response(400, "The request body is not valid UTF-8");
        BytesRejection::document_output(schemas, operation);
    }
}

/// `JsonSyntaxError` is a 400, `MissingJsonContentType` a 415 and
/// `JsonDataError` a 422. [`BytesRejection`] covers the rest.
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

/// Document invalid path parameter values as a 400 response.
///
/// `FailedToDeserializePathParams` returns a 500 for a type that cannot hold
/// the route parameters. `MissingPathParams` also returns a 500.
/// Only the 400 is documented. The `Path` impl in `extract.rs` panics when it
/// detects incompatible route parameters.
impl ApiOutput for PathRejection {
    fn document_output(_: &mut Schemas, operation: &mut Operation) {
        operation.text_response(400, "A path parameter does not match its type");
    }
}

/// `MissingExtension` is a 500: no layer set the extension.
impl ApiOutput for ExtensionRejection {
    fn document_output(_: &mut Schemas, operation: &mut Operation) {
        operation.text_response(500, "The server did not set a request extension");
    }
}

/// `FailedToDeserializeForm` (a form in the query string) is a 400,
/// `InvalidFormContentType` a 415 and `FailedToDeserializeFormBody` a 422.
/// [`BytesRejection`] covers the rest.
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
