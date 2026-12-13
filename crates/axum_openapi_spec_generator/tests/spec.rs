//! Check generated document rules with minimal routers.

use axum::body::Body;
use axum::extract::{Extension, Form, FromRequestParts, Path, Query};
use axum::http::Request;
use axum::http::header::CONTENT_TYPE;
use axum::http::request::Parts;
use axum::response::Response;
use axum::{Json, Router};
use axum_openapi_spec_generator::{
    ApiInput, ApiMethodRouter, ApiOutput, ApiRouter, HttpMethod, Operation, ParameterIn, Problem,
    ProblemJson, ProblemSource, Schemas, Status, get, post,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tower::ServiceExt;

fn finish(api: ApiRouter) -> Value {
    let (_, spec): (Router, Value) =
        api.finish(json!({ "info": { "title": "t", "version": "1" } }));
    spec
}

/// Read and written, and different in each direction.
#[derive(Serialize, Deserialize, JsonSchema)]
struct Profile {
    name: String,
    bio: Option<String>,
}

/// Holds a `Profile`, so it differs in each direction only through it.
#[derive(Serialize, Deserialize, JsonSchema)]
struct Account {
    profile: Profile,
}

/// Read and written, and the same in each direction.
#[derive(Serialize, Deserialize, JsonSchema)]
struct Tag {
    label: String,
}

async fn echo_account(Json(account): Json<Account>) -> Json<Account> {
    Json(account)
}

async fn echo_tag(Json(tag): Json<Tag>) -> Json<Tag> {
    Json(tag)
}

#[test]
fn a_type_that_differs_by_direction_gets_two_schemas() {
    let spec = finish(ApiRouter::new().route("/accounts", post(echo_account)));
    let schemas = &spec["components"]["schemas"];
    assert_eq!(schemas["Profile"]["required"], json!(["name"]));
    assert_eq!(schemas["ProfileOutput"]["required"], json!(["name", "bio"]));
    assert_eq!(
        schemas["AccountOutput"]["properties"]["profile"]["$ref"],
        "#/components/schemas/ProfileOutput"
    );

    let operation = &spec["paths"]["/accounts"]["post"];
    assert_eq!(
        operation["requestBody"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/Account"
    );
    assert_eq!(
        operation["responses"]["200"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/AccountOutput"
    );
}

#[test]
fn a_type_that_is_the_same_in_both_directions_gets_one_schema() {
    let spec = finish(ApiRouter::new().route("/tags", post(echo_tag)));
    let names: Vec<&String> = spec["components"]["schemas"]
        .as_object()
        .unwrap()
        .keys()
        .collect();
    assert_eq!(names, ["Tag"]);
}

#[derive(Deserialize, JsonSchema)]
struct Member {
    org: String,
    user: u32,
}

async fn by_position(Path((_org, _user)): Path<(String, u32)>) {}

async fn by_name(Path(member): Path<Member>) -> Json<(String, u32)> {
    Json((member.org, member.user))
}

#[test]
fn path_parameters_come_from_a_tuple_or_a_struct() {
    let spec = finish(
        ApiRouter::new().nest(
            "/orgs/{org}",
            ApiRouter::new()
                .route("/members/{user}", get(by_position))
                .route("/admins/{user}", get(by_name)),
        ),
    );
    for path in ["/orgs/{org}/members/{user}", "/orgs/{org}/admins/{user}"] {
        let parameters = spec["paths"][path]["get"]["parameters"].as_array().unwrap();
        let mut found: Vec<(&str, &str)> = parameters
            .iter()
            .map(|p| {
                (
                    p["name"].as_str().unwrap(),
                    p["schema"]["type"].as_str().unwrap(),
                )
            })
            .collect();
        found.sort_unstable();
        assert_eq!(found, [("org", "string"), ("user", "integer")], "{path}");
        assert!(
            parameters
                .iter()
                .all(|p| p["in"] == "path" && p["required"] == true)
        );
    }
}

async fn one(Path(_id): Path<u32>) -> Status<202, ()> {
    Status(())
}

#[test]
fn the_root_of_a_nested_router_is_the_prefix() {
    let nested = ApiRouter::new().route("/", get(echo_tag_list));
    let spec = finish(ApiRouter::new().nest("/tags", nested));
    assert!(spec["paths"]["/tags"]["get"].is_object(), "{spec}");
}

async fn echo_tag_list() -> Json<Vec<Tag>> {
    Json(Vec::new())
}

#[test]
fn a_wildcard_is_a_plain_parameter() {
    let spec = finish(ApiRouter::new().route("/files/{*id}", get(one)));
    let operation = &spec["paths"]["/files/{id}"]["get"];
    assert_eq!(operation["parameters"][0]["name"], "id");
    assert_eq!(operation["responses"]["202"]["description"], "Accepted");
}

#[test]
#[should_panic(expected = "share the operationId")]
fn two_handlers_with_one_name_panic() {
    finish(
        ApiRouter::new()
            .route("/a/{id}", get(one))
            .route("/b/{id}", get(one)),
    );
}

#[test]
fn an_explicit_id_resolves_the_clash() {
    let spec = finish(
        ApiRouter::new()
            .route("/a/{id}", get(one))
            .route("/b/{id}", get(one).id("other")),
    );
    assert_eq!(spec["paths"]["/b/{id}"]["get"]["operationId"], "other");
}

#[test]
#[should_panic(expected = "does not match the route parameters")]
fn a_path_extractor_on_a_route_without_parameters_panics() {
    finish(ApiRouter::new().route("/a", get(one)));
}

#[test]
#[should_panic(expected = "does not match the route parameters")]
fn a_struct_that_misses_a_route_parameter_panics() {
    finish(ApiRouter::new().route("/orgs/{org}/members/{id}", get(by_name)));
}

#[derive(Deserialize, JsonSchema)]
struct OrgOnly {
    org: u32,
}

async fn by_org(Path(path): Path<OrgOnly>) -> Json<u32> {
    Json(path.org)
}

/// Check that the document lists every `{name}`, as `OpenAPI` requires.
///
/// axum reads struct fields by name and ignores unmatched route parameters.
#[tokio::test]
async fn a_struct_may_name_only_some_route_parameters() {
    let api = || ApiRouter::new().route("/orgs/{org}/members/{id}", get(by_org));
    let spec = finish(api());
    let parameters = &spec["paths"]["/orgs/{org}/members/{id}"]["get"]["parameters"];
    let mut found: Vec<(&str, &str, bool)> = parameters
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            assert_eq!(p["in"], "path");
            (
                p["name"].as_str().unwrap(),
                p["schema"]["type"].as_str().unwrap(),
                p["required"].as_bool().unwrap(),
            )
        })
        .collect();
    found.sort_unstable();
    assert_eq!(found, [("id", "string", true), ("org", "integer", true)]);

    let (response, _) = send(api(), request("GET", "/orgs/7/members/x", None)).await;
    assert_eq!(response.status(), 200);
}

#[test]
#[should_panic(expected = "the document cannot describe a route with a literal")]
fn a_route_with_a_literal_brace_panics() {
    finish(ApiRouter::new().route("/a/{{b}}/{id}", get(one)));
}

#[test]
fn the_root_of_a_router_nested_under_a_slash_prefix_keeps_the_slash() {
    let nested = ApiRouter::new().route("/", get(traced));
    let spec = finish(ApiRouter::new().nest("/v1/", nested));
    let paths: Vec<&String> = spec["paths"].as_object().unwrap().keys().collect();
    assert_eq!(paths, ["/v1/"]);
}

async fn by_map(Path(_all): Path<std::collections::HashMap<String, u32>>) {}
async fn by_list(Path(_all): Path<Vec<String>>) {}
async fn by_pairs(Path(_all): Path<Vec<(String, u32)>>) {}

#[test]
fn a_map_or_a_list_reads_every_route_parameter() {
    let route = "/orgs/{org}/members/{id}";
    let spec = finish(ApiRouter::new().route(route, get(by_map).post(by_list).put(by_pairs)));
    let parameters = |method: &str, schema: Value| {
        let parameter =
            |name: &str| json!({ "name": name, "in": "path", "required": true, "schema": schema });
        assert_eq!(
            spec["paths"][route][method]["parameters"],
            json!([parameter("org"), parameter("id")]),
            "{method}"
        );
    };
    let integer = json!({ "type": "integer", "format": "uint32", "minimum": 0 });
    parameters("get", integer.clone());
    parameters("post", json!({ "type": "string" }));
    parameters("put", integer);
}

async fn by_array(Path(_all): Path<[u32; 2]>) {}
async fn by_triples(Path(_all): Path<Vec<(u32, u32, u32)>>) {}

#[test]
fn an_array_reads_as_many_route_parameters_as_it_is_long() {
    let spec = finish(ApiRouter::new().route("/a/{x}/{y}", get(by_array)));
    let parameters = spec["paths"]["/a/{x}/{y}"]["get"]["parameters"].as_array();
    assert_eq!(parameters.map(Vec::len), Some(2));
}

#[test]
#[should_panic(expected = "does not match the route parameters")]
fn an_array_of_another_length_than_the_route_panics() {
    finish(ApiRouter::new().route("/a/{x}/{y}/{z}", get(by_array)));
}

#[test]
#[should_panic(expected = "does not match the route parameters")]
fn a_list_of_tuples_that_are_not_pairs_panics() {
    finish(ApiRouter::new().route("/a/{x}/{y}/{z}", get(by_triples)));
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Open,
    Done,
}

#[expect(dead_code, reason = "only the schema of the type is used")]
#[derive(Deserialize, JsonSchema)]
enum Shape {
    Circle { radius: u32 },
    Square { side: u32 },
}

#[expect(dead_code, reason = "only the schema of the type is used")]
#[derive(Deserialize, JsonSchema)]
struct Nested {
    org: String,
    ids: Vec<u32>,
}

async fn by_kind(Path(_kind): Path<Kind>) {}
async fn by_shape(Path(_shape): Path<Shape>) {}
async fn by_nested(Path(_nested): Path<Nested>) {}
async fn by_map_of_pairs(Path(_all): Path<std::collections::HashMap<String, (String, u32)>>) {}
async fn by_list_of_lists(Path(_all): Path<Vec<Vec<String>>>) {}
async fn by_list_in_a_tuple(Path(_all): Path<(Vec<String>, u32)>) {}

#[test]
fn an_enum_of_names_is_one_route_parameter() {
    let spec = finish(ApiRouter::new().route("/todos/{kind}", get(by_kind)));
    let parameters = spec["paths"]["/todos/{kind}"]["get"]["parameters"].as_array();
    assert_eq!(parameters.map(Vec::len), Some(1));
}

/// Check that `finish` panics for an extractor that cannot read the route.
///
/// Each path parameter supplies one value from one path segment.
fn assert_cannot_read_the_route(api: ApiRouter) {
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| finish(api)));
    let panic = panic.expect_err("`finish` must panic");
    let message = panic.downcast_ref::<String>().expect("a message");
    assert!(
        message.contains("does not match the route parameters"),
        "{message}"
    );
}

