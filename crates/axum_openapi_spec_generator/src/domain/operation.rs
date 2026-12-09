//! One `OpenAPI` operation, and the two traits that fill it in.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::convert::Infallible;
use std::fmt;

use schemars::JsonSchema;
use serde_json::{Map, Value, json};

use crate::domain::route_path::RoutePath;
use crate::domain::schema::{Renames, Schemas, remove_null, rename_refs};

/// Documents an extractor: what the handler reads from the request, and the
/// responses that the extractor sends when it fails.
///
/// Implement it for your own extractors. `Rejection` has no default, so an
/// extractor cannot forget its error responses. The default of
/// `document_input` documents nothing, which is correct for an extractor that
/// reads no client input.
///
/// # Examples
///
/// An extractor that reads nothing from the client and cannot fail:
///
/// ```
/// use std::convert::Infallible;
///
/// use axum_openapi_spec_generator::ApiInput;
///
/// struct RequestId;
///
/// impl ApiInput for RequestId {
///     type Rejection = Infallible;
/// }
/// ```
///
/// An extractor that reads a header and answers 401 without it:
///
/// ```
/// use axum_openapi_spec_generator::{ApiInput, Operation, ParameterIn, Problem, Schemas};
/// use serde_json::json;
///
/// struct ApiKey(String);
///
/// impl ApiInput for ApiKey {
///     type Rejection = Problem<401>;
///
///     fn document_input(_: &mut Schemas, operation: &mut Operation) {
///         operation.parameter(ParameterIn::Header, "X-Api-Key", json!({ "type": "string" }), true);
///     }
/// }
/// ```
pub trait ApiInput {
    /// What the extractor responds with when it fails: the `Rejection` of its
    /// `FromRequest` or `FromRequestParts` impl. Use [`Infallible`] for an
    /// extractor that cannot fail. Every handler with this extractor
    /// documents the responses of this type.
    ///
    /// It must be the same type as that `Rejection`, or a handler with the
    /// extractor is not a documented handler. This extractor answers 401,
    /// and says that it cannot fail:
    ///
    /// ```compile_fail
    /// use std::convert::Infallible;
    ///
    /// use axum::extract::FromRequestParts;
    /// use axum::http::request::Parts;
    /// use axum_openapi_spec_generator::{ApiInput, ApiRouter, Problem, get};
    ///
    /// struct ApiKey;
    ///
    /// impl<S: Sync> FromRequestParts<S> for ApiKey {
    ///     type Rejection = Problem<401>;
    ///
    ///     async fn from_request_parts(_: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
    ///         Err(Problem::with::<401>("the request has no key"))
    ///     }
    /// }
    ///
    /// impl ApiInput for ApiKey {
    ///     type Rejection = Infallible;
    /// }
    ///
    /// async fn secret(_: ApiKey) {}
    ///
    /// let api: ApiRouter = ApiRouter::new().route("/secret", get(secret));
    /// ```
    type Rejection: ApiOutput;

    /// Adds the parameters and the body of this extractor to `operation`.
    fn document_input(schemas: &mut Schemas, operation: &mut Operation) {
        let _ = (schemas, operation);
    }
}

/// Documents a response type: every response that it can turn into.
///
/// There is no default. A type whose status code or body is known only at run
/// time, such as `StatusCode` or `impl IntoResponse`, cannot be documented and
/// so cannot be returned from a documented handler.
pub trait ApiOutput {
    /// Adds every response that this type can produce to `operation`.
    fn document_output(schemas: &mut Schemas, operation: &mut Operation);
}

/// No response: the rejection of an extractor that cannot fail.
impl ApiOutput for Infallible {
    fn document_output(_: &mut Schemas, _: &mut Operation) {}
}

/// The HTTP method of an operation.
///
/// It is not `axum::http::Method`, which also holds methods that are known
/// only at run time. The name differs so that a file can import both.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HttpMethod {
    /// `GET`
    Get,
    /// `POST`
    Post,
    /// `PUT`
    Put,
    /// `PATCH`
    Patch,
    /// `DELETE`
    Delete,
    /// `HEAD`
    Head,
    /// `OPTIONS`
    Options,
    /// `TRACE`
    Trace,
}

