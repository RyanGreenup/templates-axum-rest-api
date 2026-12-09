//! Drives the todo API in `app.rs` and checks that what the router does is
//! what the spec says.

mod app;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, header};
use serde_json::{Value, json};
use tower::ServiceExt;

/// What came back: the status, the media type and the body.
struct Reply {
    status: u16,
    media_type: Option<String>,
    body: Vec<u8>,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }
}

async fn send(router: &Router, method: &str, uri: &str, body: Option<(&str, &str)>) -> Reply {
    let mut request = Request::builder().method(method).uri(uri);
    if let Some((media_type, _)) = body {
        request = request.header(header::CONTENT_TYPE, media_type);
    }
    let body = body.map_or_else(Body::empty, |(_, text)| Body::from(text.to_owned()));
    let response = router
        .clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap();
    let media_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .map(|value| value.to_str().unwrap())
        .map(|value| value.split(';').next().unwrap().to_owned());
    Reply {
        status: response.status().as_u16(),
        media_type,
        body: axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    }
}

/// Fails unless the spec has this status, with this media type, for the operation.
fn assert_documented(spec: &Value, method: &str, path: &str, reply: &Reply) {
    let operation = &spec["paths"][path][method.to_lowercase()];
    let response = &operation["responses"][reply.status.to_string()];
    assert!(
        response.is_object(),
        "{method} {path} returned an undocumented {}",
        reply.status
    );
    match &reply.media_type {
        Some(media_type) => assert!(
            response["content"][media_type].is_object(),
            "{method} {path} {} returned an undocumented {media_type}",
            reply.status
        ),
        None => assert!(
            response.get("content").is_none(),
            "{method} {path} {} has no body, but the spec has one",
            reply.status
        ),
    }
}

/// The properties that a schema of the spec requires, sorted.
fn required(spec: &Value, schema: &str) -> Vec<String> {
    let mut names: Vec<String> = spec["components"]["schemas"][schema]["required"]
        .as_array()
        .unwrap()
        .iter()
        .map(|name| name.as_str().unwrap().to_owned())
        .collect();
    names.sort();
    names
}

fn keys(value: &Value) -> Vec<String> {
    value.as_object().unwrap().keys().cloned().collect()
}

/// The variable that makes [`the_spec_is_the_committed_one`] write the spec
/// and not compare it.
const UPDATE: &str = "UPDATE_TODO_SPEC";

#[test]
fn the_spec_is_the_committed_one() {
    let (_, spec) = app::app(&[]);
    let committed = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/todo/todo.openapi.json");
    if std::env::var_os(UPDATE).is_some() {
        let text = serde_json::to_string_pretty(&spec).unwrap();
        std::fs::write(committed, text + "\n").unwrap();
        return;
    }
    let committed: Value =
        serde_json::from_str(&std::fs::read_to_string(committed).unwrap()).unwrap();
    assert_eq!(
        spec, committed,
        "the spec changed; if that is intended, run the test again with `{UPDATE}=1`"
    );
}

const JSON: &str = "application/json";

/// A well-formed id that no todo has.
const MISSING: &str = "/todos/00000000-0000-0000-0000-000000000000";

#[tokio::test]
async fn every_reply_is_in_the_spec() {
    let (router, spec) = app::app(&[]);

    // Each request, with the route it belongs to and the status it must give.
    let cases = [
        ("GET", "/todos", "/todos", None, 200),
        ("GET", "/todos?limit=1&offset=0", "/todos", None, 200),
        ("GET", "/todos?limit=many", "/todos", None, 400),
        (
            "POST",
            "/todos",
            "/todos",
            Some((JSON, r#"{"text":"a"}"#)),
            201,
        ),
        ("POST", "/todos", "/todos", Some((JSON, "{")), 400),
        ("POST", "/todos", "/todos", Some(("text/plain", "{}")), 415),
        ("POST", "/todos", "/todos", Some((JSON, "{}")), 422),
        ("PATCH", MISSING, "/todos/{id}", Some((JSON, "{}")), 404),
        ("PATCH", "/todos/7", "/todos/{id}", Some((JSON, "{}")), 400),
        ("DELETE", MISSING, "/todos/{id}", None, 404),
        ("DELETE", "/todos/7", "/todos/{id}", None, 400),
    ];
    for (method, uri, path, body, status) in cases {
        let reply = send(&router, method, uri, body).await;
        assert_eq!(reply.status, status, "{method} {uri}");
        assert_documented(&spec, method, path, &reply);
    }
}

#[tokio::test]
async fn a_todo_lives_as_the_spec_says() {
    let (router, spec) = app::app(&[]);

    let created = send(
        &router,
        "POST",
        "/todos",
        Some(("application/json", r#"{"text":"write the spec"}"#)),
    )
    .await;
    assert_documented(&spec, "POST", "/todos", &created);
    let todo = created.json();
    // The request had no `note`, and the response still has the field.
    assert_eq!(todo["note"], Value::Null);
    assert_eq!(keys(&todo), required(&spec, "Todo"));

    let uri = format!("/todos/{}", todo["id"].as_str().unwrap());
    let body = Some(("application/json", r#"{"completed":true}"#));
    let updated = send(&router, "PATCH", &uri, body).await;
    assert_documented(&spec, "PATCH", "/todos/{id}", &updated);
    assert_eq!(updated.json()["completed"], true);

    let deleted = send(&router, "DELETE", &uri, None).await;
    assert_eq!(deleted.status, 204);
    assert_documented(&spec, "DELETE", "/todos/{id}", &deleted);

    let gone = send(&router, "DELETE", &uri, None).await;
    assert_eq!(gone.status, 404);
    assert_documented(&spec, "DELETE", "/todos/{id}", &gone);
    assert_eq!(gone.media_type.as_deref(), Some("application/problem+json"));
    let problem = gone.json();
    for name in required(&spec, "ProblemDetails") {
        assert!(problem.get(&name).is_some(), "the 404 has no `{name}`");
    }
    assert_eq!(problem["status"], 404);
    assert!(problem["detail"].as_str().unwrap().contains(&uri[7..]));
}

#[tokio::test]
async fn the_router_serves_the_spec() {
    let (router, spec) = app::app(&[]);
    let reply = send(&router, "GET", "/openapi.json", None).await;
    assert_eq!(reply.json(), spec);
    assert_eq!(spec["openapi"], json!("3.1.0"));
}

#[test]
fn servers_go_into_the_spec_in_order() {
    let servers = ["https://api.example.com".to_owned(), "/v1".to_owned()];
    let spec = app::spec(&servers);
    assert_eq!(
        spec["servers"],
        json!([{ "url": "https://api.example.com" }, { "url": "/v1" }])
    );
    assert!(app::spec(&[]).get("servers").is_none());
}