#[test]
fn a_parameter_that_is_not_one_value_panics() {
    assert_cannot_read_the_route(ApiRouter::new().route("/a/{x}", get(by_shape)));
    assert_cannot_read_the_route(ApiRouter::new().route("/a/{org}/{ids}", get(by_nested)));
    assert_cannot_read_the_route(ApiRouter::new().route("/a/{x}", get(by_map_of_pairs)));
    assert_cannot_read_the_route(ApiRouter::new().route("/a/{x}", get(by_list_of_lists)));
    assert_cannot_read_the_route(ApiRouter::new().route("/a/{x}/{y}", get(by_list_in_a_tuple)));
}

/// Check that axum accepts an empty map or list when the route has no parameters.
#[tokio::test]
async fn a_map_or_a_list_on_a_route_without_parameters_reads_nothing() {
    let api = || ApiRouter::new().route("/a", get(by_map).post(by_list));
    let spec = finish(api());
    assert_eq!(spec["paths"]["/a"]["get"].get("parameters"), None);
    assert_eq!(spec["paths"]["/a"]["post"].get("parameters"), None);
    for method in ["GET", "POST"] {
        let (response, _) = send(api(), request(method, "/a", None)).await;
        assert_eq!(response.status(), 200, "{method}");
    }
}

/// A type that holds itself, behind a name that the check meets again.
#[derive(Deserialize, JsonSchema)]
#[serde(untagged)]
#[expect(dead_code, reason = "only the schema of the type is used")]
enum Id {
    Number(u64),
    Wrapped(Box<Id>),
}

