//! [`Problem`], an error response whose statuses are in the type, and
//! [`ProblemJson`], a JSON extractor that rejects with it.
//!
//! The body is the Problem Details object of RFC 9457, sent as
//! `application/problem+json`.

use std::error::Error;
use std::fmt;
use std::sync::Arc;

use axum::extract::{FromRequest, Json, Request};
use axum::http::header::CONTENT_TYPE;
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use schemars::JsonSchema;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::domain::operation::{ApiInput, ApiOutput, Operation};
use crate::domain::schema::Schemas;

const MEDIA_TYPE: &str = "application/problem+json";

/// The status that every [`Problem`] documents, and that [`Problem::internal`] sends.
const INTERNAL: u16 = 500;

/// An error response as defined by RFC 9457.
#[derive(Debug, Serialize, JsonSchema)]
struct ProblemDetails {
    /// A URI that identifies the problem type. `about:blank` means that the
    /// problem has no more meaning than its status code.
    #[serde(rename = "type")]
    kind: &'static str,
    /// A short summary of the problem type: the reason phrase of the status.
    title: &'static str,
    /// The status code of the response.
    status: u16,
    /// What went wrong in this request.
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
}

/// An error response whose possible statuses are in the type.
///
/// It is the error type of a handler: `Result<Json<T>, Problem<404, 409>>`.
/// Each of the up to four statuses is documented with an
/// `application/problem+json` body, and so is 500, which every `Problem` can
/// send through [`Problem::internal`]. [`Problem::with`] accepts only a
/// declared status, so the spec and the response cannot disagree.
///
/// A status that is not a client or server error (`400..=599`) does not compile.
///
/// # Examples
///
/// Write the application error as a plain enum, and one conversion that is
/// generic over the statuses. The `?` operator then converts, and each handler
/// declares the statuses that it can return.
///
/// ```
/// use axum::Json;
/// use axum_openapi_spec_generator::Problem;
///
/// enum AppError {
///     NotFound(u32),
///     Taken(String),
///     Database(std::io::Error),
/// }
///
/// impl<const A: u16, const B: u16, const C: u16, const D: u16> From<AppError>
///     for Problem<A, B, C, D>
/// {
///     fn from(error: AppError) -> Self {
///         match error {
///             AppError::NotFound(id) => Self::with::<404>(format!("no user has the id {id}")),
///             AppError::Taken(name) => Self::with::<409>(format!("the name {name} is taken")),
///             AppError::Database(source) => Self::internal(source),
///         }
///     }
/// }
///
/// fn rename(id: u32, name: String) -> Result<String, AppError> {
///     if id == 0 { Err(AppError::NotFound(id)) } else { Ok(name) }
/// }
///
/// async fn rename_user() -> Result<Json<String>, Problem<404, 409>> {
///     Ok(Json(rename(1, "ada".to_owned())?))
/// }
/// ```
///
/// A status that the type does not declare is a compile error, also when it
/// comes through a `From` impl and `?`. Note that `cargo build` and
/// `cargo test` report it, and `cargo check` does not.
///
/// ```compile_fail
/// use axum_openapi_spec_generator::Problem;
///
/// let _: Problem<404> = Problem::with::<409>("the name is taken");
/// ```
#[derive(Clone, Debug)]
pub struct Problem<const A: u16 = 0, const B: u16 = 0, const C: u16 = 0, const D: u16 = 0> {
    status: StatusCode,
    detail: Option<String>,
    source: Option<ProblemSource>,
}

const fn is_error_or_unused(code: u16) -> bool {
    code == 0 || (400 <= code && code <= 599)
}

impl<const A: u16, const B: u16, const C: u16, const D: u16> Problem<A, B, C, D> {
    /// Evaluated when the type is used, so a bad status is a compile error.
    const DECLARED: () = assert!(
        is_error_or_unused(A)
            && is_error_or_unused(B)
            && is_error_or_unused(C)
            && is_error_or_unused(D),
        "a status of `Problem` is not in `400..=599`"
    );

    /// A problem with the status `S` and a `detail` for the client.
    ///
    /// `S` must be a status of the type, or 500. Any other `S` does not
    /// compile.
    #[expect(
        clippy::missing_panics_doc,
        reason = "the const assertions make the `expect` unreachable"
    )]
    pub fn with<const S: u16>(detail: impl Into<String>) -> Self {
        const {
            assert!(
                S != 0 && (S == A || S == B || S == C || S == D || S == INTERNAL),
                "the status is not declared in the `Problem` type"
            );
        }
        let () = Self::DECLARED;
        Self {
            status: StatusCode::from_u16(S).expect("DECLARED holds, so S is a status code"),
            detail: Some(detail.into()),
            source: None,
        }
    }

    /// A 500 for an error that the client cannot act on.
    ///
    /// The body has no detail, so nothing internal leaks. The `source` goes
    /// into the response extensions as a [`ProblemSource`], where a logging
    /// middleware can read it.
    ///
    /// # Examples
    ///
    /// ```
    /// use axum::response::IntoResponse;
    /// use axum_openapi_spec_generator::{Problem, ProblemSource};
    ///
    /// let problem: Problem = Problem::internal("the disk is full");
    /// let response = problem.into_response();
    /// assert_eq!(response.status(), 500);
    /// let source = response.extensions().get::<ProblemSource>().unwrap();
    /// assert_eq!(source.to_string(), "the disk is full");
    /// ```
    pub fn internal(source: impl Into<Box<dyn Error + Send + Sync>>) -> Self {
        let () = Self::DECLARED;
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            detail: None,
            source: Some(ProblemSource(Arc::from(source.into()))),
        }
    }

    /// The status that the response will have.
    pub fn status(&self) -> StatusCode {
        self.status
    }

    /// The detail that the client will see, if any.
    pub fn detail(&self) -> Option<&str> {
        self.detail.as_deref()
    }
}

