//! Wrappers around axum's `Router` and `MethodRouter` that record how to
//! document each handler, and [`ApiRouter::finish`], which writes the spec.

use std::collections::BTreeMap;
use std::fmt;

use axum::Router;
use axum::extract::{FromRequest, FromRequestParts};
use axum::handler::Handler;
use axum::routing::MethodRouter;
use serde_json::{Map, Value};

use crate::domain::operation::{ApiInput, ApiOutput, HttpMethod, Operation};
use crate::domain::route_path::RoutePath;
use crate::domain::schema::{Schemas, remove_unreferenced};

/// A handler whose arguments are all [`ApiInput`] and whose return type is
/// [`ApiOutput`]. It is implemented for every such `async fn`; do not
/// implement it yourself. `T` and `S` are those of axum's `Handler<T, S>`.
///
/// The [`ApiInput::Rejection`] of each argument must be the `Rejection` of
/// its `FromRequestParts` or `FromRequest` impl, so an extractor cannot
/// document other errors than the ones that it responds with.
pub trait DocumentedHandler<T, S> {
    /// Documents the arguments in order, each with its rejection, then the
    /// return type.
    fn document(schemas: &mut Schemas, operation: &mut Operation);
}

impl<F, Fut, S> DocumentedHandler<((),), S> for F
where
    F: FnOnce() -> Fut,
    Fut: Future,
    Fut::Output: ApiOutput,
{
    fn document(schemas: &mut Schemas, operation: &mut Operation) {
        Fut::Output::document_output(schemas, operation);
    }
}

macro_rules! documented_handler {
    ([$($arg:ident),*], $last:ident) => {
        impl<F, Fut, S, M, $($arg,)* $last> DocumentedHandler<(M, $($arg,)* $last,), S> for F
        where
            F: FnOnce($($arg,)* $last) -> Fut,
            Fut: Future,
            Fut::Output: ApiOutput,
            $($arg: ApiInput + FromRequestParts<S, Rejection = <$arg as ApiInput>::Rejection>,)*
            $last: ApiInput + FromRequest<S, M, Rejection = <$last as ApiInput>::Rejection>,
        {
            fn document(schemas: &mut Schemas, operation: &mut Operation) {
                $(
                    $arg::document_input(schemas, operation);
                    <$arg as ApiInput>::Rejection::document_output(schemas, operation);
                )*
                $last::document_input(schemas, operation);
                <$last as ApiInput>::Rejection::document_output(schemas, operation);
                Fut::Output::document_output(schemas, operation);
            }
        }
    };
}

documented_handler!([], A1);
documented_handler!([A1], A2);
documented_handler!([A1, A2], A3);
documented_handler!([A1, A2, A3], A4);
documented_handler!([A1, A2, A3, A4], A5);
documented_handler!([A1, A2, A3, A4, A5], A6);
documented_handler!([A1, A2, A3, A4, A5, A6], A7);
documented_handler!([A1, A2, A3, A4, A5, A6, A7], A8);

/// One method of a route: how to document it, and the fields that the caller set.
struct Entry {
    method: HttpMethod,
    document: fn(&mut Schemas, &mut Operation),
    fields: Map<String, Value>,
}

impl fmt::Debug for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Entry")
            .field("method", &self.method)
            .field("fields", &self.fields)
            .finish_non_exhaustive()
    }
}

/// An axum `MethodRouter` that also records how to document each handler.
///
/// Build it with [`get`], [`post`] and the other functions of this crate,
/// which replace those of `axum::routing`.
#[must_use]
#[derive(Debug)]
pub struct ApiMethodRouter<S = ()> {
    router: MethodRouter<S>,
    entries: Vec<Entry>,
}