async fn by_id(Path(_id): Path<Id>) {}

#[test]
fn a_parameter_type_that_holds_itself_is_documented() {
    let spec = finish(ApiRouter::new().route("/a/{id}", get(by_id)));
    let parameters = spec["paths"]["/a/{id}"]["get"]["parameters"].as_array();
    assert_eq!(parameters.map(Vec::len), Some(1));
}

async fn scalar_query(Query(_page): Query<u32>) {}

#[test]
#[should_panic(expected = "query parameters need a struct with named fields")]
fn a_query_that_is_not_a_struct_panics() {
    finish(ApiRouter::new().route("/a", get(scalar_query)));
}

async fn form(Form(_tag): Form<Tag>) {}

#[test]
#[should_panic(expected = "not yet implemented")]
fn a_feature_that_is_not_implemented_stops_the_generation() {
    finish(ApiRouter::new().route("/a", post(form)));
}

#[test]
#[should_panic(expected = "`responses` comes from the handler")]
fn the_responses_cannot_be_set_by_hand() {
    let _: ApiMethodRouter = get(echo_tag_list).set("responses", json!({}));
}

#[test]
#[should_panic(expected = "`get /tags` has no operationId; set one with `.id()`")]
fn a_handler_without_a_name_panics() {
    finish(ApiRouter::new().route("/tags", get(|| async { Json(Vec::<Tag>::new()) })));
}

