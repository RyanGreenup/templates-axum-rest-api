//! [`Status`], a response with its status code in the type.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

use crate::domain::operation::{ApiOutput, Operation};
use crate::domain::schema::Schemas;

/// Define a response with its status code in the type.
///
/// Use this in place of axum's `(StatusCode, T)`, whose status the spec cannot see.
/// A `CODE` outside `100..=999` fails compilation when the response is used.
///
/// # Examples
///
/// ```
/// use axum::Json;
/// use axum_openapi_spec_generator::Status;
///
/// async fn create(Json(name): Json<String>) -> Status<201, Json<String>> {
///     Status(Json(name))
/// }
///
/// async fn find() -> Result<Json<String>, Status<404, ()>> {
///     Err(Status(()))
/// }
/// ```
///
/// A `CODE` that is not a status code is a compile error:
///
/// ```compile_fail
/// use axum::response::IntoResponse;
/// use axum_openapi_spec_generator::Status;
///
/// let _ = Status::<99, ()>(()).into_response();
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status<const CODE: u16, T>(pub T);

impl<const CODE: u16, T> Status<CODE, T> {
    /// A `CODE` out of range is a compile error in code that builds or documents a `Status`:
    /// each of those evaluates this. A type that nothing builds or documents compiles.
    const IN_RANGE: () = assert!(
        100 <= CODE && CODE <= 999,
        "the CODE of `Status<CODE, T>` is not a status code"
    );

    fn status() -> StatusCode {
        let () = Self::IN_RANGE;
        StatusCode::from_u16(CODE).expect("IN_RANGE holds, so CODE is a status code")
    }
}

impl<const CODE: u16, T: IntoResponse> IntoResponse for Status<CODE, T> {
    fn into_response(self) -> Response {
        (Self::status(), self.0).into_response()
    }
}

impl<const CODE: u16, T: ApiOutput> ApiOutput for Status<CODE, T> {
    fn document_output(schemas: &mut Schemas, operation: &mut Operation) {
        let mut inner = operation.scratch();
        T::document_output(schemas, &mut inner);
        let description = Self::status().canonical_reason().unwrap_or("Response");
        operation.absorb_responses_as(CODE, description, inner);
    }
}
