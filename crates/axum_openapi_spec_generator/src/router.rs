//! Wrap axum's `Router` and `MethodRouter` to document handlers.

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

/// Describe a handler's inputs and output.
///
/// The crate implements this trait for qualifying `async fn` handlers. Do not
/// implement it yourself. `T` and `S` are those of axum's `Handler<T, S>`.
///
/// Each argument's [`ApiInput::Rejection`] must match the `Rejection` of its
/// `FromRequestParts` or `FromRequest` implementation.
pub trait DocumentedHandler<T, S> {
    /// Document each argument and its rejection in order, then the return type.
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

/// Describe a route method and its caller-supplied fields.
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

/// Wrap an axum `MethodRouter` and record how to document each handler.
///
/// Build it with [`get`], [`post`] and the other functions in this crate.
/// These replace the functions in `axum::routing`.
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

/// Extract a handler function's name without its type arguments.
///
/// Return `None` for a closure or when the last path segment is not an
/// identifier. Without an explicit ID, `finish` then panics. A change to the
/// unspecified `type_name` format that still ends in an identifier goes
/// unnoticed and can give a wrong ID.
fn function_name<H>() -> Option<&'static str> {
    let path = std::any::type_name::<H>().split('<').next()?;
    let name = path.rsplit("::").next()?;
    name.chars()
        .all(|c| c.is_alphanumeric() || c == '_')
        .then_some(name)
}

impl<S> ApiMethodRouter<S> {
    /// Set an operation field for the last handler, such as `deprecated` or `security`.
    ///
    /// # Panics
    ///
    /// Panics for `parameters`, `requestBody` and `responses`. These fields
    /// come from the handler so that they cannot disagree with it.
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

    /// Set the one-line summary of the last handler.
    pub fn summary(self, summary: &str) -> Self {
        self.set("summary", summary)
    }

    /// Set the long description of the last handler.
    pub fn description(self, description: &str) -> Self {
        self.set("description", description)
    }

    /// Set the tag that groups the last handler with others.
    pub fn tag(self, tag: &str) -> Self {
        self.set("tags", vec![tag])
    }

    /// Set the `operationId` of the last handler.
    ///
    /// The default is the name of the handler function.
    pub fn id(self, id: &str) -> Self {
        self.set("operationId", id)
    }
}

/// Wrap an axum `Router` and record its documented routes.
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
    /// Create a router with no routes.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a documented route. See `axum::Router::route`.
    pub fn route(mut self, path: &str, method_router: ApiMethodRouter<S>) -> Self {
        self.router = self.router.route(path, method_router.router);
        self.routes
            .push((RoutePath::parse(path), method_router.entries));
        self
    }

    /// Nest a documented router under a path prefix. See `axum::Router::nest`.
    pub fn nest(mut self, prefix: &str, other: Self) -> Self {
        self.router = self.router.nest(prefix, other.router);
        for (path, entries) in other.routes {
            self.routes.push((path.nested_under(prefix), entries));
        }
        self
    }

    /// Add the routes of another documented router. See `axum::Router::merge`.
    pub fn merge(mut self, other: Self) -> Self {
        self.router = self.router.merge(other.router);
        self.routes.extend(other.routes);
        self
    }

    /// Change the inner axum router.
    ///
    /// Use this for layers, fallbacks and undocumented routes that the spec does not describe.
    pub fn map_router(mut self, change: impl FnOnce(Router<S>) -> Router<S>) -> Self {
        self.router = change(self.router);
        self
    }

    /// Generate the `OpenAPI` 3.1 document and return it with the axum router.
    ///
    /// `base` must contain `info`. It can contain `servers`, `tags`, `security`
    /// and other top-level fields. This function sets `openapi` and `paths`.
    /// When an operation references a schema, it also sets `components.schemas`.
    ///
    /// # Panics
    ///
    /// Panics when the routes cannot give a correct document:
    ///
    /// - `base` has no `info`.
    /// - An operation has no `operationId`, as with a closure handler. Set one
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