async fn list_of<T: Default>() -> Json<Vec<Tag>> {
    let _ = T::default();
    Json(Vec::new())
}

#[test]
fn a_generic_handler_is_named_without_its_type_arguments() {
    let spec =
        finish(ApiRouter::new().route("/tags", get(list_of::<serde_json::Map<String, Value>>)));
    assert_eq!(spec["paths"]["/tags"]["get"]["operationId"], "list_of");
}

#[test]
fn a_handler_without_a_name_takes_an_explicit_id() {
    let handler = get(|| async { Json(Vec::<Tag>::new()) }).id("list_tags");
    let spec = finish(ApiRouter::new().route("/tags", handler));
    assert_eq!(spec["paths"]["/tags"]["get"]["operationId"], "list_tags");
}

const PROBLEM: &str = "application/problem+json";

/// Send a request and return the response, with its body emptied, and the
/// body decoded as JSON, or `null` if it is not JSON.
async fn send(api: ApiRouter, request: Request<Body>) -> (Response, Value) {
    let (router, _): (Router, Value) =
        api.finish(json!({ "info": { "title": "t", "version": "1" } }));
    let (parts, body) = router.oneshot(request).await.unwrap().into_parts();
    let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (Response::from_parts(parts, Body::empty()), body)
}

fn request(method: &str, uri: &str, body: Option<(&str, &str)>) -> Request<Body> {
    let mut request = Request::builder().method(method).uri(uri);
    if let Some((media_type, _)) = body {
        request = request.header(CONTENT_TYPE, media_type);
    }
    let body = body.map_or_else(Body::empty, |(_, text)| Body::from(text.to_owned()));
    request.body(body).unwrap()
}

/// Return the problem JSON schema for `status` and `method` on `/tags`.
fn problem_schema<'a>(spec: &'a Value, method: &str, status: &str) -> &'a Value {
    &spec["paths"]["/tags"][method]["responses"][status]["content"][PROBLEM]["schema"]
}

/// Define errors for a test application.
enum TagError {
    Missing(u32),
    Taken(String),
    Storage(std::io::Error),
}

impl<const A: u16, const B: u16, const C: u16, const D: u16> From<TagError>
    for Problem<A, B, C, D>
{
    fn from(error: TagError) -> Self {
        match error {
            TagError::Missing(id) => Self::with::<404>(format!("no tag has the id {id}")),
            TagError::Taken(label) => Self::with::<409>(format!("the label {label} is taken")),
            TagError::Storage(source) => Self::internal(source),
        }
    }
}

fn load_tag(id: u32) -> Result<Tag, TagError> {
    match id {
        0 => Err(TagError::Storage(std::io::Error::other("disk on fire"))),
        1 => Err(TagError::Taken("one".to_owned())),
        _ => Err(TagError::Missing(id)),
    }
}

async fn find_tag(Query(member): Query<Member>) -> Result<Json<Tag>, Problem<404, 409>> {
    Ok(Json(load_tag(member.user)?))
}

