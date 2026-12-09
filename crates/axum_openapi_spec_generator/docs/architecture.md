# Architecture of `axum_openapi_spec_generator`

This document says what shape the crate should have, and why. The work that
is left is in `docs/roadmap.md`. Paths here are relative to the crate,
`crates/axum_openapi_spec_generator/`, unless they start with `crates/`.

It is a living document. Whoever changes the design (person or agent) updates
it in the same change: see "Keeping this document current" at the end.

Last updated: 2026-12-10.

## What the crate does

It writes an OpenAPI 3.1 document from the types of axum 0.8 handlers. The
handler's arguments (extractors) give the parameters, the request body and the
error responses of axum's rejections; the return type gives the responses.
There are no annotations.

## The core rule

**The spec comes from types, never from values chosen at run time.** A type
whose status, media type, body or header name is known only at run time gets
no impl, so using it in a documented handler is a compile error. A mistake that
types cannot catch panics in `ApiRouter::finish`, when the server starts. The
crate never writes a document it knows may be wrong.

This rule is the reason to keep this crate rather than move to Aide (D1).

## Flow

```text
handler fn type
  -> DocumentedHandler::document          (router.rs; one impl per arity)
       -> <Arg as ApiInput>::document_input       each extractor: params, body
       -> <Arg as ApiInput>::Rejection            its error responses   (D5)
       -> <Ret as ApiOutput>::document_output     the responses
     filling an Operation and the shared Schemas
  -> ApiRouter::finish
       -> domain::assemble (pure)                 ids, layer responses,
                                                  security, render, prune
  -> (axum::Router, serde_json::Value)
```

## Core data

| Type | Holds | Source of truth for |
|---|---|---|
| `Operation` | One method on one route: method, path, parameters, body, responses | Everything one handler documents |
| `Schemas` | Two schemars generators (request side, response side) | Named schemas; merged into `components/schemas` with `NameOutput` renames |
| `RoutePath` | A route path parsed once into segments | Path parameter names, nesting, rendering |
| `Problem<A, B, C, D>` | An RFC 9457 error with its statuses in the type | The error responses of a handler |

Internal shape of `Operation` (D4): typed `Parameter`, `Body { required,
content }`, `Response { descriptions: Vec<String>, content, headers }`, and a
`HttpMethod` enum. Each part renders itself in `Operation::into_value`; the
rendering moves to `domain::assemble` (roadmap 5.1).

## Target layout

Status: `exists` or `planned`. `[Rn]` names the section of
`docs/roadmap.md` that fills it.

```text
crates/
  axum_openapi_spec_generator/
    Cargo.toml              features: multipart, ws, axum-extra            planned
    src/
      lib.rs                                                               exists
      router.rs             ApiRouter, ApiMethodRouter, DocumentedHandler  exists
      domain/               no axum here (test-enforced, D7)               exists
        operation.rs        Operation + parts; ApiInput, ApiOutput         exists
        route_path.rs       RoutePath                                      exists
        schema.rs           Schemas, merge, prune                          exists
        assemble.rs         finish's logic, pure                           planned [R5]
      adapter/
        axum/
          extract.rs        ApiInput for axum extractors                   exists [R3]
          rejection.rs      ApiOutput for axum's rejection types (D5)      exists
          response.rs       ApiOutput for axum response types, Sse         exists [R4]
          multipart.rs      cfg(feature = "multipart")                     planned [R3]
          ws.rs             cfg(feature = "ws"), optional                  planned [R4]
        axum_extra/         cfg(feature = "axum-extra")                    planned [R3]
          typed_header.rs
          cookie.rs
      responses/            the crate's own public response types
        status.rs           Status<CODE, T>                                exists
        problem.rs          Problem<..>, ProblemSource, ProblemJson        exists [R2]
        with_header.rs      WithHeader<H, T>                               planned [R4]
        redirect.rs         SeeOther, TemporaryRedirect, PermanentRedirect planned [R4]
    tests/
      architecture.rs       layers + "domain names no axum"                exists
      spec.rs                                                              exists
      todo/                 example todo API and golden spec               exists
  axum_openapi_spec_testing/  assert_documented, assert_valid_openapi      planned [R2/R5] (D8)
    openapi-3.1.schema.json   vendored meta-schema
```

The moves (`src/*.rs` into `domain/`, `adapter/axum/`, `responses/`) are
done. `ProblemJson` stays beside `Problem` because it exists to
reject with it: the two change together.

## Decisions

Each entry: status (proposed, accepted, superseded by Dn), the decision, why,
and what was rejected. Add new entries at the end; do not renumber.