impl HttpMethod {
    /// The method in lower case, as a path item of the document names it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Get => "get",
            Self::Post => "post",
            Self::Put => "put",
            Self::Patch => "patch",
            Self::Delete => "delete",
            Self::Head => "head",
            Self::Options => "options",
            Self::Trace => "trace",
        }
    }
}

impl fmt::Display for HttpMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Where a parameter is read from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParameterIn {
    /// A `{name}` segment of the route path.
    Path,
    /// The query string.
    Query,
    /// A request header.
    Header,
    /// A cookie.
    Cookie,
}

impl ParameterIn {
    fn as_str(self) -> &'static str {
        match self {
            Self::Path => "path",
            Self::Query => "query",
            Self::Header => "header",
            Self::Cookie => "cookie",
        }
    }
}

#[derive(Debug)]
struct Parameter {
    location: ParameterIn,
    name: String,
    required: bool,
    schema: Value,
}

impl Parameter {
    fn into_value(self) -> Value {
        let mut parameter = Map::new();
        if let Some(description) = self.schema.get("description") {
            parameter.insert("description".to_owned(), description.clone());
        }
        parameter.insert("name".to_owned(), self.name.into());
        parameter.insert("in".to_owned(), self.location.as_str().into());
        parameter.insert("required".to_owned(), self.required.into());
        parameter.insert("schema".to_owned(), self.schema);
        parameter.into()
    }
}

#[derive(Debug)]
struct Body {
    required: bool,
    /// Media type to schema.
    content: BTreeMap<String, Value>,
}

#[derive(Debug)]
struct Header {
    required: bool,
    schema: Value,
}

#[derive(Debug, Default)]
struct Response {
    /// One for each source of this status, without repeats.
    descriptions: Vec<String>,
    /// Media type to schema.
    content: BTreeMap<String, Value>,
    /// Header name to header.
    headers: BTreeMap<String, Header>,
}

impl Response {
    fn new(description: &str, content: Option<(&str, Value)>) -> Self {
        Self {
            descriptions: vec![description.to_owned()],
            content: content
                .into_iter()
                .map(|(media_type, schema)| (media_type.to_owned(), schema))
                .collect(),
            headers: BTreeMap::new(),
        }
    }

    /// Makes this response describe what it or `other` describes.
    ///
    /// A header that only one of the two has is not required afterwards.
    fn merge(&mut self, other: Self) {
        for description in other.descriptions {
            if !self.descriptions.contains(&description) {
                self.descriptions.push(description);
            }
        }
        for (media_type, schema) in other.content {
            merge_schema(self.content.entry(media_type), schema);
        }
        for (name, header) in &mut self.headers {
            header.required &= other.headers.contains_key(name);
        }
        for (name, header) in other.headers {
            match self.headers.entry(name) {
                Entry::Vacant(entry) => {
                    entry.insert(Header {
                        required: false,
                        schema: header.schema,
                    });
                }
                Entry::Occupied(mut entry) => {
                    let ours = entry.get_mut();
                    ours.required &= header.required;
                    ours.schema = any_of(ours.schema.take(), header.schema);
                }
            }
        }
    }

    fn into_value(self) -> Value {
        let mut value = Map::new();
        value.insert(
            "description".to_owned(),
            self.descriptions.join("; ").into(),
        );
        if !self.headers.is_empty() {
            let headers = self.headers.into_iter().map(|(name, header)| {
                let header = json!({ "required": header.required, "schema": header.schema });
                (name, header)
            });
            value.insert("headers".to_owned(), Value::Object(headers.collect()));
        }
        if !self.content.is_empty() {
            let content = self
                .content
                .into_iter()
                .map(|(media_type, schema)| (media_type, media(schema)));
            value.insert("content".to_owned(), Value::Object(content.collect()));
        }
        value.into()
    }
}