#[test]
fn a_problem_documents_each_status_of_its_type() {
    let spec = finish(ApiRouter::new().route("/tags", get(find_tag)));
    for status in ["404", "409"] {
        assert_eq!(
            problem_schema(&spec, "get", status)["$ref"],
            "#/components/schemas/ProblemDetails",
            "{status}"
        );
    }
    let responses = &spec["paths"]["/tags"]["get"]["responses"];
    assert_eq!(responses["404"]["description"], "Not Found");
    let schema = &spec["components"]["schemas"]["ProblemDetails"];
    assert_eq!(schema["required"], json!(["type", "title", "status"]));
    assert!(schema["properties"]["detail"].is_object());
}

#[tokio::test]
async fn a_problem_is_sent_with_its_status_as_problem_json() {
    let api = ApiRouter::new().route("/tags", get(find_tag));
    let (response, body) = send(api, request("GET", "/tags?org=a&user=7", None)).await;
    assert_eq!(response.status(), 404);
    assert_eq!(response.headers()[CONTENT_TYPE], PROBLEM);
    assert_eq!(
        body,
        json!({
            "type": "about:blank",
            "title": "Not Found",
            "status": 404,
            "detail": "no tag has the id 7",
        })
    );

    let api = ApiRouter::new().route("/tags", get(find_tag));
    let (response, _) = send(api, request("GET", "/tags?org=a&user=1", None)).await;
    assert_eq!(response.status(), 409);
}

#[tokio::test]
async fn every_problem_documents_and_can_send_a_500() {
    let spec = finish(ApiRouter::new().route("/tags", get(find_tag)));
    assert_eq!(
        problem_schema(&spec, "get", "500")["$ref"],
        "#/components/schemas/ProblemDetails"
    );

    let api = ApiRouter::new().route("/tags", get(find_tag));
    let (response, body) = send(api, request("GET", "/tags?org=a&user=0", None)).await;
    assert_eq!(response.status(), 500);
    assert_eq!(response.headers()[CONTENT_TYPE], PROBLEM);
    // The cause stays on the server for its log, and the client never sees it.
    assert_eq!(
        body,
        json!({ "type": "about:blank", "title": "Internal Server Error", "status": 500 })
    );
    let source = response.extensions().get::<ProblemSource>().unwrap();
    assert_eq!(source.to_string(), "disk on fire");
    assert!(source.error().is::<std::io::Error>());
}

async fn create_tag(ProblemJson(tag): ProblemJson<Tag>) -> Status<201, Json<Tag>> {
    Status(Json(tag))
}

