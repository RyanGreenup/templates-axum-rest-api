//! Send requests to a router without a socket.

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
use serde_json::Value;
use tower::ServiceExt;

/// Describe a response for a test.
///
/// An empty or invalid JSON body becomes `Value::Null`.
pub(crate) struct Reply {
    pub(crate) status: StatusCode,
    pub(crate) headers: HeaderMap,
    pub(crate) body: Value,
}

pub(crate) async fn send(router: &Router, request: Request<Body>) -> Reply {
    let response = router.clone().oneshot(request).await.unwrap();
    let (parts, body) = response.into_parts();
    let bytes = to_bytes(body, usize::MAX).await.unwrap();
    Reply {
        status: parts.status,
        headers: parts.headers,
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    }
}

pub(crate) async fn get_path(router: &Router, uri: &str) -> Reply {
    send(router, Request::get(uri).body(Body::empty()).unwrap()).await
}

pub(crate) async fn post_json(router: &Router, uri: &str, body: &str) -> Reply {
    let request = Request::post(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_owned()))
        .unwrap();
    send(router, request).await
}

/// Generate strings for a property test.
///
/// Generated cases include whitespace, control and invisible characters, and
/// lengths near `max_chars`. Some short edge cases can exceed `max_chars`.
pub(crate) fn text_with_edge_cases(
    max_chars: usize,
) -> impl proptest::strategy::Strategy<Value = String> {
    use proptest::prelude::*;

    let edge = || {
        proptest::sample::select(vec![
            ' ', '\t', '\n', '\0', '\u{1b}', '\u{200b}', '\u{200d}', '\u{202e}', '\u{feff}',
        ])
    };
    let character = prop_oneof![
        8 => any::<char>(),
        4 => proptest::char::range('a', 'z'),
        1 => edge(),
    ];
    // One, two and four bytes in UTF-8, so that a count of bytes is not a count of characters.
    let letter = || proptest::sample::select(vec!['a', 'Z', '\u{e9}', '\u{1f600}']);
    let padded = (
        proptest::option::of(edge()),
        proptest::collection::vec(letter(), 1..=4),
        proptest::option::of(edge()),
    )
        .prop_map(|(before, word, after)| before.into_iter().chain(word).chain(after).collect());
    let long = proptest::collection::vec(letter(), max_chars.saturating_sub(16)..=max_chars);
    prop_oneof![
        3 => proptest::collection::vec(character, 0..=max_chars),
        1 => proptest::collection::vec(edge(), 0..=3),
        1 => padded,
        1 => long,
    ]
    .prop_map(String::from_iter)
}