/// Puts `schema` into the entry, as an `anyOf` with a schema that is there.
fn merge_schema(entry: Entry<'_, String, Value>, schema: Value) {
    match entry {
        Entry::Vacant(entry) => {
            entry.insert(schema);
        }
        Entry::Occupied(mut entry) => {
            let merged = any_of(entry.get_mut().take(), schema);
            entry.insert(merged);
        }
    }
}

/// One response that is being added to an [`Operation`]. It is what
/// [`Operation::response`] returns, and it can take headers.
///
/// The response joins the operation when this value is dropped, at the end
/// of the statement. The headers are then part of the response before it is
/// merged with another response of the same status, so the document can say
/// truly which headers every response of that status has.
#[derive(Debug)]
pub struct NewResponse<'a> {
    operation: &'a mut Operation,
    status: u16,
    response: Response,
}

impl NewResponse<'_> {
    /// Adds a header to this response. `required` says whether the response
    /// always has the header.
    ///
    /// The name of a header has no case, so it is written in lower case:
    /// `ETag` and `etag` are one header. When this response already has the
    /// header, the two schemas become an `anyOf`, and the header is required
    /// when either call says so: both calls describe the same response.
    ///
    /// # Examples
    ///
    /// ```
    /// use axum_openapi_spec_generator::{ApiOutput, Operation, Schemas};
    /// use serde_json::json;
    ///
    /// struct Created;
    ///
    /// impl ApiOutput for Created {
    ///     fn document_output(_: &mut Schemas, operation: &mut Operation) {
    ///         let schema = json!({ "type": "string", "format": "uri-reference" });
    ///         operation
    ///             .response(201, "Created", None)
    ///             .header("Location", schema, true);
    ///     }
    /// }
    /// ```
    pub fn header(&mut self, name: &str, schema: Value, required: bool) -> &mut Self {
        match self.response.headers.entry(name.to_ascii_lowercase()) {
            Entry::Vacant(entry) => {
                entry.insert(Header { required, schema });
            }
            Entry::Occupied(mut entry) => {
                let header = entry.get_mut();
                header.required |= required;
                header.schema = any_of(header.schema.take(), schema);
            }
        }
        self
    }
}

impl Drop for NewResponse<'_> {
    fn drop(&mut self) {
        let response = std::mem::take(&mut self.response);
        self.operation.merge_response(self.status, response);
    }
}

/// The operation that is being documented: one method on one route.
#[derive(Debug)]
pub struct Operation {
    method: HttpMethod,
    route: RoutePath,
    parameters: Vec<Parameter>,
    body: Option<Body>,
    responses: BTreeMap<u16, Response>,
}

impl Operation {
    pub(crate) fn new(method: HttpMethod, route: RoutePath) -> Self {
        Self {
            method,
            route,
            parameters: Vec::new(),
            body: None,
            responses: BTreeMap::new(),
        }
    }

    /// An empty operation for the same method and route. A response type of
    /// this crate that wraps another, such as `Status`, documents the inner
    /// type into it, and then moves the responses into the real operation
    /// with [`Operation::absorb_responses_as`]. Both are private to the
    /// crate: a wrapper outside it is made of the public types.
    pub(crate) fn scratch(&self) -> Self {
        Self::new(self.method, self.route.clone())
    }

    /// The HTTP method. An extractor that reads a request differently for
    /// each method, such as a form, documents itself by it.
    pub fn method(&self) -> HttpMethod {
        self.method
    }

    /// The route path in axum syntax, such as `/todos/{id}`.
    pub fn path(&self) -> &str {
        self.route.as_str()
    }

    /// The names of the `{name}` and `{*name}` segments of the route path, in order.
    pub fn path_parameters(&self) -> Vec<&str> {
        self.route.parameters()
    }

    pub(crate) fn route(&self) -> &RoutePath {
        &self.route
    }

