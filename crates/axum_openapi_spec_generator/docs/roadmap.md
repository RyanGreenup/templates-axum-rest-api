# Roadmap

What is left before `axum_openapi_spec_generator` covers a typical production
API. The design and its reasons are in `docs/architecture.md`; this file only
lists the work. Each section names the decisions (`Dn`) and open questions
(`Qn`) of the architecture doc that it touches.

Status: work in progress. The core (operation model, rejections from types,
`Problem` errors, `Status`, the router and `finish`) exists and is tested. The
items below do not.

When an item lands, delete it here and update the layout statuses in
`docs/architecture.md`.

## 1. Path parameters from types

`ApiInput for Path<T>` infers the Rust shape (scalar, tuple, struct, map,
list) from JSON Schema keywords at run time. That breaks the core rule, and
it still lets through scalars that axum cannot read, such as an untagged enum
of numbers.

Planned shape:

- `PathParam`: a marker for a type that fits one path segment, with
  `JsonSchema` as supertrait. The crate implements it for integers, floats,
  `bool`, `char` and `String`; users write `impl PathParam for TodoId {}`.
  Feature-gated impls for common foreign scalars such as `uuid::Uuid`, since
  the orphan rule blocks users from adding them.
- `PathParams`: what a whole `Path<T>` reads. Impls for any `P: PathParam`,
  tuples of `PathParam`, `Vec<P>`, `[P; N]`, `HashMap<String, P>`,
  `BTreeMap<String, P>` and `Vec<(String, P)>`.
- Structs read by name: a one-line opt-in impl that calls a crate helper,
  which takes field names from the schema `properties` (this honours serde
  renames). A derive is the alternative; D6 turned one down once already.
- `impl<T: PathParams> ApiInput for Path<T>` replaces the current impl.

To check first: that rustc accepts the blanket `impl<P: PathParam> PathParams
for P` beside the collection impls, and what axum's path deserializer accepts
per segment (`axum/src/extract/path/de.rs`).

Keep the current behaviour that has tests in `tests/spec.rs`: a tuple or
array of the wrong length panics in `finish`; a map or list on a route with no
parameters documents nothing; `Vec<(String, P)>` documents each parameter as
`P`; a recursive type does not overflow the stack; a struct may name only some
of the route parameters. A panic test may become a `compile_fail` doctest when
the case turns into a compile error.

Rejected: a serde probe deserializer (still a run-time check, and validating
types reject made-up values); crate-owned wrappers such as `PathList<V>` (they
change handler signatures for no gain).

## 2. Handler errors (D6, D8, Q1, Q7)

- Settle Q1: whether four statuses per `Problem` is enough.
- A drift test helper, `assert_documented::<T: ApiOutput + IntoResponse>(value)`,
  that turns a value into a response and checks its status, media type and
  body against what `T` documents. `tests/todo/main.rs` has a local
  version to start from. Settle Q7 (separate testing crate or a feature)
  first; item 5.5 shares the JSON Schema validator.

## 3. Request extractors (D2, D5, D7)

Each impl declares axum's own rejection type; statuses come from axum's
`extract/rejection.rs`, not from guesses.

1. Empty impls: `ConnectInfo`, `MatchedPath`, `OriginalUri`.
2. `Form<T>`, replacing its `todo!()`: GET and HEAD read query parameters,
   other methods an `application/x-www-form-urlencoded` body. Then remove the
   `todo!` test in `tests/spec.rs` and the `todo!()` line in the panics list
   of `ApiRouter::finish`.
3. `Option<Json<T>>` (body not required, `Rejection = JsonRejection`, since
   axum still rejects a bad body) and `Result<T, T::Rejection>`
   (`Rejection = Infallible`). Per-type impls, not a blanket `Option<T>`:
   axum 0.8 implements `OptionalFromRequest(Parts)` for only a few types.
4. `Multipart` (and `Option<Multipart>`) behind a `multipart` feature: a
   `multipart/form-data` body with an untyped object schema.
5. Behind an `axum-extra` feature: `TypedHeader<T>` as a header parameter,
   `CookieJar`, `PrivateCookieJar`, `Option<TypedHeader<T>>`. Later, if
   needed: axum-extra `Query`, `WithRejection`, `Cached`.

Left out on purpose: `Request`. The spec cannot know what it reads.

## 4. Responses (D2, Q4, Q5)

1. Typed response headers: a wrapper such as `WithHeader<H, T>` whose
   `IntoResponse` sets the header and whose `ApiOutput` documents it on every
   response of `T` (`Location` on 201, `ETag`, rate limits). Use it for
   `Location` on `todos_create` in the todo API of `tests/todo`. Q4: depend on `headers`
   directly or only under `axum-extra`.
2. Typed redirects (`SeeOther`, `TemporaryRedirect`, `PermanentRedirect`),
   each with its status and a required `Location` header. Remove
   `ApiOutput for Redirect`, whose status is chosen at run time and which is
   a `todo!()` today: a compile error beats a startup panic.
3. `Sse`: `text/event-stream` with a string schema; the events are untyped.
4. `WebSocketUpgrade` (Q5): only if a user needs it. It needs an input impl
   and an output wrapper that documents 101.

Left out on purpose: raw `HeaderMap`, header arrays and `(Parts, T)` as
outputs (header names are values), raw streaming bodies and `Response`.

## 5. Router and document (D3, D8, Q2, Q3, Q6, Q7)

1. Move the logic of `ApiRouter::finish` into a pure `domain/assemble.rs`;
   `router.rs` stays the builder. Items 3 and 4 go there.
2. Handler arity 8 to 16 (axum's limit), with a 16-argument test.
3. Q2: passthrough `route_service`, `nest_service` and `fallback` on
   `ApiRouter` (undocumented by design), or keep `map_router` as the way.
4. Q3: security helpers, such as `.security(scheme, scopes)` on
   `ApiMethodRouter` and a router-wide default, plus a test that `finish`
   keeps `components.securitySchemes` from the base document.
5. Q3: responses from layers, such as `ApiRouter::layer_response::<T>()`,
   applied to every operation. Then document the 408 and 500 of the timeout
   layer of the todo API in `tests/todo` and drop "Responses that a layer produces" from the
   limits in `README.md` and `src/lib.rs`.
6. Validate generated documents against the official OpenAPI 3.1
   meta-schema, vendored as a JSON file (D8, Q7).
7. Q6: operationIds default to `std::any::type_name`, which std does not
   promise to keep stable. Decide whether to require `.id()` everywhere.

## 6. Smaller robustness items

- More tests that use axum as the oracle: for each `Path` shape, send a real
  request next to the spec assertion (`send` and `request` in
  `tests/spec.rs`).
- A case-insensitive header-name type in `domain/operation.rs`, in place of
  lower-casing strings in `NewResponse::header` and `Operation::parameter`.
- To decide: drop `ApiInput::Rejection` and read axum's rejection type
  directly (one source of truth; see D5 for why it was kept).
- To decide: move `Operation`, `RoutePath` and `Schemas` into a crate with no
  axum dependency, so the compiler enforces "domain names no axum" (reopens
  D9). The text-based check in `tests/architecture.rs` is a tripwire, not a
  sandbox.
