# Axum OpenAPI Spec Generator

Work in progress. A crate that generates an OpenAPI 3.1 document from the
handlers of an axum router, by accepting simplifying assumptions.

It is vendored into this workspace so that it can grow next to the API.
Nothing uses it yet: `axum_skeleton` still describes its routes with `utoipa`.

## Goals

The crate removes the double handling of API declarations. For the cost of
some simplifying assumptions (less flexibility), an API gets a document that
always agrees with the code. The aims:

1. Simple code that you can understand and vendor.
2. A client generated from the document works against the server. If the
   Rust builds, the client works (see the limits under Status).
3. Axum is the source of truth. The document comes from the handler types:
   no annotations, no double handling.
4. Conventional code. A router and its handlers look as they do in plain
   axum.
5. The document comes from the data that Rust emits, with no guesses.
6. `serde`, `serde_json` and `schemars` do the heavy lifting.

## Status

The core works and is tested: the operation model, error responses from
axum's rejection types, RFC 9457 `Problem` errors, `Status<CODE, T>`, the
router and the document. Coverage of extractors, response types, security and
layer responses is still growing. `docs/roadmap.md` lists what is left, and
`docs/architecture.md` records the design and the decisions behind it. Keep
both current in the same change as the code.

Known limits today:

- Responses that a layer or a fallback produces (a timeout, for example) are
  not in the document.
- `Form<T>` and `Redirect` compile but are not documented yet:
  `ApiRouter::finish` panics when a route uses them.
- A hand-written `ApiInput` or `ApiOutput` impl, or a hand-written `Serialize`
  that disagrees with its `JsonSchema`, can make the document wrong.

## Usage

Replace `axum::Router` with `ApiRouter` and the functions of `axum::routing`
with the ones of this crate. `ApiRouter::finish` then gives the plain axum
router and the document. The crate documentation (`src/lib.rs`) has the
assumptions, and `tests/todo/app.rs` is a whole API written this way.

## Tests

| Path                    | Holds                                                                    |
| ----------------------- | ------------------------------------------------------------------------ |
| `tests/spec.rs`         | The document that each extractor and response type gives.                |
| `tests/todo/`           | A todo API, its committed document, and a test that each reply is in it. |
| `tests/architecture.rs` | The layer rule of the workspace, and that `domain` names no axum type.   |

A test compares the document of the todo API to
`tests/todo/todo.openapi.json`. After an intended change, write the file
again:

```sh
UPDATE_TODO_SPEC=1 cargo nextest run -p axum_openapi_spec_generator
```

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.