**D1. Keep this crate; do not build on Aide.** Accepted.
Aide (`0.16.0-alpha.4`, about 10 kloc) has wide coverage but is loose by
design: default trait bodies document nothing, blanket tuple impls drop
`(StatusCode, T)` responses, errors go to an `on_error` callback, one draft-07
generator. Making it strict would rewrite its core; adding coverage here is
additive (an estimated 0.75 kloc for the roadmap). Aide may be read to learn
what a type should document; never copy its loose defaults.

**D2. No impl for run-time-shaped types.** Accepted.
`StatusCode`, `(StatusCode, T)`, `Response`, `impl IntoResponse`, `Request`,
raw `HeaderMap` or header arrays as outputs, raw streaming bodies. Each such
omission is stated in the module doc of the file where the impl would be.

**D3. Panic in `finish` for mistakes types cannot catch.** Accepted.
Duplicate operationIds, a `Path` that does not fit its route (a struct that
misses a parameter, a tuple or `[V; N]` of another length, a list of tuples
that are not pairs, a parameter whose type is a list, a map, a struct or a
tuple and so more than one path segment can hold), a response type that
documents a parameter or a body inside `Status`, two body
extractors, a dangling `$ref`, a route with a literal brace (`{{`), two routes
with one method and one document path. Startup is early enough and the message names
the route.