macro_rules! methods {
    ($($method:ident => $variant:ident),*) => {
        $(
            #[doc = concat!("Routes `", stringify!($method), "` requests to a documented handler.")]
            pub fn $method<H, T, S>(handler: H) -> ApiMethodRouter<S>
            where
                H: Handler<T, S> + DocumentedHandler<T, S>,
                T: 'static,
                S: Clone + Send + Sync + 'static,
            {
                let empty = ApiMethodRouter { router: MethodRouter::new(), entries: Vec::new() };
                empty.$method(handler)
            }
        )*

        impl<S: Clone + Send + Sync + 'static> ApiMethodRouter<S> {
            $(
                #[doc = concat!("Also routes `", stringify!($method), "` requests to a documented handler.")]
                pub fn $method<H, T>(mut self, handler: H) -> Self
                where
                    H: Handler<T, S> + DocumentedHandler<T, S>,
                    T: 'static,
                {
                    let mut fields = Map::new();
                    if let Some(id) = function_name::<H>() {
                        fields.insert("operationId".to_owned(), id.into());
                    }
                    let document = <H as DocumentedHandler<T, S>>::document;
                    self.entries.push(Entry { method: HttpMethod::$variant, document, fields });
                    self.router = self.router.$method(handler);
                    self
                }
            )*
        }
    };
}

methods!(
    get => Get,
    post => Post,
    put => Put,
    patch => Patch,
    delete => Delete,
    head => Head,
    options => Options,
    trace => Trace
);

/// The name of a handler function without its type arguments, or `None` for
/// a closure. `finish` panics on a `None`, so a change in the format of
/// `type_name`, which std does not promise to keep, cannot go unnoticed.
fn function_name<H>() -> Option<&'static str> {
    let path = std::any::type_name::<H>().split('<').next()?;
    let name = path.rsplit("::").next()?;
    name.chars()
        .all(|c| c.is_alphanumeric() || c == '_')
        .then_some(name)
}

impl<S> ApiMethodRouter<S> {
    /// Sets a field of the operation of the handler that was added last, such
    /// as `deprecated` or `security`.
    ///
    /// # Panics
    ///
    /// Panics for `parameters`, `requestBody` and `responses`. Those come
    /// from the handler, so that they cannot disagree with it.
    pub fn set(mut self, field: &str, value: impl Into<Value>) -> Self {
        assert!(
            !["parameters", "requestBody", "responses"].contains(&field),
            "`{field}` comes from the handler and cannot be set by hand"
        );
        let entry = self
            .entries
            .last_mut()
            .expect("the constructors add a handler, so there is a last one");
        entry.fields.insert(field.to_owned(), value.into());
        self
    }

    /// Sets the one-line summary of the last handler.
    pub fn summary(self, summary: &str) -> Self {
        self.set("summary", summary)
    }

    /// Sets the long description of the last handler.
    pub fn description(self, description: &str) -> Self {
        self.set("description", description)
    }

    /// Sets the tag that groups the last handler with others.
    pub fn tag(self, tag: &str) -> Self {
        self.set("tags", vec![tag])
    }

    /// Sets the `operationId` of the last handler. The default is the name of
    /// the handler function.
    pub fn id(self, id: &str) -> Self {
        self.set("operationId", id)
    }
}

/// An axum `Router` that also records its documented routes.
///
/// # Examples
///
/// ```
/// use axum::Json;
/// use axum_openapi_spec_generator::{ApiRouter, get};
/// use serde_json::json;
///
/// async fn hello() -> Json<String> {
///     Json("hello".to_owned())
/// }
///
/// let api: ApiRouter = ApiRouter::new().route("/hello", get(hello).summary("Say hello"));
/// let (router, spec) = api.finish(json!({ "info": { "title": "Demo", "version": "1.0.0" } }));
///
/// assert_eq!(spec["paths"]["/hello"]["get"]["operationId"], "hello");
/// # let _: axum::Router = router;
/// ```
#[must_use]
#[derive(Debug)]
pub struct ApiRouter<S = ()> {
    router: Router<S>,
    routes: Vec<(RoutePath, Vec<Entry>)>,
}

impl<S: Clone + Send + Sync + 'static> Default for ApiRouter<S> {
    fn default() -> Self {
        Self {
            router: Router::new(),
            routes: Vec::new(),
        }
    }
}