    /// Adds one parameter. A path parameter is always required. The name of
    /// a header parameter has no case, so it is written in lower case.
    ///
    /// # Panics
    ///
    /// Panics when the operation already has a parameter with this name in
    /// this location.
    pub fn parameter(&mut self, location: ParameterIn, name: &str, schema: Value, required: bool) {
        let name = match location {
            ParameterIn::Header => name.to_ascii_lowercase(),
            _ => name.to_owned(),
        };
        assert!(
            !self
                .parameters
                .iter()
                .any(|p| p.name == name && p.location == location),
            "{}: two extractors read the {} parameter `{name}`",
            self.route,
            location.as_str()
        );
        let mut schema = schema;
        remove_null(&mut schema);
        self.parameters.push(Parameter {
            location,
            name,
            required: required || location == ParameterIn::Path,
            schema,
        });
    }

    /// Adds one parameter for each property of an object schema, as
    /// `Query<Struct>` and `Path<Struct>` read them.
    ///
    /// # Panics
    ///
    /// Panics when the schema is not an object with named properties.
    pub fn parameters_from_object(
        &mut self,
        schemas: &Schemas,
        location: ParameterIn,
        schema: Value,
    ) {
        let schema = schemas.resolve_input(schema);
        let properties = schema["properties"].as_object().unwrap_or_else(|| {
            panic!(
                "{}: {} parameters need a struct with named fields",
                self.route,
                location.as_str()
            )
        });
        let required: Vec<&str> = schema["required"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        for (name, property) in properties {
            let required = required.contains(&name.as_str());
            self.parameter(location, name, property.clone(), required);
        }
    }

    /// Sets the request body. The request must have it; see
    /// [`Operation::body_is_optional`].
    ///
    /// # Panics
    ///
    /// Panics when the operation already has a body: a request has one.
    pub fn body(&mut self, media_type: &str, schema: Value) {
        assert!(
            self.body.is_none(),
            "{}: two extractors read the request body",
            self.route
        );
        self.body = Some(Body {
            required: true,
            content: BTreeMap::from([(media_type.to_owned(), schema)]),
        });
    }

    /// Marks the request body as one that the request can leave out.
    ///
    /// An extractor that wraps a body extractor calls it after the inner
    /// extractor has set the body.
    ///
    /// # Panics
    ///
    /// Panics when the operation has no body.
    pub fn body_is_optional(&mut self) {
        let Some(body) = &mut self.body else {
            panic!("{}: there is no request body to make optional", self.route);
        };
        body.required = false;
    }

    /// Adds a response. `content` is the media type and the schema of the
    /// body, or `None` for an empty body. Add the headers of the response to
    /// the value that this returns: see [`NewResponse::header`].
    ///
    /// Responses with the same status are merged: each different description
    /// is kept, the media types are combined, and two different schemas for
    /// one media type become an `anyOf`. A header stays required only when
    /// every response of the status has it as required. Use response-side
    /// schemas from [`Schemas::output`].
    pub fn response(
        &mut self,
        status: u16,
        description: &str,
        content: Option<(&str, Value)>,
    ) -> NewResponse<'_> {
        NewResponse {
            operation: self,
            status,
            response: Response::new(description, content),
        }
    }

    fn merge_response(&mut self, status: u16, response: Response) {
        match self.responses.entry(status) {
            Entry::Vacant(entry) => {
                entry.insert(response);
            }
            Entry::Occupied(mut entry) => entry.get_mut().merge(response),
        }
    }