impl<const A: u16, const B: u16, const C: u16, const D: u16> IntoResponse for Problem<A, B, C, D> {
    fn into_response(self) -> Response {
        let body = ProblemDetails {
            kind: "about:blank",
            title: self.status.canonical_reason().unwrap_or("Error"),
            status: self.status.as_u16(),
            detail: self.detail,
        };
        let mut response = (self.status, Json(body)).into_response();
        response
            .headers_mut()
            .insert(CONTENT_TYPE, HeaderValue::from_static(MEDIA_TYPE));
        if let Some(source) = self.source {
            response.extensions_mut().insert(source);
        }
        response
    }
}

impl<const A: u16, const B: u16, const C: u16, const D: u16> ApiOutput for Problem<A, B, C, D> {
    fn document_output(schemas: &mut Schemas, operation: &mut Operation) {
        let () = Self::DECLARED;
        let schema = schemas.output::<ProblemDetails>();
        let mut statuses = vec![A, B, C, D, INTERNAL];
        statuses.retain(|status| *status != 0);
        statuses.sort_unstable();
        statuses.dedup();
        for status in statuses {
            let description = StatusCode::from_u16(status)
                .ok()
                .and_then(|status| status.canonical_reason())
                .unwrap_or("Error");
            operation.response(status, description, Some((MEDIA_TYPE, schema.clone())));
        }
    }
}

/// The error behind a [`Problem::internal`] response.
///
/// It is in the extensions of the response, and never in the body. Read it in
/// a middleware to log the error.
///
/// # Examples
///
/// ```
/// use axum::extract::Request;
/// use axum::middleware::Next;
/// use axum::response::Response;
/// use axum_openapi_spec_generator::ProblemSource;
///
/// async fn log_errors(request: Request, next: Next) -> Response {
///     let response = next.run(request).await;
///     if let Some(source) = response.extensions().get::<ProblemSource>() {
///         eprintln!("internal error: {source}");
///     }
///     response
/// }
/// ```
#[derive(Clone, Debug)]
pub struct ProblemSource(Arc<dyn Error + Send + Sync>);

impl ProblemSource {
    /// The error that the handler gave to [`Problem::internal`].
    pub fn error(&self) -> &(dyn Error + Send + Sync + 'static) {
        &*self.0
    }
}

impl fmt::Display for ProblemSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// What [`ProblemJson`] rejects with: the statuses of axum's `JsonRejection`.
type JsonProblem = Problem<400, 413, 415, 422>;

/// `axum::Json` as an extractor, with rejections that are a [`Problem`].
///
/// It reads the same requests as `Json<T>`. A request that `Json<T>` rejects
/// with a plain text body gets the same status here, with an
/// `application/problem+json` body. An API whose handlers return [`Problem`]
/// then has one error format.
///
/// # Examples
///
/// ```
/// use axum::Json;
/// use axum_openapi_spec_generator::ProblemJson;
///
/// async fn create(ProblemJson(name): ProblemJson<String>) -> Json<String> {
///     Json(name)
/// }
/// ```
#[derive(Clone, Copy, Debug, Default)]
pub struct ProblemJson<T>(pub T);

impl<S, T> FromRequest<S> for ProblemJson<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = JsonProblem;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        let rejection = match Json::<T>::from_request(request, state).await {
            Ok(Json(value)) => return Ok(Self(value)),
            Err(rejection) => rejection,
        };
        // `JsonRejection` is non-exhaustive, so go by the status that axum would send.
        let detail = rejection.body_text();
        Err(match rejection.status().as_u16() {
            400 => Problem::with::<400>(detail),
            413 => Problem::with::<413>(detail),
            415 => Problem::with::<415>(detail),
            422 => Problem::with::<422>(detail),
            _ => Problem::internal(rejection),
        })
    }
}

impl<T: JsonSchema> ApiInput for ProblemJson<T> {
    type Rejection = JsonProblem;

    fn document_input(schemas: &mut Schemas, operation: &mut Operation) {
        let schema = schemas.input::<T>();
        operation.body("application/json", schema);
    }
}