**D4. Typed internals, JSON output.** Accepted.
`Operation` holds typed parts and renders JSON once; the public output stays a
`serde_json::Value` (no typed OpenAPI model: that is much of Aide's size).
Why: parameters are JSON values today, found again by `p["name"]`/`p["in"]`,
and response descriptions are one string searched with `contains`, which
swallows "Bad" into "Bad input". Typed parts remove that class of bug.
As built: `HttpMethod` is this crate's own enum (the domain names no axum),
and `Operation::method()` returns it. It is not named `Method`, so that a file
can import it beside `axum::http::Method`. `Operation::body_is_optional()`
marks a body that an inner extractor set. `Operation::response` returns a
`NewResponse`, which takes headers with `NewResponse::header(name, schema,
required)` and joins the operation when it is dropped. A response therefore
has its headers before it is merged, and responses merge as whole values: a
header is required for a status only when every source of that status has it
as required, in any order. Two `header` calls on one `NewResponse` describe
one response, so there the header is required when either call says so.
Header names have no case: response headers and header parameters are written
in lower case, so `ETag` and `etag` are one header.
`absorb_responses_as` carries content and headers.
Rejected: `Operation::response_header(status, ..)` on a response that is
already merged. It could not tell which source a header came from, so the
answer depended on the order of the calls.

**D5. Error responses of an extractor come from an associated `Rejection` type.** Accepted.
`ApiInput` gains `type Rejection: ApiOutput`, mirroring axum's
`FromRequest::Rejection`; `DocumentedHandler` documents it. `ApiOutput` is
written once per axum rejection type (`JsonRejection`, `QueryRejection`, ...)
in `adapter/axum/rejection.rs`. Consequences: `Result<T, T::Rejection>` sets
`Rejection = Infallible` and its errors vanish with no tagging;
`Option<Json<T>>` keeps `JsonRejection` (axum 0.8 still rejects a bad body);
axum-extra `WithRejection<E, R>` uses `R`; an extractor that forgets its errors
does not compile. Rejected: tagging rejection responses inside `Operation`
(an earlier plan). `ProblemJson` (D6) already follows this shape
with `type Rejection = Problem<400, 413, 415, 422>` on its `FromRequest`.
Breaking for user `ApiInput` impls; none exist outside this repo yet.
`DocumentedHandler<T, S>` (the `T` and `S` of axum's `Handler<T, S>`) binds
`FromRequestParts<S, Rejection = <A as ApiInput>::Rejection>` on each
argument and the `FromRequest` equivalent on the last, so an `ApiInput` that
names another rejection type than its extractor is a compile error (a
`compile_fail` doctest on `ApiInput::Rejection` shows it). Without the bound,
"an extractor that forgets its errors does not compile" was false: an impl
could say `Infallible` and answer 401. Rejected for now: dropping
`ApiInput::Rejection` and reading the axum associated type directly; it is
fewer lines for users, but the errors of an extractor would no longer be
visible in its `ApiInput` impl.
As built: `ApiOutput for Infallible` is in `domain/operation.rs`, and
`ProblemJson` uses its `FromRequest` rejection as `ApiInput::Rejection`. The
body rejections compose: `StringRejection`, `JsonRejection` and
`FormRejection` each add `BytesRejection`, which is a 413 and a 400
(`UnknownBodyError`). The hand-written list had no 400 for `Bytes`, so a
`Bytes` body now documents one, and the 400 of `String` and `Json` has a
second description. The golden file did not change.

**D6. Handler errors are `Problem<A, B, C, D>`.** Accepted; Q1 open [R2].
An RFC 9457 `application/problem+json` error whose possible statuses are const
parameters (0 = unused). `Problem::with::<S>()` fails to compile when `S` is
not declared, so one generic `From<AppError> for Problem<A, B, C, D>` maps the
app's error enum and each handler's declared statuses are checked at build
time. Every `Problem` also documents 500, for `Problem::internal`.
`ProblemJson<T>` reads JSON and rejects with a `Problem` instead of text.
Replaces earlier options (`OneOfN`, a catalog trait, a derive macro). Open: the four-status limit (Q1).

**D7. Layout by whose types an impl covers, and a pure domain.** Accepted.
`domain/` (no axum), `adapter/axum/`, `adapter/axum_extra/`, `responses/`.
One `cfg` per feature directory; an axum upgrade touches `adapter/axum/` only.
The axum-extra impls must live in this crate (orphan rule), so they get a
feature, not a crate. The project's layer check (`domain` may not import
`adapter`) comes for free with these names; it follows only `crate::` paths,
so `tests/architecture.rs` also asserts that `src/domain/` names no `axum`
and none of `adapter`, `responses` and `router`, which do. It compares
names, not text: `axum` as a name anywhere in code, the three modules as a
name in a `use` statement or as a part of any path.

**D8. Test helpers in a separate crate.** Proposed, judgment call [R2/R5].
`assert_documented::<T: ApiOutput + IntoResponse>(value)` and
`assert_valid_openapi(&doc)` both need a JSON Schema validator; a separate
crate keeps it out of the library's dependency tree. Users add it as a
dev-dependency. Alternative: a `testing` feature on the main crate.

**D9. One library crate.** Accepted.
No `core`/`adapter` crate split: there is no second consumer, and the orphan
rule would block the impls.

**D10. A route path with a literal brace panics.** Accepted.
Axum writes a literal brace as `{{` or `}}`. A path key of the document has no
escape, so `/a/{{b}}` would read as a parameter `b` that is not declared.
`RoutePath::to_openapi` panics. Rejected: percent-encoding the brace, because
the document would then name a path that the router may not serve.
`RoutePath::parse` panics on a brace without its pair (`/a/{b}}`, `/a/{b/{c}`):
it is a typo, and read leniently it gave a wrong parameter name or a message
about an escape that nobody wrote.
`RoutePath::nested_under` joins a prefix as `axum::Router::nest` does: `/`
under `/v1/` is `/v1/`.

## Open questions

Move each to Decisions once settled.

- **Q1.** Is four statuses per `Problem` enough, and what happens at five?
- **Q2.** `route_service`/`nest_service`/`fallback`: passthrough methods, or
  `map_router` only? [R5]
- **Q3.** Shape of the security helper and of router-wide layer responses
  (`layer_response::<T>()` or `(status, description)`). [R5]
- **Q4.** Do `WithHeader` and typed redirects depend on the `headers` crate
  directly or only under the `axum-extra` feature? [R4]
- **Q5.** `WebSocketUpgrade`: worth an output wrapper at all? [R4]
- **Q6.** operationIds still default to `std::any::type_name`, which std does
  not promise to keep stable. Keep, or require `.id()` everywhere?
- **Q7.** D8: separate crate or a feature?

## Order of work

0. Baseline `just check-test` green; the working tree committed or understood.
1. Done: moves only, into the layout above (golden file unchanged).
2. Done: `RoutePath`.
3. Done: typed `Operation` internals (D4) and the method, optional body and
   response headers.
4. Done: `ApiInput::Rejection` (D5); see D5 for the one difference from
   the hand-written statuses.
5. Pure `domain::assemble` [R5].
6. `Path` from types (roadmap 1), then roadmap 5, 3, 4, then the testing
   crate for 2 and 5.

## Keeping this document current

- A design discussion that settles something becomes a decision entry here
  (or changes the status of one) in the same change as the code. Record the
  why and what was rejected; a decision without its reason will be undone.
- A question raised but not settled goes under "Open questions".
- When code and this document disagree, fix one of them before finishing:
  either the code is wrong, or a decision changed and needs an entry.
- Update the layout statuses as files land, and the "Last updated" date.
- Describe by symbol and path, not line numbers; line numbers rot.
- Do not copy what code docs, the README or the roadmap already say: point to
  them.
- ASCII only.