    /// Adds a JSON response with the response-side schema of `T`.
    pub fn json_response<T: JsonSchema>(
        &mut self,
        schemas: &mut Schemas,
        status: u16,
        description: &str,
    ) -> NewResponse<'_> {
        let schema = schemas.output::<T>();
        self.response(status, description, Some(("application/json", schema)))
    }

    /// Adds a plain text response, such as the rejections that axum's own
    /// extractors return.
    pub fn text_response(&mut self, status: u16, description: &str) -> NewResponse<'_> {
        let schema = json!({ "type": "string" });
        self.response(status, description, Some(("text/plain", schema)))
    }

    /// Moves every response of `other` into this operation under one status,
    /// with its content and its headers.
    ///
    /// # Panics
    ///
    /// Panics when `other` has a parameter or a request body. Only its
    /// responses move, so the rest would be lost without a word; and a
    /// response type has no reason to document a part of the request.
    pub(crate) fn absorb_responses_as(&mut self, status: u16, description: &str, other: Self) {
        assert!(
            other.parameters.is_empty() && other.body.is_none(),
            "{}: a response type documents a parameter or a request body",
            self.route
        );
        for mut response in other.responses.into_values() {
            response.descriptions = vec![description.to_owned()];
            self.merge_response(status, response);
        }
    }

    /// The operation as an `OpenAPI` operation object, on top of `fields`.
    ///
    /// # Panics
    ///
    /// A `{name}` segment of the route that no extractor documents is any
    /// string: the handler does not read it, and `OpenAPI` requires each one
    /// to be a parameter.
    ///
    /// # Panics
    ///
    /// Panics when the operation has no response, or when a path parameter is
    /// not a `{name}` segment of the route. The document would be invalid.
    pub(crate) fn into_value(mut self, mut fields: Map<String, Value>, renames: &Renames) -> Value {
        let is_documented = |name: &str, parameters: &[Parameter]| {
            parameters
                .iter()
                .any(|p| p.location == ParameterIn::Path && p.name == name)
        };
        let expected: Vec<String> = self
            .path_parameters()
            .into_iter()
            .map(str::to_owned)
            .collect();
        let unknown = self
            .parameters
            .iter()
            .any(|p| p.location == ParameterIn::Path && !expected.contains(&p.name));
        assert!(
            !unknown,
            "{}: the `Path` extractor does not match the route parameters",
            self.route
        );
        for name in expected {
            if !is_documented(&name, &self.parameters) {
                let schema = json!({ "type": "string" });
                self.parameter(ParameterIn::Path, &name, schema, true);
            }
        }
        assert!(
            !self.responses.is_empty(),
            "{}: the handler documents no response",
            self.route
        );

        if !self.parameters.is_empty() {
            let parameters = self.parameters.into_iter().map(Parameter::into_value);
            fields.insert("parameters".to_owned(), parameters.collect());
        }
        if let Some(body) = self.body {
            let content = body
                .content
                .into_iter()
                .map(|(media_type, schema)| (media_type, media(schema)));
            let content = Value::Object(content.collect());
            let body = json!({ "required": body.required, "content": content });
            fields.insert("requestBody".to_owned(), body);
        }
        let responses = self
            .responses
            .into_iter()
            .map(|(status, response)| (status.to_string(), response.into_value()));
        let mut responses = Value::Object(responses.collect());
        rename_refs(&mut responses, renames);
        fields.insert("responses".to_owned(), responses);
        Value::Object(fields)
    }
}

/// An `OpenAPI` media type object that holds `schema`.
fn media(schema: Value) -> Value {
    Value::Object(Map::from_iter([("schema".to_owned(), schema)]))
}