#[test]
fn problem_json_documents_the_body_and_its_rejections() {
    let spec = finish(ApiRouter::new().route("/tags", post(create_tag)));
    let operation = &spec["paths"]["/tags"]["post"];
    assert_eq!(
        operation["requestBody"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/Tag"
    );
    for status in ["400", "413", "415", "422", "500"] {
        let content = operation["responses"][status]["content"]
            .as_object()
            .unwrap();
        let media_types: Vec<&String> = content.keys().collect();
        assert_eq!(media_types, [PROBLEM], "{status}");
    }
}

#[tokio::test]
async fn problem_json_rejects_as_axum_does_but_with_a_problem() {
    let json = "application/json";
    let cases = [
        (Some((json, r#"{"label":"a"}"#)), 201),
        (Some((json, "{")), 400),
        (Some(("text/plain", "{}")), 415),
        (None, 415),
        (Some((json, "{}")), 422),
    ];
    for (body, status) in cases {
        let api = ApiRouter::new().route("/tags", post(create_tag));
        let (response, reply) = send(api, request("POST", "/tags", body)).await;
        assert_eq!(response.status(), status, "{body:?}");
        if status != 201 {
            assert_eq!(response.headers()[CONTENT_TYPE], PROBLEM, "{body:?}");
            assert_eq!(reply["status"], status, "{body:?}");
            assert!(reply["detail"].is_string(), "{body:?}");
        }
    }
}

async fn tenant(Extension(_tenant): Extension<u32>) {}

#[test]
fn an_extractor_that_can_fail_on_the_server_side_documents_a_500() {
    let spec = finish(ApiRouter::new().route("/tenant", get(tenant)));
    let response = &spec["paths"]["/tenant"]["get"]["responses"]["500"];
    assert!(response["content"]["text/plain"].is_object());
}

/// Check that `Path` documents the 400 for a value that does not parse.
///
/// axum returns 500 when `Path` cannot read the route, but the generator
/// rejects such routes before serving them.
#[test]
fn a_path_documents_only_the_400_of_a_value_that_does_not_parse() {
    let spec = finish(ApiRouter::new().route("/one/{id}", get(one)));
    let responses = spec["paths"]["/one/{id}"]["get"]["responses"]
        .as_object()
        .unwrap();
    let statuses: Vec<&String> = responses.keys().collect();
    assert_eq!(statuses, ["202", "400"]);
}

/// Define an extractor that requires a header and rejects with a `Problem`.
struct ApiKey;

impl ApiInput for ApiKey {
    type Rejection = Problem<401>;

    fn document_input(_: &mut Schemas, operation: &mut Operation) {
        let schema = json!({ "type": "string" });
        operation.parameter(ParameterIn::Header, "X-Api-Key", schema, true);
    }
}

impl<S: Send + Sync> FromRequestParts<S> for ApiKey {
    type Rejection = Problem<401>;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        match parts.headers.get("X-Api-Key") {
            Some(_) => Ok(Self),
            None => Err(Problem::with::<401>("the request has no `X-Api-Key`")),
        }
    }
}

async fn guarded(_: ApiKey) {}

#[test]
fn the_rejection_of_an_extractor_is_documented_from_its_type() {
    let spec = finish(ApiRouter::new().route("/guarded", get(guarded)));
    let operation = &spec["paths"]["/guarded"]["get"];
    assert_eq!(operation["parameters"][0]["name"], "x-api-key");
    let statuses: Vec<&String> = operation["responses"].as_object().unwrap().keys().collect();
    assert_eq!(statuses, ["200", "401", "500"]);
    assert!(operation["responses"]["401"]["content"]["application/problem+json"].is_object());
}

/// Define an extractor that cannot fail.
struct RequestId;

impl ApiInput for RequestId {
    type Rejection = std::convert::Infallible;
}

impl<S: Send + Sync> FromRequestParts<S> for RequestId {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(_: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(Self)
    }
}

async fn traced(_: RequestId) {}

#[test]
fn an_extractor_that_cannot_fail_documents_no_error() {
    let spec = finish(ApiRouter::new().route("/traced", get(traced)));
    let statuses: Vec<&String> = spec["paths"]["/traced"]["get"]["responses"]
        .as_object()
        .unwrap()
        .keys()
        .collect();
    assert_eq!(statuses, ["200"]);
}

async fn upload(_: axum::body::Bytes) {}

#[test]
fn a_body_extractor_documents_the_statuses_of_its_axum_rejection() {
    let spec = finish(ApiRouter::new().route("/upload", post(upload)));
    let responses = &spec["paths"]["/upload"]["post"]["responses"];
    let statuses: Vec<&String> = responses.as_object().unwrap().keys().collect();
    assert_eq!(statuses, ["200", "400", "413"]);

    let spec = finish(ApiRouter::new().route("/tags", post(echo_tag)));
    let responses = &spec["paths"]["/tags"]["post"]["responses"];
    let statuses: Vec<&String> = responses.as_object().unwrap().keys().collect();
    assert_eq!(statuses, ["200", "400", "413", "415", "422"]);
    assert_eq!(
        responses["400"]["description"],
        "The request body is not valid JSON; The request body cannot be read"
    );
}

/// Define a response with a method-dependent description in the document.
struct Allowed;

impl axum::response::IntoResponse for Allowed {
    fn into_response(self) -> Response {
        ().into_response()
    }
}

impl ApiOutput for Allowed {
    fn document_output(_: &mut Schemas, operation: &mut Operation) {
        let description = match operation.method() {
            HttpMethod::Get => "Read",
            _ => "Written",
        };
        operation.response(200, description, None).header(
            "Allow",
            json!({ "type": "string" }),
            true,
        );
    }
}

async fn read_it() -> Allowed {
    Allowed
}

async fn write_it() -> Status<202, Allowed> {
    Status(Allowed)
}

#[test]
fn an_impl_sees_the_method_and_can_document_a_response_header() {
    let spec = finish(ApiRouter::new().route("/it", get(read_it).post(write_it)));
    let item = &spec["paths"]["/it"];
    assert_eq!(item["get"]["responses"]["200"]["description"], "Read");
    let header = json!({ "required": true, "schema": { "type": "string" } });
    assert_eq!(item["get"]["responses"]["200"]["headers"]["allow"], header);
    // `Status` moves the response to its code, and the header goes with it.
    assert_eq!(item["post"]["responses"]["202"]["headers"]["allow"], header);
}