impl<S: Clone + Send + Sync + 'static> ApiRouter<S> {
    /// A router with no routes.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a documented route. See `axum::Router::route`.
    pub fn route(mut self, path: &str, method_router: ApiMethodRouter<S>) -> Self {
        self.router = self.router.route(path, method_router.router);
        self.routes
            .push((RoutePath::parse(path), method_router.entries));
        self
    }

    /// Nests a documented router under a path prefix. See `axum::Router::nest`.
    pub fn nest(mut self, prefix: &str, other: Self) -> Self {
        self.router = self.router.nest(prefix, other.router);
        for (path, entries) in other.routes {
            self.routes.push((path.nested_under(prefix), entries));
        }
        self
    }

    /// Adds the routes of another documented router. See `axum::Router::merge`.
    pub fn merge(mut self, other: Self) -> Self {
        self.router = self.router.merge(other.router);
        self.routes.extend(other.routes);
        self
    }

    /// Changes the inner axum router. Use it for what the spec does not
    /// describe: layers, fallbacks and undocumented routes.
    pub fn map_router(mut self, change: impl FnOnce(Router<S>) -> Router<S>) -> Self {
        self.router = change(self.router);
        self
    }

    /// Writes the `OpenAPI` 3.1 document and returns it with the plain axum router.
    ///
    /// `base` is the start of the document. It must hold `info` and can hold
    /// `servers`, `tags`, `security` and other top-level fields. This
    /// function sets `openapi` and `paths`, and adds `components.schemas`.
    ///
    /// # Panics
    ///
    /// Panics when the routes cannot give a correct document:
    ///
    /// - `base` has no `info`.
    /// - An operation has no `operationId`: its handler is a closure. Set one
    ///   with [`ApiMethodRouter::id`].
    /// - Two operations have the same `operationId`.
    /// - Two routes have the same method and the same path in the document.
    /// - A route path has a literal `{` or `}` (written `{{` or `}}`): a path
    ///   of the document cannot escape a brace.
    /// - A `Path` extractor does not match the parameters of its route.
    /// - Two extractors of one handler read the request body, or the same parameter.
    /// - A handler uses a feature that is still a `todo!()`.
    pub fn finish(self, mut base: Value) -> (Router<S>, Value) {
        assert!(base.get("info").is_some(), "`base` must hold `info`");

        let mut schemas = Schemas::new();
        let mut operations = Vec::new();
        for (path, entries) in self.routes {
            for entry in entries {
                let mut operation = Operation::new(entry.method, path.clone());
                (entry.document)(&mut schemas, &mut operation);
                operations.push((entry, operation));
            }
        }
        let (mut components, renames) = schemas.into_components();

        let mut ids = BTreeMap::new();
        let mut paths = Map::new();
        for (entry, operation) in operations {
            let path = operation.route().to_openapi();
            let here = format!("{} {path}", entry.method);
            // The path first: two routes that are one in the document often
            // share a handler, and so an operationId. A new id would hide it.
            let method = entry.method.as_str();
            let item = paths
                .entry(path)
                .or_insert_with(|| Value::Object(Map::new()));
            assert!(
                item.get(method).is_none(),
                "two routes are `{here}` in the document"
            );
            let id = entry
                .fields
                .get("operationId")
                .unwrap_or_else(|| panic!("`{here}` has no operationId; set one with `.id()`"));
            if let Some(first) = ids.insert(id.to_string(), here.clone()) {
                panic!("`{first}` and `{here}` share the operationId {id}; set one with `.id()`");
            }
            item[method] = operation.into_value(entry.fields, &renames);
        }

        let paths = Value::Object(paths);
        remove_unreferenced(&mut components, &paths);
        base["openapi"] = "3.1.0".into();
        base["paths"] = paths;
        if !components.is_empty() {
            base["components"]["schemas"] = Value::Object(components);
        }
        (self.router, base)
    }
}