/// A schema that accepts what `first` or `second` accepts.
fn any_of(first: Value, second: Value) -> Value {
    if first == second {
        return first;
    }
    let mut options = match first {
        Value::Object(mut map) if map.len() == 1 && map.contains_key("anyOf") => {
            match map.remove("anyOf") {
                Some(Value::Array(options)) => options,
                other => vec![json!({ "anyOf": other })],
            }
        }
        other => vec![other],
    };
    if !options.contains(&second) {
        options.push(second);
    }
    json!({ "anyOf": options })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn operation(path: &str) -> Operation {
        Operation::new(HttpMethod::Get, RoutePath::parse(path))
    }

    fn render(operation: Operation) -> Value {
        operation.into_value(Map::new(), &Renames::new())
    }

    fn string() -> Value {
        json!({ "type": "string" })
    }

    #[test]
    fn path_parameters_are_read_from_the_route() {
        let operation = operation("/orgs/{org}/files/{*rest}");
        assert_eq!(operation.path_parameters(), ["org", "rest"]);
        assert_eq!(operation.path(), "/orgs/{org}/files/{*rest}");
    }

    #[test]
    fn an_operation_knows_its_method() {
        let operation = Operation::new(HttpMethod::Patch, RoutePath::parse("/"));
        assert_eq!(operation.method(), HttpMethod::Patch);
        assert_eq!(operation.scratch().method(), HttpMethod::Patch);
        assert_eq!(HttpMethod::Patch.to_string(), "patch");
    }

    #[test]
    fn responses_with_one_status_are_merged() {
        let mut operation = operation("/");
        operation.response(400, "Bad JSON", Some(("text/plain", string())));
        operation.response(
            400,
            "Bad input",
            Some(("application/json", json!({ "a": 1 }))),
        );
        operation.response(
            400,
            "Bad input",
            Some(("application/json", json!({ "b": 2 }))),
        );
        operation.response(
            400,
            "Bad input",
            Some(("application/json", json!({ "b": 2 }))),
        );
        assert_eq!(
            render(operation)["responses"]["400"],
            json!({
                "description": "Bad JSON; Bad input",
                "content": {
                    "application/json": { "schema": { "anyOf": [{ "a": 1 }, { "b": 2 }] } },
                    "text/plain": { "schema": { "type": "string" } },
                },
            })
        );
    }

    #[test]
    fn a_description_inside_another_is_kept() {
        let mut operation = operation("/");
        operation.response(400, "Bad input", None);
        operation.response(400, "Bad", None);
        operation.response(400, "Bad", None);
        assert_eq!(
            render(operation)["responses"]["400"]["description"],
            "Bad input; Bad"
        );
    }

    #[test]
    fn a_query_parameter_is_never_null() {
        let mut operation = operation("/");
        operation.response(200, "OK", None);
        let schema = json!({ "type": ["integer", "null"], "description": "Page size." });
        operation.parameter(ParameterIn::Query, "limit", schema, false);
        assert_eq!(
            render(operation)["parameters"],
            json!([{
                "name": "limit",
                "in": "query",
                "required": false,
                "description": "Page size.",
                "schema": { "type": "integer", "description": "Page size." },
            }])
        );
    }

    #[test]
    fn a_body_is_required_until_it_is_made_optional() {
        let mut operation = operation("/");
        operation.response(200, "OK", None);
        operation.body("application/json", json!({ "a": 1 }));
        let mut optional = operation.scratch();
        optional.response(200, "OK", None);
        optional.body("application/json", json!({ "a": 1 }));
        optional.body_is_optional();

        let content = json!({ "application/json": { "schema": { "a": 1 } } });
        assert_eq!(
            render(operation)["requestBody"],
            json!({ "required": true, "content": content })
        );
        assert_eq!(
            render(optional)["requestBody"],
            json!({ "required": false, "content": content })
        );
    }

    #[test]
    #[should_panic(expected = "there is no request body to make optional")]
    fn an_optional_body_needs_a_body() {
        operation("/").body_is_optional();
    }

    #[test]
    fn a_response_header_is_written_with_its_response() {
        let mut operation = operation("/");
        operation
            .response(201, "Created", None)
            .header("Location", string(), true);
        assert_eq!(
            render(operation)["responses"]["201"],
            json!({
                "description": "Created",
                "headers": { "location": { "required": true, "schema": { "type": "string" } } },
            })
        );
    }

    #[test]
    fn a_header_that_one_response_of_a_status_lacks_is_not_required() {
        let etag = |required: &dyn Fn(&mut Operation)| {
            let mut operation = operation("/");
            required(&mut operation);
            render(operation)["responses"]["200"]["headers"]["etag"]["required"].clone()
        };
        let with = |operation: &mut Operation| {
            operation
                .response(200, "OK", None)
                .header("ETag", string(), true);
        };
        let without = |operation: &mut Operation| {
            operation.response(200, "Cached", None);
        };
        // The order of the two responses does not change the answer.
        assert_eq!(etag(&|o| (with(o), without(o)).1), false);
        assert_eq!(etag(&|o| (without(o), with(o)).1), false);
    }

    #[test]
    fn a_header_that_every_response_of_a_status_has_is_required() {
        let mut operation = operation("/");
        for _ in 0..2 {
            operation
                .response(201, "Created", None)
                .header("Location", string(), true);
        }
        assert_eq!(
            render(operation)["responses"]["201"]["headers"]["location"]["required"],
            true
        );
    }

    #[test]
    fn a_header_that_one_response_sets_twice_is_required_when_one_call_says_so() {
        let mut operation = operation("/");
        operation
            .response(200, "OK", None)
            .header("ETag", string(), true)
            .header("etag", string(), false);
        assert_eq!(
            render(operation)["responses"]["200"]["headers"],
            json!({ "etag": { "required": true, "schema": { "type": "string" } } })
        );
    }

    #[test]
    #[should_panic(expected = "two extractors read the header parameter `x-api-key`")]
    fn header_parameters_that_differ_only_in_case_are_one_parameter() {
        let mut operation = operation("/");
        operation.parameter(ParameterIn::Header, "X-Api-Key", string(), true);
        operation.parameter(ParameterIn::Header, "x-api-key", string(), true);
    }

    #[test]
    fn two_headers_with_one_name_are_merged() {
        let mut operation = operation("/");
        operation
            .response(200, "OK", None)
            .header("X-Count", json!({ "type": "integer" }), true)
            .header("X-Count", string(), true);
        assert_eq!(
            render(operation)["responses"]["200"]["headers"]["x-count"],
            json!({
                "required": true,
                "schema": { "anyOf": [{ "type": "integer" }, { "type": "string" }] },
            })
        );
    }

    #[test]
    fn absorbed_responses_keep_their_content_and_headers() {
        let mut outer = operation("/");
        let mut inner = outer.scratch();
        inner
            .response(200, "OK", Some(("text/plain", string())))
            .header("Location", string(), true);
        outer.absorb_responses_as(201, "Created", inner);
        assert_eq!(
            render(outer)["responses"],
            json!({
                "201": {
                    "description": "Created",
                    "headers": { "location": { "required": true, "schema": { "type": "string" } } },
                    "content": { "text/plain": { "schema": { "type": "string" } } },
                },
            })
        );
    }

    #[test]
    #[should_panic(expected = "/: a response type documents a parameter or a request body")]
    fn an_absorbed_operation_has_only_responses() {
        let mut outer = operation("/");
        let mut inner = outer.scratch();
        inner.response(200, "OK", None);
        inner.parameter(ParameterIn::Query, "page", string(), false);
        outer.absorb_responses_as(201, "Created", inner);
    }

    #[test]
    fn a_header_of_one_absorbed_response_is_not_required() {
        let mut outer = operation("/");
        let mut inner = outer.scratch();
        inner
            .response(200, "OK", None)
            .header("Location", string(), true);
        inner.response(404, "Not Found", None);
        outer.absorb_responses_as(202, "Accepted", inner);
        assert_eq!(
            render(outer)["responses"]["202"],
            json!({
                "description": "Accepted",
                "headers": { "location": { "required": false, "schema": { "type": "string" } } },
            })
        );
    }

    #[test]
    fn a_route_parameter_without_an_extractor_is_any_string() {
        let mut operation = operation("/todos/{id}");
        operation.response(200, "OK", None);
        assert_eq!(
            render(operation)["parameters"],
            json!([{
                "name": "id",
                "in": "path",
                "required": true,
                "schema": { "type": "string" },
            }])
        );
    }

    #[test]
    #[should_panic(expected = "does not match the route parameters")]
    fn a_path_parameter_that_is_not_in_the_route_panics() {
        let mut operation = operation("/todos/{id}");
        operation.parameter(ParameterIn::Path, "other", json!({}), true);
        operation.response(200, "OK", None);
        render(operation);
    }

    #[test]
    #[should_panic(expected = "two extractors read the request body")]
    fn a_second_body_panics() {
        let mut operation = operation("/");
        operation.body("application/json", json!({}));
        operation.body("text/plain", json!({}));
    }
}
